//! SWB-AGENT-LIFECYCLE-001 evidence: Nisaba-scoped observer identity.
//!
//! Proves, against a real populated persisted ledger (embedded SurrealKV):
//! 1. a populated foreign-scope read is denied (scope mismatch, not an
//!    empty-ledger default deny);
//! 2. direct source reads succeed inside the provisioned scope;
//! 3. mutations are denied for observer credentials and non-read-only
//!    provisioning is refused before any grant exists;
//! 4. a revoked observer credential is denied;
//! 5. suspended/retired/expired Switchboard credentials are ineligible and
//!    a grant can never outlive its credential's expiresAt.

use std::{path::PathBuf, sync::Arc};

use chrono::{DateTime, Duration, Utc};
use lighting_core::{
    AuthorityCheck, AuthorityDecision, AuthorityRequest, AuthorityScope, DenyReason, NewSource,
    PrincipalId, Source, SourceContent, SourceKind, SourceRepository, SourceTitle,
};
use lighting_service::AuthorityService;
use lighting_service::observer::{
    self, ObserverReadError, SwitchboardAccountState, SwitchboardObserverClaim,
    VerifiedObserverClaim,
};
use lighting_store_surreal::{StoreConfig, SurrealSourceRepository, SurrealStore};
use uuid::Uuid;

const NISABA_PROJECT: &str = "proj-lifecycle-nisaba";
const FOREIGN_PROJECT: &str = "proj-lifecycle-foreign";

fn config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "observer_provisioning_test".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn service_with_store() -> (AuthorityService, SurrealStore) {
    let path = std::env::temp_dir().join(format!(
        "lantern-observer-provisioning-{}",
        Uuid::new_v4().simple()
    ));
    let store = SurrealStore::connect(&config(path)).await.unwrap();
    store.initialise_schema().await.unwrap();
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .unwrap();
    let service = AuthorityService::with_store(store.clone());
    service.migrate().await.unwrap();
    (service, store)
}

fn nisaba_claim() -> SwitchboardObserverClaim {
    SwitchboardObserverClaim {
        endpoint_id: "pip".to_owned(),
        project_id: NISABA_PROJECT.to_owned(),
        role: "observer".to_owned(),
        scopes: vec!["read".to_owned()],
        state: SwitchboardAccountState::Active,
        expires_at: None,
    }
}

fn verified(claim: &SwitchboardObserverClaim) -> VerifiedObserverClaim {
    claim.verify_now().unwrap()
}

async fn provision(
    service: &AuthorityService,
    claim: &SwitchboardObserverClaim,
) -> lighting_core::AuthorityGrant {
    let session = service
        .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
        .await;
    observer::provision_observer(
        service,
        &session.session_id,
        &session.csrf_token,
        claim,
        None,
    )
    .await
    .unwrap()
}

async fn ledger_read_decision(
    service: &AuthorityService,
    claim: &SwitchboardObserverClaim,
    project: &str,
) -> AuthorityDecision {
    let check = AuthorityCheck {
        request: AuthorityRequest {
            action_id: format!("audit-{}", Uuid::new_v4().simple()),
            principal_id: verified(claim).principal_id().unwrap(),
            capability_id: observer::OBSERVER_READ_CAPABILITY.to_owned(),
            capability_version: observer::OBSERVER_CAPABILITY_VERSION.to_owned(),
            scope: AuthorityScope::from_pairs([
                (observer::SCOPE_PROJECT, project.to_owned()),
                (
                    observer::SCOPE_ACCESS,
                    observer::SCOPE_ACCESS_READ.to_owned(),
                ),
            ])
            .unwrap(),
            constraints: Default::default(),
        },
        at: Utc::now(),
    };
    service.check(&check).await.unwrap()
}

