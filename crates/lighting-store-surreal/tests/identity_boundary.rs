//! Mission 2 evidence: the native identity boundary.
//!
//! Two fictional principals, synthetic credentials, one embedded store. What is
//! proven here is what a reviewer would otherwise have to trust: a caller is who
//! their credential says, a grant is per exact scope and per access kind, revocation
//! takes effect on the next request, and two principals reusing the same client key
//! cannot replay each other's receipts.

use std::path::PathBuf;

use chrono::Utc;
use lighting_core::identity::{
    Access, AccessPrincipal, Credential, CredentialState, IdentityError, PrincipalState,
    ScopeGrant, credential_fingerprint, idempotency_key,
};
use lighting_core::{PrincipalId, Scope};
use lighting_store_surreal::{
    StoreConfig, SurrealIdentityError, SurrealIdentityRepository, SurrealStore,
};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-identity-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "identity".to_owned();
    config.database = "boundary".to_owned();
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

fn principal_id(name: &str) -> PrincipalId {
    PrincipalId::new(name).expect("principal id")
}

async fn repository(
    label: &str,
) -> Result<(SurrealIdentityRepository, PathBuf), Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    let repository = SurrealIdentityRepository::new(store);
    repository.migrate().await?;
    Ok((repository, path))
}

async fn enrol(
    repository: &SurrealIdentityRepository,
    name: &str,
    secret: &str,
    grants: &[ScopeGrant],
) -> Result<(), Box<dyn std::error::Error>> {
    repository
        .upsert_principal(&AccessPrincipal {
            role: lighting_core::identity::PrincipalRole::Ordinary,
            id: principal_id(name),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        })
        .await?;
    repository
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint(secret)?,
            principal: principal_id(name),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;
    for grant in grants {
        repository.set_grant(&principal_id(name), grant).await?;
    }
    Ok(())
}

fn forbidden(error: SurrealIdentityError) -> bool {
    matches!(
        error,
        SurrealIdentityError::Identity(IdentityError::Forbidden { .. })
    )
}

