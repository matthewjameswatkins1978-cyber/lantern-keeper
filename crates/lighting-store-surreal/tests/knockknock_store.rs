//! Knockknock join persistence evidence (KNOCKKNOCK-001 draft.2 §4).
//!
//! Four properties, each one something a reviewer would otherwise have to trust:
//!
//! 1. A pending join persists and grants nothing — no access rows exist yet.
//! 2. Approval writes principal, credential binding, grants, join state and receipt in ONE
//!    transaction, and every one of them is readable afterwards.
//! 3. A refusal leaves NOTHING behind: a stale revision creates no principal, no credential and no
//!    grant, which is the property that makes "atomic" more than a word.
//! 4. A replay with the same idempotency key and intent returns the original receipt without
//!    duplicating anything; a different intent under the same key is a conflict.

use std::path::PathBuf;

use chrono::Utc;
use lighting_core::identity::{ScopeGrant, credential_fingerprint};
use lighting_core::knockknock::{
    JoinOutcome, JoinRequest, JoinState, KnockknockError, VerifiedChannel, VerifiedRecipient,
};
use lighting_core::{PrincipalId, Scope};
use lighting_store_surreal::StoreConfig;
use lighting_store_surreal::identity_store::SurrealIdentityRepository;
use lighting_store_surreal::knockknock_store::{
    JoinStoreError, MachineBinding, ProvisionPlan, SurrealJoinRepository,
};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lantern-join-{label}-{}", Uuid::new_v4().simple()))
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

fn scope(project: &str) -> Scope {
    let mut scope = Scope::new();
    scope.insert("project".to_owned(), project.to_owned());
    scope
}

fn grant(can_write: bool) -> ScopeGrant {
    ScopeGrant::new(scope("lantern"), true, can_write).expect("grant")
}

fn request(request_id: &str, subject: &str) -> JoinRequest {
    let recipient =
        VerifiedRecipient::new("host:issuer", subject, VerifiedChannel::EnrollerMachine)
            .expect("verified recipient");
    JoinRequest::open(
        request_id,
        "Muse",
        &recipient,
        vec![grant(true)],
        "vault:binding-1",
        Utc::now().timestamp(),
    )
    .expect("opens")
}

async fn open_attested(
    repo: &SurrealJoinRepository,
    pending: &JoinRequest,
    intent: &str,
    bearer: &str,
) -> Result<JoinOutcome, JoinStoreError> {
    repo.open_machine(
        pending,
        intent,
        &MachineBinding {
            issuer: "host:issuer".into(),
            proof_id: format!("proof-{}", pending.request_id),
            fingerprint: credential_fingerprint(bearer).expect("synthetic bearer"),
            expires_at: pending.expires_at,
        },
    )
    .await
}

async fn repository() -> (SurrealJoinRepository, SurrealIdentityRepository) {
    let config = embedded_config(scratch("join"));
    // ONE store, two repositories. The embedded engine holds a file lock, so a second connect to
    // the same path fails with os error 33; sharing the handle is also closer to how the service
    // runs, where the join plane and the access plane are the same database.
    let store = lighting_store_surreal::SurrealStore::connect(&config)
        .await
        .expect("store");
    let join = SurrealJoinRepository::new(store.clone());
    join.migrate().await.expect("join schema");
    let identity = SurrealIdentityRepository::new(store);
    identity.migrate().await.expect("identity schema");
    (join, identity)
}

#[tokio::test]
async fn a_pending_join_persists_and_grants_nothing() {
    let (join, identity) = repository().await;
    let pending = request("req-pending", "agent:muse");
    let outcome = join.open(&pending, "intent:pending").await.expect("opens");
    assert!(matches!(
        outcome,
        lighting_core::knockknock::JoinOutcome::Pending { .. }
    ));

    let (_, stored) = join
        .request("req-pending")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(stored.state, JoinState::Pending);
    assert_eq!(stored.revision, 0);
    assert!(stored.principal.is_none());
    assert!(stored.effective_grants().is_empty());

    // The point of the pending state: no access rows exist for this identity.
    let principals = identity.principals().await.expect("lists");
    assert!(
        principals.is_empty(),
        "a pending join must not create a principal"
    );
}