/// Name the observed constraint: real embedded SurrealKV futures in these
/// tests poll through call chains deeper than the default 2 MiB test-thread
/// stack can hold (observed as STATUS_STACK_OVERFLOW on Windows). Encode the
/// stack requirement here instead of relying on ambient RUST_MIN_STACK.
fn with_deep_stack<F>(future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let thread = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("observer provisioning test runtime")
                .block_on(future)
        })
        .expect("spawn deep-stack observer provisioning test thread");
    match thread.join() {
        Ok(()) => {}
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[test]
fn foreign_scope_read_is_denied_against_a_populated_ledger() {
    with_deep_stack(foreign_scope_read_is_denied_against_a_populated_ledger_inner());
}

async fn foreign_scope_read_is_denied_against_a_populated_ledger_inner() {
    let (service, _store) = service_with_store().await;
    let claim = nisaba_claim();
    let grant = provision(&service, &claim).await;

    // The ledger is genuinely populated with the observer grant.
    let grants = service.list_grants().await.unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].id, grant.id);
    assert_eq!(
        grants[0].scope.as_map().get(observer::SCOPE_PROJECT),
        Some(&NISABA_PROJECT.to_owned())
    );

    // Own scope: allowed.
    assert!(matches!(
        ledger_read_decision(&service, &claim, NISABA_PROJECT).await,
        AuthorityDecision::Allow { .. }
    ));
    assert!(
        observer::authorize_observer_read(&service, &verified(&claim), NISABA_PROJECT)
            .await
            .is_ok()
    );

    // Foreign scope: denied by exact scope mismatch, not by an empty ledger.
    assert_eq!(
        ledger_read_decision(&service, &claim, FOREIGN_PROJECT).await,
        AuthorityDecision::Deny {
            reason: DenyReason::ScopeMismatch
        }
    );
    assert!(matches!(
        observer::authorize_observer_read(&service, &verified(&claim), FOREIGN_PROJECT).await,
        Err(ObserverReadError::Denied(_))
    ));
}

#[test]
fn direct_source_reads_succeed_inside_scope_and_fail_outside() {
    with_deep_stack(direct_source_reads_succeed_inside_scope_and_fail_outside_inner());
}

async fn direct_source_reads_succeed_inside_scope_and_fail_outside_inner() {
    let (service, store) = service_with_store().await;
    let claim = nisaba_claim();
    let _grant = provision(&service, &claim).await;

    let sources = Arc::new(SurrealSourceRepository::new(store));
    let stored = match sources
        .store(Source::create(NewSource {
            kind: SourceKind::PlainText,
            title: SourceTitle::new("Observer-readable source").unwrap(),
            content: SourceContent::new("nisaba-scoped observation marker".to_owned()).unwrap(),
        }))
        .await
        .unwrap()
    {
        lighting_core::StoreSourceResult::Stored(source) => source,
        lighting_core::StoreSourceResult::Duplicate { existing_id, .. } => {
            sources.get(&existing_id).await.unwrap().unwrap()
        }
    };

    let gate = observer::ObserverSourceReadGate::new(Arc::new(service), sources);
    let read = gate
        .read_source(&verified(&claim), NISABA_PROJECT, stored.id())
        .await
        .unwrap();
    assert_eq!(read.id(), stored.id());
    assert!(
        read.content()
            .as_str()
            .contains("nisaba-scoped observation marker")
    );

    // The same direct read for a foreign project never touches the store.
    let foreign = gate
        .read_source(&verified(&claim), FOREIGN_PROJECT, stored.id())
        .await;
    assert!(matches!(foreign, Err(ObserverReadError::Denied(_))));
}

#[test]
fn mutations_are_denied_and_non_read_only_provisioning_is_refused() {
    with_deep_stack(mutations_are_denied_and_non_read_only_provisioning_is_refused_inner());
}

async fn mutations_are_denied_and_non_read_only_provisioning_is_refused_inner() {
    let (service, _store) = service_with_store().await;
    let claim = nisaba_claim();
    let _grant = provision(&service, &claim).await;

    // A mutation capability with a write access class has no matching grant:
    // the only grant the observer holds is the read-only one.
    let mutation_check = AuthorityCheck {
        request: AuthorityRequest {
            action_id: format!("audit-{}", Uuid::new_v4().simple()),
            principal_id: verified(&claim).principal_id().unwrap(),
            capability_id: "lantern.remember".to_owned(),
            capability_version: "1".to_owned(),
            scope: AuthorityScope::from_pairs([
                (observer::SCOPE_PROJECT, NISABA_PROJECT.to_owned()),
                ("access", "write".to_owned()),
            ])
            .unwrap(),
            constraints: Default::default(),
        },
        at: Utc::now(),
    };
    assert_eq!(
        service.check(&mutation_check).await.unwrap(),
        AuthorityDecision::Deny {
            reason: DenyReason::NoMatchingGrant
        }
    );

    // The HTTP mutation surface accepts only grant/revocation intent; the
    // control-plane issue path validates the rest. Fail-closed issuance:
    let session = service
        .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
        .await;
    let mut widened = claim.clone();
    widened.role = "agent".to_owned();
    assert!(
        observer::provision_observer(
            &service,
            &session.session_id,
            &session.csrf_token,
            &widened,
            None
        )
        .await
        .is_err()
    );

    let mut widened = claim.clone();
    widened.scopes = vec!["read".to_owned(), "write".to_owned()];
    assert!(
        observer::provision_observer(
            &service,
            &session.session_id,
            &session.csrf_token,
            &widened,
            None
        )
        .await
        .is_err()
    );

    // The refused provisioning attempts left the ledger unchanged.
    assert_eq!(service.list_grants().await.unwrap().len(), 1);
}

