//! Ember store-level probes requested by DeepSeek at be71a07: the denied-row
//! identity slot release must not let a stale denied row interfere with a
//! second approval, and a denial must never mutate an approved row's key.

use std::path::PathBuf;

use chrono::Utc;
use lighting_core::identity::{ScopeGrant, credential_fingerprint};
use lighting_core::knockknock::{JoinRequest, JoinState, VerifiedChannel, VerifiedRecipient};
use lighting_core::{PrincipalId, Scope};
use lighting_store_surreal::StoreConfig;
use lighting_store_surreal::identity_store::SurrealIdentityRepository;
use lighting_store_surreal::knockknock_store::{
    JoinStoreError, ProvisionPlan, SurrealJoinRepository,
};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-join-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "knockknock".to_owned();
    config.database = "join".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn grant() -> ScopeGrant {
    let mut scope = Scope::new();
    scope.insert("project".to_owned(), "lantern".to_owned());
    ScopeGrant::new(scope, true, true).expect("grant")
}

fn request(request_id: &str, subject: &str) -> JoinRequest {
    let recipient =
        VerifiedRecipient::new("host:issuer", subject, VerifiedChannel::StewardInvitation)
            .expect("verified recipient");
    JoinRequest::open(
        request_id,
        "Muse",
        &recipient,
        vec![grant()],
        "vault:binding-1",
        Utc::now().timestamp(),
    )
    .expect("opens")
}

async fn repository() -> (SurrealJoinRepository, SurrealIdentityRepository) {
    let config = embedded_config(scratch("join"));
    let store = lighting_store_surreal::SurrealStore::connect(&config)
        .await
        .expect("store");
    let join = SurrealJoinRepository::new(store.clone());
    join.migrate().await.expect("join schema");
    let identity = SurrealIdentityRepository::new(store);
    identity.migrate().await.expect("identity schema");
    (join, identity)
}

fn plan<'a>(
    request_id: &'a str,
    fingerprint: &'a str,
    grants: &'a [ScopeGrant],
    key: &'a str,
    intent: &'a str,
) -> ProvisionPlan<'a> {
    ProvisionPlan {
        request_id,
        expected_revision: 0,
        principal_id: "principal:muse",
        credential_fingerprint: fingerprint,
        grants,
        actor: "principal:lucy",
        idempotency_key: key,
        intent_hash: intent,
        now_secs: 1_010,
    }
}

/// DeepSeek probe 1: deny, knock again, approve the SECOND knock. The second
/// approval must bind its credential while the denied row keeps its suffixed
/// key and interferes with nothing.
#[tokio::test]
async fn s1_deny_then_reknock_then_approve_binds_cleanly() {
    let (join, identity) = repository().await;
    join.open(&request("req-first", "agent:muse"), "intent:first")
        .await
        .expect("first opens");
    join.deny("req-first", 0, "principal:lucy", "not this time", 1_005)
        .await
        .expect("first denied");

    let (_, denied) = join
        .request("req-first")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(denied.state, JoinState::Denied);
    assert!(
        denied.identity_key.contains("#closed:"),
        "denied row must carry the closed suffix: {}",
        denied.identity_key
    );
    let closed_key = denied.identity_key.clone();

    // Fresh knock for the same verified identity must open (slot released).
    join.open(&request("req-second", "agent:muse"), "intent:second")
        .await
        .expect("second knock opens after denial");

    // Approving the DENIED first request must refuse and provision nothing.
    let stale_fp = credential_fingerprint("synthetic-bearer-stale").expect("fp");
    let grants = vec![grant()];
    let stale = join
        .approve(&plan(
            "req-first",
            &stale_fp,
            &grants,
            "key-stale",
            "intent:first",
        ))
        .await;
    assert!(
        stale.is_err(),
        "approving a denied row must refuse: {stale:?}"
    );
    assert!(
        identity
            .credential(&stale_fp)
            .await
            .expect("reads")
            .is_none(),
        "stale approval bound a credential"
    );

    // Approving the second knock binds cleanly; exactly one principal exists.
    let fingerprint = credential_fingerprint("synthetic-bearer-second").expect("fp");
    let receipt = join
        .approve(&plan(
            "req-second",
            &fingerprint,
            &grants,
            "key-second",
            "intent:second",
        ))
        .await
        .expect("second approval binds");
    assert_eq!(receipt.outcome, "APPLIED");
    assert_eq!(identity.principals().await.expect("lists").len(), 1);
    let credential = identity
        .credential(&fingerprint)
        .await
        .expect("reads")
        .expect("second credential bound");
    assert!(credential.active());
    // The denied row is still there, suffixed, unmolested.
    let (_, denied_after) = join
        .request("req-first")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(denied_after.identity_key, closed_key);
    assert_eq!(denied_after.state, JoinState::Denied);
}

/// DeepSeek probe 2: approve, then attempt to deny the approved request. It
/// must refuse NotPending and leave the approved row's identity key PURE
/// (no #closed suffix) — identity continuity for later grant changes.
#[tokio::test]
async fn s2_deny_after_approval_refuses_and_preserves_identity_key() {
    let (join, identity) = repository().await;
    join.open(&request("req-ok", "agent:muse"), "intent:ok")
        .await
        .expect("opens");
    let grants = vec![grant()];
    let fingerprint = credential_fingerprint("synthetic-bearer-ok").expect("fp");
    join.approve(&plan(
        "req-ok",
        &fingerprint,
        &grants,
        "key-ok",
        "intent:ok",
    ))
    .await
    .expect("approves");
    let (_, approved) = join
        .request("req-ok")
        .await
        .expect("reads")
        .expect("exists");
    let pure_key = approved.identity_key.clone();
    assert!(
        !pure_key.contains("#closed"),
        "approved key starts pure: {pure_key}"
    );

    let deny = join
        .deny("req-ok", 1, "principal:lucy", "changed my mind", 1_020)
        .await;
    assert!(
        matches!(
            deny,
            Err(JoinStoreError::Domain(
                lighting_core::knockknock::KnockknockError::NotPending { .. }
            ))
        ),
        "deny-after-approve must refuse NotPending, got {deny:?}"
    );

    let (_, after) = join
        .request("req-ok")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(
        after.identity_key, pure_key,
        "approved identity key must stay pure"
    );
    assert_eq!(after.state, JoinState::Approved);
    assert!(after.effective_grants().len() == 1 && after.effective_grants()[0].can_write);
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads")
            .expect("credential still bound")
            .active(),
        "credential must survive the refused denial"
    );
}