#[tokio::test]
async fn approval_provisions_everything_in_one_transaction() {
    let (join, identity) = repository().await;
    open_attested(
        &join,
        &request("req-approve", "agent:muse"),
        "intent:approve",
        "synthetic-bearer",
    )
    .await
    .expect("opens");

    let grants = vec![grant(true)];
    let fingerprint = credential_fingerprint("synthetic-bearer").expect("fingerprint");
    let receipt = join
        .approve(&ProvisionPlan {
            request_id: "req-approve",
            expected_revision: 0,
            principal_id: "principal:muse",
            credential_fingerprint: &fingerprint,
            grants: &grants,
            actor: "principal:lucy",
            idempotency_key: "key-approve",
            intent_hash: "intent:approve",
            now_secs: 1_010,
        })
        .await
        .expect("approves");

    assert_eq!(receipt.outcome, "APPLIED");
    assert_eq!(receipt.revision, 1);
    assert!(receipt.effective_verified);
    assert_eq!(receipt.grants, 1);

    // Join advanced in the same commit.
    let (_, stored) = join
        .request("req-approve")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(stored.state, JoinState::Approved);
    assert_eq!(stored.revision, 1);
    assert_eq!(stored.principal.as_deref(), Some("principal:muse"));
    assert_eq!(stored.decided_by.as_deref(), Some("principal:lucy"));

    // Principal, credential and grant are all readable through the identity repository, so the
    // approval produced working access rather than a receipt that merely claims it.
    let principal = identity
        .principal(&PrincipalId::new("principal:muse").expect("principal id"))
        .await
        .expect("reads")
        .expect("principal exists");
    assert!(principal.active());
    let credential = identity
        .credential(&fingerprint)
        .await
        .expect("reads")
        .expect("credential exists");
    assert!(credential.active());
    assert_eq!(credential.principal.to_string(), "principal:muse");
    let stored_grants = identity
        .grants_for(&PrincipalId::new("principal:muse").expect("principal id"))
        .await
        .expect("lists");
    assert_eq!(stored_grants.len(), 1);
    assert!(stored_grants[0].can_write);
}

#[tokio::test]
async fn a_stale_revision_leaves_nothing_behind() {
    let (join, identity) = repository().await;
    open_attested(
        &join,
        &request("req-stale", "agent:muse"),
        "intent:stale",
        "synthetic-bearer-stale",
    )
    .await
    .expect("opens");

    let grants = vec![grant(false)];
    let fingerprint = credential_fingerprint("synthetic-bearer-stale").expect("fingerprint");
    let result = join
        .approve(&ProvisionPlan {
            request_id: "req-stale",
            expected_revision: 9, // stale on purpose
            principal_id: "principal:muse",
            credential_fingerprint: &fingerprint,
            grants: &grants,
            actor: "principal:lucy",
            idempotency_key: "key-stale",
            intent_hash: "intent:stale",
            now_secs: 1_010,
        })
        .await;

    assert!(
        matches!(result, Err(JoinStoreError::Conflict { .. })),
        "a stale approval must conflict, got {result:?}"
    );

    // Atomicity, measured rather than assumed: the refusal must not have left a half-provisioned
    // identity behind.
    assert!(
        identity.principals().await.expect("lists").is_empty(),
        "stale approval created a principal"
    );
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads")
            .is_none(),
        "stale approval bound a credential"
    );
    assert!(
        identity
            .grants_for(&PrincipalId::new("principal:muse").expect("principal id"))
            .await
            .expect("lists")
            .is_empty(),
        "stale approval wrote a grant"
    );

    let (_, stored) = join
        .request("req-stale")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(
        stored.state,
        JoinState::Pending,
        "join must still be pending"
    );
    assert_eq!(stored.revision, 0);
}