#[test]
fn revoked_observer_credential_is_denied() {
    with_deep_stack(revoked_observer_credential_is_denied_inner());
}

async fn revoked_observer_credential_is_denied_inner() {
    let (service, store) = service_with_store().await;
    let claim = nisaba_claim();
    let grant = provision(&service, &claim).await;
    assert!(
        observer::authorize_observer_read(&service, &verified(&claim), NISABA_PROJECT)
            .await
            .is_ok()
    );

    // LK-side deprovisioning is independent of any Switchboard suspension:
    // the issuer revokes through the existing control-plane path.
    let session = service
        .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
        .await;
    let revocation = observer::revoke_observer(
        &service,
        &session.session_id,
        &session.csrf_token,
        grant.id.clone(),
    )
    .await
    .unwrap();
    assert_eq!(revocation.grant_id, grant.id);
    assert_eq!(service.list_revocations().await.unwrap().len(), 1);

    assert_eq!(
        ledger_read_decision(&service, &claim, NISABA_PROJECT).await,
        AuthorityDecision::Deny {
            reason: DenyReason::RevokedGrant
        }
    );
    assert!(matches!(
        observer::authorize_observer_read(&service, &verified(&claim), NISABA_PROJECT).await,
        Err(ObserverReadError::Denied(_))
    ));

    // A direct read after revocation never touches stored content, even for
    // a source that genuinely exists.
    let sources = Arc::new(SurrealSourceRepository::new(store));
    let stored = match sources
        .store(Source::create(NewSource {
            kind: SourceKind::PlainText,
            title: SourceTitle::new("Post-revocation target").unwrap(),
            content: SourceContent::new("must not be readable after revocation".to_owned())
                .unwrap(),
        }))
        .await
        .unwrap()
    {
        lighting_core::StoreSourceResult::Stored(source) => source,
        lighting_core::StoreSourceResult::Duplicate { existing_id, .. } => {
            sources.get(&existing_id).await.unwrap().unwrap()
        }
    };
    let gate = observer::ObserverSourceReadGate::new(Arc::new(service), sources);
    let any_id = stored.id().clone();
    assert!(matches!(
        gate.read_source(&verified(&claim), NISABA_PROJECT, &any_id)
            .await,
        Err(ObserverReadError::Denied(_))
    ));
}

#[test]
fn ineligible_states_and_expired_claims_are_refused_and_expiry_is_capped() {
    with_deep_stack(ineligible_states_and_expired_claims_are_refused_and_expiry_is_capped_inner());
}

async fn ineligible_states_and_expired_claims_are_refused_and_expiry_is_capped_inner() {
    let (service, _store) = service_with_store().await;
    let now: DateTime<Utc> = Utc::now();

    // Suspended and retired credentials are ineligible regardless of scopes,
    // and no grant may exist for them.
    for state in [
        SwitchboardAccountState::Suspended,
        SwitchboardAccountState::Retired,
    ] {
        let mut claim = nisaba_claim();
        claim.state = state;
        let session = service
            .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
            .await;
        assert!(
            observer::provision_observer(
                &service,
                &session.session_id,
                &session.csrf_token,
                &claim,
                None
            )
            .await
            .is_err()
        );
    }

    // An expired claim is refused, even though its role and scopes are good.
    let mut expired = nisaba_claim();
    expired.expires_at = Some(now - Duration::minutes(1));
    let session = service
        .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
        .await;
    assert!(
        observer::provision_observer(
            &service,
            &session.session_id,
            &session.csrf_token,
            &expired,
            None
        )
        .await
        .is_err()
    );

    // All refusals left the ledger empty.
    assert_eq!(service.list_grants().await.unwrap().len(), 0);

    // A live credential with its own expiresAt cannot receive a grant that
    // outlives it, even when a longer expiry is requested.
    let mut bounded = nisaba_claim();
    bounded.expires_at = Some(now + Duration::minutes(10));
    let _grant = provision(&service, &bounded).await;
    let requested = now + Duration::hours(6);
    let session = service
        .open_control_session(PrincipalId::new("human:lucy-gate").unwrap())
        .await;
    let capped = observer::provision_observer(
        &service,
        &session.session_id,
        &session.csrf_token,
        &bounded,
        Some(requested),
    )
    .await
    .unwrap();
    assert!(capped.expires_at <= Some(bounded.expires_at.unwrap()));
    assert_eq!(
        service.list_grants().await.unwrap().len(),
        2,
        "one default-TTL grant plus one claim-capped grant"
    );
}