#[tokio::test]
async fn two_principals_hold_separate_grants_and_scopes() -> Result<(), Box<dyn std::error::Error>>
{
    let (repository, path) = repository("separate-grants").await?;
    let lantern = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);

    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(lantern.clone(), true, true)?],
    )
    .await?;
    enrol(
        &repository,
        "bob",
        "synthetic-secret-bob",
        &[ScopeGrant::new(other.clone(), true, false)?],
    )
    .await?;

    let alice = repository
        .authorize("synthetic-secret-alice", &lantern, Access::Write)
        .await?;
    assert_eq!(alice.principal, principal_id("alice"));

    let bob = repository
        .authorize("synthetic-secret-bob", &other, Access::Read)
        .await?;
    assert_eq!(bob.principal, principal_id("bob"));

    // Wrong scope for a real caller: refused, and the refusal names the principal.
    let error = repository
        .authorize("synthetic-secret-bob", &lantern, Access::Read)
        .await
        .expect_err("bob has no grant for the lantern scope");
    assert!(forbidden(error), "expected a Forbidden refusal");

    // Alice's grant must not widen to another workshop either.
    let error = repository
        .authorize("synthetic-secret-alice", &other, Access::Read)
        .await
        .expect_err("alice has no grant for the other scope");
    assert!(forbidden(error));

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn unauthorized_write_is_refused_while_read_is_allowed()
-> Result<(), Box<dyn std::error::Error>> {
    let (repository, path) = repository("read-only").await?;
    let lantern = scope(&[("workshop", "lantern")]);
    enrol(
        &repository,
        "reader",
        "synthetic-secret-reader",
        &[ScopeGrant::new(lantern.clone(), true, false)?],
    )
    .await?;

    repository
        .authorize("synthetic-secret-reader", &lantern, Access::Read)
        .await
        .expect("read is granted");
    let error = repository
        .authorize("synthetic-secret-reader", &lantern, Access::Write)
        .await
        .expect_err("a read grant must not authorize a write");
    assert!(forbidden(error));

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn revocation_takes_effect_on_the_next_request() -> Result<(), Box<dyn std::error::Error>> {
    let (repository, path) = repository("revocation").await?;
    let lantern = scope(&[("workshop", "lantern")]);
    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(lantern.clone(), true, true)?],
    )
    .await?;
    repository
        .authorize("synthetic-secret-alice", &lantern, Access::Read)
        .await
        .expect("credential works before revocation");

    let fingerprint = credential_fingerprint("synthetic-secret-alice")?;
    assert!(
        repository.revoke_credential(&fingerprint).await?,
        "the first revocation is a transition"
    );
    let error = repository
        .authenticate("synthetic-secret-alice")
        .await
        .expect_err("a revoked credential must not authenticate");
    assert!(
        matches!(
            error,
            SurrealIdentityError::Identity(IdentityError::RevokedCredential)
        ),
        "expected RevokedCredential, got {error}"
    );

    // Revoking again is not a second success, and an unknown credential revokes
    // nothing rather than creating a row.
    assert!(!repository.revoke_credential(&fingerprint).await?);
    assert!(
        !repository
            .revoke_credential(&credential_fingerprint("never-issued")?)
            .await?
    );

    // The grant is untouched: revocation removes the credential, not the identity.
    assert_eq!(
        repository.grants_for(&principal_id("alice")).await?.len(),
        1
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn suspended_principal_is_refused_with_a_live_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let (repository, path) = repository("suspended").await?;
    let lantern = scope(&[("workshop", "lantern")]);
    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(lantern.clone(), true, true)?],
    )
    .await?;

    repository
        .upsert_principal(&AccessPrincipal {
            role: lighting_core::identity::PrincipalRole::Ordinary,
            id: principal_id("alice"),
            state: PrincipalState::Suspended,
            revision: 2,
            updated_at: Utc::now(),
        })
        .await?;

    let error = repository
        .authorize("synthetic-secret-alice", &lantern, Access::Read)
        .await
        .expect_err("a suspended principal must not act");
    assert!(
        matches!(
            error,
            SurrealIdentityError::Identity(IdentityError::InactivePrincipal(_))
        ),
        "expected InactivePrincipal, got {error}"
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn replay_isolation_holds_across_principals() -> Result<(), Box<dyn std::error::Error>> {
    let (repository, path) = repository("replay").await?;
    let lantern = scope(&[("workshop", "lantern")]);
    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(lantern.clone(), true, true)?],
    )
    .await?;
    enrol(
        &repository,
        "bob",
        "synthetic-secret-bob",
        &[ScopeGrant::new(lantern.clone(), true, true)?],
    )
    .await?;

    let alice = repository.authenticate("synthetic-secret-alice").await?;
    let bob = repository.authenticate("synthetic-secret-bob").await?;

    let alice_key = idempotency_key(&alice, &lantern, "caller-key-1")?;
    let bob_key = idempotency_key(&bob, &lantern, "caller-key-1")?;
    assert_ne!(
        alice_key, bob_key,
        "the same caller key from two principals must not collide"
    );
    assert_eq!(
        alice_key,
        idempotency_key(&alice, &lantern, "caller-key-1")?,
        "a genuine retry from the same principal must still deduplicate"
    );

    // A different scope from the same principal is also a different key.
    let other = scope(&[("workshop", "lantern"), ("tenant", "a")]);
    assert_ne!(alice_key, idempotency_key(&alice, &other, "caller-key-1")?);

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test]
async fn unknown_secret_is_refused_without_revealing_principals()
-> Result<(), Box<dyn std::error::Error>> {
    let (repository, path) = repository("unknown").await?;
    enrol(
        &repository,
        "alice",
        "synthetic-secret-alice",
        &[ScopeGrant::new(
            scope(&[("workshop", "lantern")]),
            true,
            true,
        )?],
    )
    .await?;

    let error = repository
        .authenticate("not-a-real-secret")
        .await
        .expect_err("an unknown secret must be refused");
    assert!(
        matches!(
            error,
            SurrealIdentityError::Identity(IdentityError::UnknownCredential)
        ),
        "expected UnknownCredential, got {error}"
    );

    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_role_changes_produce_one_winner_and_one_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    use lighting_core::identity::PrincipalRole;

    let (repository, _path) = repository("role-race").await?;
    repository
        .upsert_principal(&AccessPrincipal {
            role: PrincipalRole::Ordinary,
            id: principal_id("principal:race"),
            state: PrincipalState::Active,
            revision: 3,
            updated_at: Utc::now(),
        })
        .await?;

    // Two owners change the same principal's role from the same expected revision. The guarded
    // UPDATE must let exactly one land: the other reports None, which means NOTHING was written.
    // The previous route shape read, compared, then upserted, so both would have returned success
    // on a lost update - and a lost update reported as success is worse than a conflict, because
    // neither caller knows to retry.
    let first = repository.clone();
    let second = repository.clone();
    let id = principal_id("principal:race");
    let (a, b) = tokio::join!(
        first.set_role_with_revision(&id, PrincipalRole::Steward, 3),
        second.set_role_with_revision(&id, PrincipalRole::Owner, 3)
    );

    let wrote = [&a, &b].iter().filter(|r| matches!(r, Ok(Some(_)))).count();
    let refused = [&a, &b].iter().filter(|r| matches!(r, Ok(None))).count();
    assert_eq!(
        wrote, 1,
        "exactly one role change may land, got {a:?} / {b:?}"
    );
    assert_eq!(
        refused, 1,
        "the loser must be told the predicate failed, got {a:?} / {b:?}"
    );

    // Revision advances exactly once, and the stored role is the winner's role - not a blend, and
    // not whichever write happened to finish last.
    let stored = repository
        .principal(&id)
        .await?
        .expect("principal survives");
    assert_eq!(stored.revision, 4, "one increment, not two and not zero");
    let winner_role = match (&a, &b) {
        (Ok(Some(_)), _) => PrincipalRole::Steward,
        (_, Ok(Some(_))) => PrincipalRole::Owner,
        _ => panic!("no winner"),
    };
    assert_eq!(stored.role, winner_role);

    // A stale expectation is refused without writing anything at all.
    let stale = repository
        .set_role_with_revision(&id, PrincipalRole::Ordinary, 3)
        .await?;
    assert_eq!(stale, None, "a stale revision must not write");
    let after = repository.principal(&id).await?.expect("principal");
    assert_eq!(
        after.revision, 4,
        "a refused change must not advance revision"
    );
    assert_eq!(after.role, winner_role);
    Ok(())
}