#[tokio::test]
async fn replay_is_idempotent_and_a_different_intent_conflicts() {
    let (join, identity) = repository().await;
    open_attested(
        &join,
        &request("req-replay", "agent:muse"),
        "intent:replay",
        "synthetic-bearer-replay",
    )
    .await
    .expect("opens");

    let grants = vec![grant(true)];
    let fingerprint = credential_fingerprint("synthetic-bearer-replay").expect("fingerprint");
    let plan = ProvisionPlan {
        request_id: "req-replay",
        expected_revision: 0,
        principal_id: "principal:muse",
        credential_fingerprint: &fingerprint,
        grants: &grants,
        actor: "principal:lucy",
        idempotency_key: "key-replay",
        intent_hash: "intent:replay",
        now_secs: 1_010,
    };
    join.approve(&plan).await.expect("first approval");

    // Same key, same intent: replay reports UNCHANGED and writes nothing new.
    let replay = join.approve(&plan).await.expect("replay");
    assert_eq!(replay.outcome, "UNCHANGED");
    assert_eq!(
        identity.principals().await.expect("lists").len(),
        1,
        "replay must not duplicate the principal"
    );
    assert_eq!(
        identity
            .grants_for(&PrincipalId::new("principal:muse").expect("principal id"))
            .await
            .expect("lists")
            .len(),
        1,
        "replay must not duplicate the grant"
    );

    // Same key, different intent: refused, never a second application.
    let conflicting = ProvisionPlan {
        intent_hash: "intent:replay-DIFFERENT",
        ..plan.clone()
    };
    assert!(matches!(
        join.approve(&conflicting).await,
        Err(JoinStoreError::IdempotencyConflict)
    ));
}

#[tokio::test]
async fn opening_the_same_request_twice_is_idempotent_and_a_different_intent_conflicts() {
    let (join, _identity) = repository().await;
    let pending = request("req-once", "agent:muse");
    join.open(&pending, "intent:once").await.expect("opens");
    let replay = join.open(&pending, "intent:once").await.expect("replay");
    assert!(matches!(
        replay,
        lighting_core::knockknock::JoinOutcome::Unchanged { .. }
    ));
    assert!(matches!(
        join.open(&pending, "intent:different").await,
        Err(JoinStoreError::IdempotencyConflict)
    ));
}

#[tokio::test]
async fn a_second_identity_with_the_same_verified_subject_is_refused() {
    let (join, _identity) = repository().await;
    join.open(&request("req-a", "agent:muse"), "intent:a")
        .await
        .expect("first");

    // Same verified issuer|subject under a new request id: a duplicate identity, not a second
    // knock. This is what prevents two principals for one verified agent.
    let duplicate = request("req-b", "agent:muse");
    let result = join.open(&duplicate, "intent:b").await;
    assert!(
        matches!(result, Err(JoinStoreError::DuplicateIdentity { .. })),
        "expected a duplicate identity refusal, got {result:?}"
    );

    // And the domain layer refuses an unverified knock before it ever reaches storage.
    assert!(matches!(
        VerifiedRecipient::new("", "agent:other", VerifiedChannel::OwnerConsent),
        Err(KnockknockError::IdentityUnverified { .. })
    ));
}

#[tokio::test]
async fn timestamps_round_trip_as_seconds() {
    let (join, _identity) = repository().await;
    let pending = request("req-time", "agent:muse");
    join.open(&pending, "intent:time").await.expect("opens");
    let (_, stored) = join
        .request("req-time")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(
        stored.expires_at - stored.created_at,
        lighting_core::knockknock::PENDING_TTL_SECS,
        "the pending TTL must be exactly 24 hours from creation"
    );
    assert!(
        stored.expires_at > Utc::now().timestamp(),
        "the fixture must not be expired relative to wall clock"
    );
}

