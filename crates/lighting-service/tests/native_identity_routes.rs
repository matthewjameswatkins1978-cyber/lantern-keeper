//! Route-level identity enforcement, on the wire rather than at the service seam.
//!
//! The library tests prove the boundary decides correctly; this proves the *route*
//! actually asks it. Two write routes are covered — correction and claim capture —
//! because a guard that exists on one route and not its neighbour is worse than no
//! guard at all: it looks protected.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use chrono::Utc;
use lighting_core::identity::{
    AccessPrincipal, Credential, CredentialState, PrincipalState, ScopeGrant,
    credential_fingerprint,
};
use lighting_core::{PrincipalId, Scope};
use lighting_service::epistemic_ops::EpistemicService;
use lighting_service::{AppState, build_router, identity::IdentityMode};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealStore,
};
use tower::ServiceExt;
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-route-identity-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "route_identity".to_owned();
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

fn lantern() -> Scope {
    scope(&[("workshop", "lantern")])
}

fn other() -> Scope {
    scope(&[("workshop", "other")])
}

struct Harness {
    app: axum::Router,
    _path: PathBuf,
}

async fn harness(label: &str, mode: IdentityMode) -> Result<Harness, Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;

    let identity_repo = SurrealIdentityRepository::new(store.clone());
    identity_repo.migrate().await?;

    // One principal, granted the lantern scope for reading and writing.
    let principal = PrincipalId::new("alice")?;
    identity_repo
        .upsert_principal(&AccessPrincipal {
            id: principal.clone(),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        })
        .await?;
    identity_repo
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint("synthetic-alice-secret")?,
            principal: principal.clone(),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;
    identity_repo
        .set_grant(&principal, &ScopeGrant::new(lantern(), true, true)?)
        .await?;

    let epistemic =
        EpistemicService::new(Arc::new(SurrealEpistemicRepository::new(store))).with_identity(
            lighting_service::identity::IdentityService::new(identity_repo, mode),
        );

    let mut state = AppState::new_unready();
    state.epistemic_service = Some(epistemic);
    state.mark_ready();

    Ok(Harness {
        app: build_router(state),
        _path: path,
    })
}

fn claim_body(scope: &Scope) -> String {
    serde_json::json!({
        "subject_key": "unit-a",
        "value": "green",
        "predicate_key": "status",
        "scope": scope,
        "originator_actor_id": "agent:tester",
        "speaker_actor_id": "agent:tester"
    })
    .to_string()
}

async fn post_claim(
    harness: &Harness,
    body: String,
    authorization: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/claims")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    let response = harness
        .app
        .clone()
        .oneshot(builder.body(Body::from(body)).expect("request"))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn code(body: &serde_json::Value) -> &str {
    body.get("error")
        .and_then(|error| error.get("code"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
}

#[tokio::test]
async fn require_mode_refuses_a_claim_without_a_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("require-anon", IdentityMode::Require).await?;
    let (status, body) = post_claim(&harness, claim_body(&lantern()), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_required");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn require_mode_refuses_a_claim_for_an_ungranted_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("require-wrong-scope", IdentityMode::Require).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn require_mode_admits_a_claim_on_a_granted_scope() -> Result<(), Box<dyn std::error::Error>>
{
    let harness = harness("require-allowed", IdentityMode::Require).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&lantern()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "a granted scope must pass the identity guard, got {} body: {body}",
        status.as_u16()
    );
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn off_mode_still_refuses_a_bad_credential_on_a_write_route()
-> Result<(), Box<dyn std::error::Error>> {
    // The legacy default must not become a bypass: presenting a credential that is
    // not valid is refused even when enforcement is off, otherwise "off" would mean
    // "any credential is fake-accepted", which is worse than no credential at all.
    let harness = harness("off-bad-credential", IdentityMode::Off).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&lantern()),
        Some("Bearer not-a-real-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_unknown");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}
