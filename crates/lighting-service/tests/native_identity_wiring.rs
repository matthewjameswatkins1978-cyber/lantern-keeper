//! Wiring evidence for the native identity boundary.
//!
//! These tests drive the transport adapter the routes now use, against a real
//! embedded identity store: the same code path that turns an `Authorization`
//! header into a caller and a scope into an allow or a refusal. What matters here
//! is the pair of guarantees a deployment depends on:
//!
//! * in `Require` mode nothing gets through without a valid credential;
//! * in `Off` mode the legacy behaviour is preserved exactly, and a caller that
//!   *does* present a credential is still checked — presenting identity can never
//!   buy less safety than presenting none.

use std::path::PathBuf;

use axum::http::{HeaderMap, HeaderValue, header};
use chrono::Utc;
use lighting_core::identity::{
    Access, AccessPrincipal, Credential, CredentialState, PrincipalState, ScopeGrant,
    credential_fingerprint,
};
use lighting_core::{PrincipalId, Scope};
use lighting_service::identity::{
    AuthFailure, CallerContext, IdentityMode, IdentityService, authorize_scope, caller_from_headers,
};
use lighting_store_surreal::{StoreConfig, SurrealIdentityRepository, SurrealStore};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-wiring-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "identity_wiring".to_owned();
    config.database = "routes".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn bearer_headers(secret: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {secret}")).expect("header value"),
    );
    headers
}

async fn enrol(
    repository: &SurrealIdentityRepository,
    name: &str,
    secret: &str,
    grants: &[ScopeGrant],
) -> Result<(), Box<dyn std::error::Error>> {
    let principal = PrincipalId::new(name)?;
    repository
        .upsert_principal(&AccessPrincipal {
            role: lighting_core::identity::PrincipalRole::Ordinary,
            id: principal.clone(),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        })
        .await?;
    repository
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint(secret)?,
            principal: principal.clone(),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;
    for grant in grants {
        repository.set_grant(&principal, grant).await?;
    }
    Ok(())
}

async fn service(
    label: &str,
    mode: IdentityMode,
) -> Result<(IdentityService, SurrealIdentityRepository, PathBuf), Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    let repository = SurrealIdentityRepository::new(store);
    repository.migrate().await?;
    let lantern = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);
    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(lantern, true, true)?],
    )
    .await?;
    enrol(
        &repository,
        "bob",
        "synthetic-secret-bob",
        &[ScopeGrant::new(other, true, false)?],
    )
    .await?;
    Ok((
        IdentityService::new(repository.clone(), mode),
        repository,
        path,
    ))
}

#[tokio::test]
async fn require_mode_refuses_anything_without_a_valid_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let (service, repository, path) = service("require", IdentityMode::Require).await?;

    // No header at all.
    assert_eq!(
        service.resolve(None).await.unwrap_err(),
        AuthFailure::MissingCredential
    );
    // A header that is not a bearer credential.
    assert_eq!(
        service.resolve(Some("Basic abc")).await.unwrap_err(),
        AuthFailure::MalformedAuthorization
    );
    // A well-formed secret nobody holds.
    assert_eq!(
        service
            .resolve(Some("Bearer not-a-real-secret"))
            .await
            .unwrap_err(),
        AuthFailure::UnknownCredential
    );
    // Empty Authorization header.
    assert_eq!(
        service.resolve(Some("")).await.unwrap_err(),
        AuthFailure::MissingCredential
    );

    // A live credential resolves and is authorized on its granted scope only.
    let caller = service
        .resolve(Some("Bearer synthetic-secret-alice"))
        .await?;
    assert_eq!(caller.principal, "alice");
    assert!(caller.authenticated);

    let lantern = scope(&[("workshop", "lantern")]);
    service
        .authorize_scope(&caller, &lantern, Access::Write)
        .await
        .expect("alice holds the lantern scope");
    assert_eq!(
        service
            .authorize_scope(&caller, &scope(&[("workshop", "other")]), Access::Read)
            .await
            .unwrap_err(),
        AuthFailure::Forbidden
    );

    // Revocation is effective on the next request, through this same path.
    repository
        .revoke_credential(&credential_fingerprint("synthetic-secret-alice")?)
        .await?;
    assert_eq!(
        service
            .resolve(Some("Bearer synthetic-secret-alice"))
            .await
            .unwrap_err(),
        AuthFailure::RevokedCredential
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn off_mode_keeps_the_legacy_path_but_honours_a_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let (service, _repository, path) = service("off", IdentityMode::Off).await?;

    // No header: the documented legacy operator principal, unauthenticated.
    let legacy = service.resolve(None).await?;
    assert_eq!(legacy.principal, "matthew");
    assert!(!legacy.authenticated);
    assert_eq!(legacy.credential, None);
    // The legacy path is not scope-checked, which is exactly the old behaviour.
    service
        .authorize_scope(&legacy, &scope(&[("workshop", "anything")]), Access::Write)
        .await
        .expect("legacy callers are not scope-checked");

    // A presented credential is honoured regardless of mode, so a client that
    // upgrades early gets the stricter path.
    let alice = service
        .resolve(Some("Bearer synthetic-secret-alice"))
        .await?;
    assert_eq!(alice.principal, "alice");
    assert!(alice.authenticated);
    assert_eq!(
        service
            .authorize_scope(&alice, &scope(&[("workshop", "other")]), Access::Write)
            .await
            .unwrap_err(),
        AuthFailure::Forbidden
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn unwired_service_preserves_behaviour_exactly() -> Result<(), Box<dyn std::error::Error>> {
    // Identity not wired at all: the helpers must behave as before identity
    // existed, so an existing deployment is unaffected by this change.
    let headers = bearer_headers("synthetic-secret-alice");
    let caller: CallerContext = caller_from_headers(None, &headers).await?;
    assert_eq!(caller.principal, "matthew");
    assert!(!caller.authenticated);
    authorize_scope(
        None,
        &caller,
        &scope(&[("workshop", "lantern")]),
        Access::Write,
    )
    .await
    .expect("no identity service means no scope enforcement");

    let empty = HeaderMap::new();
    let caller = caller_from_headers(None, &empty).await?;
    assert_eq!(caller.principal, "matthew");
    Ok(())
}

#[tokio::test]
async fn two_principals_are_never_the_same_caller() -> Result<(), Box<dyn std::error::Error>> {
    let (service, _repository, path) = service("distinct", IdentityMode::Require).await?;
    let alice = service
        .resolve(Some("Bearer synthetic-secret-alice"))
        .await?;
    let bob = service.resolve(Some("Bearer synthetic-secret-bob")).await?;
    assert_ne!(alice.principal, bob.principal);
    assert_ne!(alice.credential, bob.credential);

    // Each is authorized only within its own grant.
    let lantern = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);
    service
        .authorize_scope(&alice, &lantern, Access::Read)
        .await
        .expect("alice reads lantern");
    service
        .authorize_scope(&bob, &other, Access::Read)
        .await
        .expect("bob reads other");
    assert_eq!(
        service
            .authorize_scope(&alice, &other, Access::Read)
            .await
            .unwrap_err(),
        AuthFailure::Forbidden
    );
    assert_eq!(
        service
            .authorize_scope(&bob, &lantern, Access::Read)
            .await
            .unwrap_err(),
        AuthFailure::Forbidden
    );
    // Bob holds a read grant only, so a write is refused even inside his scope.
    assert_eq!(
        service
            .authorize_scope(&bob, &other, Access::Write)
            .await
            .unwrap_err(),
        AuthFailure::Forbidden
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}