#[tokio::test]
async fn a_denied_knock_releases_the_identity_slot_for_a_fresh_knock() {
    let (join, _identity) = repository().await;
    join.open(&request("req-first", "agent:muse"), "intent:first")
        .await
        .expect("opens");

    let outcome = join
        .deny(
            "req-first",
            0,
            "principal:lucy",
            "not now",
            Utc::now().timestamp(),
        )
        .await
        .expect("denies");
    assert!(matches!(
        outcome,
        lighting_core::knockknock::JoinOutcome::Applied {
            state: JoinState::Denied,
            revision: 1
        }
    ));

    // The whole point: a decision that granted nothing must not lock the verified agent out
    // permanently. A second knock is a new request, and it is allowed.
    let second = join
        .open(&request("req-second", "agent:muse"), "intent:second")
        .await;
    assert!(
        second.is_ok(),
        "a denied agent must be able to knock again, got {second:?}"
    );

    // History is preserved: the closed row still exists, with a suffixed identity key.
    let (_, closed) = join
        .request("req-first")
        .await
        .expect("reads")
        .expect("closed row survives");
    assert_eq!(closed.state, JoinState::Denied);
    assert!(
        closed.identity_key.contains("#closed:req-first"),
        "closed row must carry the release suffix, got {}",
        closed.identity_key
    );
}

#[tokio::test]
async fn two_open_knocks_for_one_verified_identity_are_still_refused() {
    let (join, _identity) = repository().await;
    join.open(&request("req-open-a", "agent:muse"), "intent:a")
        .await
        .expect("opens");
    // No decision yet, so the slot is still occupied: a second simultaneous knock is a duplicate
    // identity, not a new request. This is the property the suffix must NOT weaken.
    let duplicate = join
        .open(&request("req-open-b", "agent:muse"), "intent:b")
        .await;
    assert!(
        matches!(duplicate, Err(JoinStoreError::DuplicateIdentity { .. })),
        "expected a duplicate refusal, got {duplicate:?}"
    );
}

#[tokio::test]
async fn an_expired_join_is_settled_by_the_sweep_and_releases_its_slot() {
    let (join, _identity) = repository().await;
    // Opened with a timestamp in the past, so it is expired on arrival rather than after a sleep.
    let stale = JoinRequest::open(
        "req-lapsed",
        "Muse",
        &VerifiedRecipient::new(
            "host:issuer",
            "agent:muse",
            VerifiedChannel::StewardInvitation,
        )
        .expect("verified"),
        vec![
            lighting_core::identity::ScopeGrant::new(scope("lantern"), true, false).expect("grant"),
        ],
        "vault:binding-1",
        Utc::now().timestamp() - lighting_core::knockknock::PENDING_TTL_SECS - 60,
    )
    .expect("opens");
    join.open(&stale, "intent:lapsed").await.expect("opens");

    let swept = join
        .expire_due(Utc::now().timestamp())
        .await
        .expect("sweeps");
    assert_eq!(
        swept, 1,
        "the lapsed join must be transitioned exactly once"
    );

    let (_, row) = join
        .request("req-lapsed")
        .await
        .expect("reads")
        .expect("row survives");
    assert_eq!(row.state, JoinState::Expired);
    assert_eq!(row.revision, 1);
    assert!(
        row.identity_key.contains("#closed:req-lapsed"),
        "expiry must release the slot in the same transition"
    );

    // A second sweep is a no-op: the transition is stored, not recomputed.
    assert_eq!(
        join.expire_due(Utc::now().timestamp())
            .await
            .expect("sweeps again"),
        0
    );

    // And the released subject can knock again.
    assert!(
        join.open(&request("req-after-lapse", "agent:muse"), "intent:after")
            .await
            .is_ok()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_concurrent_approvals_produce_exactly_one_winner() {
    let (join, identity) = repository().await;
    open_attested(
        &join,
        &request("req-race", "agent:muse"),
        "intent:race",
        "synthetic-bearer-race",
    )
    .await
    .expect("opens");

    let grants = vec![grant(true)];
    let fingerprint = credential_fingerprint("synthetic-bearer-race").expect("fingerprint");

    // Two stewards approve the SAME request at the SAME revision. The CAS row is unique on
    // (request, revision), so exactly one commit may land; the other must be refused rather than
    // silently applied. This is the concurrency claim the atomic transaction exists for, measured
    // instead of asserted.
    let plan_a = ProvisionPlan {
        request_id: "req-race",
        expected_revision: 0,
        principal_id: "principal:muse",
        credential_fingerprint: &fingerprint,
        grants: &grants,
        actor: "principal:lucy",
        idempotency_key: "key-race-a",
        intent_hash: "intent:race",
        now_secs: Utc::now().timestamp(),
    };
    let plan_b = ProvisionPlan {
        actor: "principal:owner",
        idempotency_key: "key-race-b",
        ..plan_a.clone()
    };

    let (first, second) = tokio::join!(join.approve(&plan_a), join.approve(&plan_b));

    let winners = [&first, &second]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    let conflicts = [&first, &second]
        .iter()
        .filter(|result| matches!(result, Err(JoinStoreError::Conflict { .. })))
        .count();

    assert_eq!(
        winners, 1,
        "exactly one concurrent approval may commit, got {first:?} / {second:?}"
    );
    assert_eq!(
        conflicts, 1,
        "the losing approval must be refused with a conflict, got {first:?} / {second:?}"
    );

    // And the store agrees: one principal, one credential binding, one grant, one join row.
    assert_eq!(identity.principals().await.expect("lists").len(), 1);
    assert_eq!(
        identity
            .grants_for(&PrincipalId::new("principal:muse").expect("id"))
            .await
            .expect("lists")
            .len(),
        1
    );
    let (_, row) = join
        .request("req-race")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(row.state, JoinState::Approved);
    assert_eq!(row.revision, 1, "the join advances exactly once");
}

#[tokio::test]
async fn expired_machine_proof_cannot_approve_an_unexpired_join() {
    let (repo, identity) = repository().await;
    let pending = request("req-proof-expired", "agent:muse");
    let fingerprint = credential_fingerprint("synthetic-proving-bearer").expect("fingerprint");
    let expires_at = pending.created_at + 30;
    repo.open_machine(
        &pending,
        "intent:proof-expiry",
        &MachineBinding {
            issuer: "host:issuer".into(),
            proof_id: "proof-expired-on-approval".into(),
            fingerprint: fingerprint.clone(),
            expires_at,
        },
    )
    .await
    .expect("opens with live proof");

    assert!(expires_at < pending.expires_at);
    let outside = [ScopeGrant::new(scope("outside"), true, false).expect("scope")];
    let widened = repo
        .approve(&ProvisionPlan {
            request_id: &pending.request_id,
            expected_revision: 0,
            principal_id: "principal:muse",
            credential_fingerprint: &fingerprint,
            grants: &outside,
            actor: "principal:lucy",
            idempotency_key: "key-widened-proof",
            intent_hash: "intent:widened-decision",
            now_secs: pending.created_at,
        })
        .await;
    assert!(matches!(
        widened,
        Err(JoinStoreError::Domain(
            KnockknockError::OutsideStewardCeiling { .. }
        ))
    ));

    let refused = repo
        .approve(&ProvisionPlan {
            request_id: &pending.request_id,
            expected_revision: 0,
            principal_id: "principal:muse",
            credential_fingerprint: &fingerprint,
            grants: &pending.requested_grants,
            actor: "principal:lucy",
            idempotency_key: "key-expired-proof",
            intent_hash: "intent:expire-decision",
            now_secs: expires_at,
        })
        .await;
    assert!(matches!(refused, Err(JoinStoreError::BindingUnverified)));
    assert!(
        identity
            .principals()
            .await
            .expect("reads principals")
            .is_empty()
    );
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads credential")
            .is_none()
    );
    assert_eq!(
        repo.request(&pending.request_id)
            .await
            .expect("reads join")
            .expect("pending row")
            .1
            .revision,
        0
    );
}

// Lucy acceptance regressions: disposable embedded database only. No live identities.
#[tokio::test]
async fn denied_or_expired_join_cannot_provision_at_current_revision() {
    let (join, identity) = repository().await;
    let grants = vec![grant(true)];
    let fingerprint = credential_fingerprint("synthetic-closed-join").expect("fingerprint");
    let pending = request("req-closed", "agent:closed");
    let now = pending.created_at + 1;
    open_attested(&join, &pending, "intent:closed", "synthetic-closed-join")
        .await
        .expect("opens");
    join.deny("req-closed", 0, "principal:lucy", "denied", now)
        .await
        .expect("denies");
    let plan = ProvisionPlan {
        request_id: "req-closed",
        expected_revision: 1,
        principal_id: "principal:closed",
        credential_fingerprint: &fingerprint,
        grants: &grants,
        actor: "principal:lucy",
        idempotency_key: "key-closed",
        intent_hash: "intent:closed-approval",
        now_secs: now,
    };
    assert!(join.approve(&plan).await.is_err());
    assert!(identity.principals().await.expect("lists").is_empty());
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads")
            .is_none()
    );
    let expired = request("req-expiry-guard", "agent:expiry-guard");
    open_attested(&join, &expired, "intent:expiry", "synthetic-expiry-join")
        .await
        .expect("opens");
    let expiry_plan = ProvisionPlan {
        request_id: "req-expiry-guard",
        expected_revision: 0,
        principal_id: "principal:expiry-guard",
        idempotency_key: "key-expiry-guard",
        intent_hash: "intent:expiry-approval",
        now_secs: expired.expires_at,
        credential_fingerprint: &credential_fingerprint("synthetic-expiry-join").expect("digest"),
        ..plan.clone()
    };
    assert!(join.approve(&expiry_plan).await.is_err());
    assert!(identity.principals().await.expect("lists").is_empty());
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads")
            .is_none()
    );
}

#[tokio::test]
async fn approval_cannot_rebind_or_revive_a_credential_or_overwrite_a_principal() {
    let (join, identity) = repository().await;
    let grants = vec![grant(true)];
    let fingerprint = credential_fingerprint("synthetic-original-credential").expect("fingerprint");
    let new_fingerprint = credential_fingerprint("synthetic-new-credential").expect("fingerprint");
    let now = Utc::now().timestamp();
    open_attested(
        &join,
        &request("req-original", "agent:original"),
        "intent:original",
        "synthetic-original-credential",
    )
    .await
    .expect("opens");
    let original = ProvisionPlan {
        request_id: "req-original",
        expected_revision: 0,
        principal_id: "principal:original",
        credential_fingerprint: &fingerprint,
        grants: &grants,
        actor: "principal:lucy",
        idempotency_key: "key-original",
        intent_hash: "intent:original-approval",
        now_secs: now,
    };
    join.approve(&original).await.expect("initial approval");
    let other_actor = ProvisionPlan {
        actor: "principal:other",
        ..original.clone()
    };
    assert!(join.approve(&other_actor).await.is_err());
    assert!(matches!(
        open_attested(
            &join,
            &request("req-duplicate", "agent:duplicate"),
            "intent:duplicate",
            "synthetic-original-credential"
        )
        .await,
        Err(JoinStoreError::BindingConflict)
    ));
    open_attested(
        &join,
        &request("req-other", "agent:other"),
        "intent:other",
        "synthetic-new-credential",
    )
    .await
    .expect("opens");
    let other = ProvisionPlan {
        request_id: "req-other",
        principal_id: "principal:other",
        idempotency_key: "key-other",
        intent_hash: "intent:other-approval",
        ..original.clone()
    };
    assert!(
        join.approve(&other).await.is_err(),
        "active digest cannot be rebound"
    );
    assert!(
        identity
            .revoke_credential(&fingerprint)
            .await
            .expect("revokes")
    );
    assert!(
        join.approve(&other).await.is_err(),
        "retired digest cannot be reused"
    );
    let retired = identity
        .credential(&fingerprint)
        .await
        .expect("reads")
        .expect("tombstone");
    assert!(!retired.active());
    assert_eq!(retired.principal.to_string(), "principal:original");
    let overwrite = ProvisionPlan {
        principal_id: "principal:original",
        credential_fingerprint: &new_fingerprint,
        idempotency_key: "key-overwrite",
        intent_hash: "intent:overwrite",
        ..other.clone()
    };
    assert!(
        join.approve(&overwrite).await.is_err(),
        "existing principal cannot be overwritten"
    );
    assert_eq!(identity.principals().await.expect("lists").len(), 1);
    assert!(
        identity
            .credential(&new_fingerprint)
            .await
            .expect("reads")
            .is_none()
    );
    let (_, stored) = join
        .request("req-other")
        .await
        .expect("reads")
        .expect("exists");
    assert_eq!(stored.state, JoinState::Pending);
    assert_eq!(stored.revision, 0);
}

#[tokio::test]
async fn bounded_reattestation_after_proof_expiry_enables_approval() {
    let (repo, identity) = repository().await;
    let pending = request("req-reattest", "agent:parked");
    let fingerprint = credential_fingerprint("synthetic-parked-bearer").expect("fingerprint");
    let other_fingerprint =
        credential_fingerprint("synthetic-other-bearer").expect("other fingerprint");
    let initial_proof_exp = pending.created_at + 30;

    repo.open_machine_at(
        &pending,
        "intent:reattest-1",
        &MachineBinding {
            issuer: "host:issuer".into(),
            proof_id: "proof-reattest-1".into(),
            fingerprint: fingerprint.clone(),
            expires_at: initial_proof_exp,
        },
        pending.created_at,
    )
    .await
    .expect("initial open succeeds");

    // Attempting re-attestation BEFORE proof expiry is refused as idempotency conflict.
    let early = repo
        .open_machine_at(
            &pending,
            "intent:reattest-early",
            &MachineBinding {
                issuer: "host:issuer".into(),
                proof_id: "proof-reattest-early".into(),
                fingerprint: fingerprint.clone(),
                expires_at: pending.created_at + 120,
            },
            pending.created_at + 10,
        )
        .await;
    assert!(matches!(early, Err(JoinStoreError::IdempotencyConflict)));

    // Attempting re-attestation after expiry with a DIFFERENT fingerprint is refused.
    let swap = repo
        .open_machine_at(
            &pending,
            "intent:reattest-swap",
            &MachineBinding {
                issuer: "host:issuer".into(),
                proof_id: "proof-reattest-swap".into(),
                fingerprint: other_fingerprint,
                expires_at: initial_proof_exp + 300,
            },
            initial_proof_exp,
        )
        .await;
    assert!(matches!(swap, Err(JoinStoreError::IdempotencyConflict)));

    // Legitimate re-attestation after proof expiry with the exact same subject, grants,
    // issuer and vault fingerprint advances revision from 0 to 1.
    let outcome = repo
        .open_machine_at(
            &pending,
            "intent:reattest-2",
            &MachineBinding {
                issuer: "host:issuer".into(),
                proof_id: "proof-reattest-2".into(),
                fingerprint: fingerprint.clone(),
                expires_at: initial_proof_exp + 300,
            },
            initial_proof_exp,
        )
        .await
        .expect("bounded re-attestation succeeds");
    assert!(matches!(outcome, JoinOutcome::Pending { revision: 1, .. }));

    // Approval at revision 1 succeeds atomically with the refreshed proof.
    let receipt = repo
        .approve(&ProvisionPlan {
            request_id: &pending.request_id,
            expected_revision: 1,
            principal_id: "principal:parked",
            credential_fingerprint: &fingerprint,
            grants: &pending.requested_grants,
            actor: "principal:lucy",
            idempotency_key: "key-reattest-approve",
            intent_hash: "intent:reattest-approve",
            now_secs: initial_proof_exp + 10,
        })
        .await
        .expect("approval succeeds after re-attestation");
    assert_eq!(receipt.state, JoinState::Approved);
    assert_eq!(receipt.revision, 2);
    assert!(
        identity
            .credential(&fingerprint)
            .await
            .expect("reads credential")
            .is_some()
    );
}
