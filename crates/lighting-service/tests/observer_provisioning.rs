//! SWB-AGENT-LIFECYCLE-001 evidence: Nisaba-scoped observer identity.
//!
//! Proves, against a real populated persisted ledger (embedded SurrealKV):
//! 1. a populated foreign-scope read is denied (scope mismatch, not an
//!    empty-ledger default deny);
//! 2. direct source reads succeed inside the provisioned scope;
//! 3. mutations are denied for observer credentials and non-read-only
//!    provisioning is refused before any grant exists;
//! 4. a revoked observer credential is denied.

use std::{path::PathBuf, sync::Arc};

use chrono::Utc;
use lighting_core::{
    AuthorityCheck, AuthorityDecision, AuthorityRequest, AuthorityScope, DenyReason, NewSource,
    Source, SourceContent, SourceKind, SourceRepository, SourceTitle,
};
use lighting_service::AuthorityService;
use lighting_service::observer::{self, ObserverReadError, SwitchboardObserverClaim};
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
    }
}

async fn provision(
    service: &AuthorityService,
    claim: &SwitchboardObserverClaim,
) -> lighting_core::AuthorityGrant {
    let session = service
        .open_control_session(lighting_core::PrincipalId::new("human:lucy-gate").unwrap())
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
            principal_id: claim.principal_id().unwrap(),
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

#[tokio::test]
async fn foreign_scope_read_is_denied_against_a_populated_ledger() {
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
        observer::authorize_observer_read(&service, &claim, NISABA_PROJECT)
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
        observer::authorize_observer_read(&service, &claim, FOREIGN_PROJECT).await,
        Err(ObserverReadError::Denied(_))
    ));
}

#[tokio::test]
async fn direct_source_reads_succeed_inside_scope_and_fail_outside() {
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
        .read_source(&claim, NISABA_PROJECT, stored.id())
        .await
        .unwrap();
    assert_eq!(read.id(), stored.id());
    assert!(
        read.content()
            .as_str()
            .contains("nisaba-scoped observation marker")
    );

    // The same direct read for a foreign project never touches the store.
    let foreign = gate.read_source(&claim, FOREIGN_PROJECT, stored.id()).await;
    assert!(matches!(foreign, Err(ObserverReadError::Denied(_))));
}

#[tokio::test]
async fn mutations_are_denied_and_non_read_only_provisioning_is_refused() {
    let (service, _store) = service_with_store().await;
    let claim = nisaba_claim();
    let _grant = provision(&service, &claim).await;

    // A mutation capability with a write access class has no matching grant:
    // the only grant the observer holds is the read-only one.
    let mutation_check = AuthorityCheck {
        request: AuthorityRequest {
            action_id: format!("audit-{}", Uuid::new_v4().simple()),
            principal_id: claim.principal_id().unwrap(),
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
        .open_control_session(lighting_core::PrincipalId::new("human:lucy-gate").unwrap())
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

#[tokio::test]
async fn revoked_observer_credential_is_denied() {
    let (service, store) = service_with_store().await;
    let claim = nisaba_claim();
    let grant = provision(&service, &claim).await;
    assert!(
        observer::authorize_observer_read(&service, &claim, NISABA_PROJECT)
            .await
            .is_ok()
    );

    // LK-side deprovisioning is independent of any Switchboard suspension:
    // the issuer revokes through the existing control-plane path.
    let session = service
        .open_control_session(lighting_core::PrincipalId::new("human:lucy-gate").unwrap())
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
        observer::authorize_observer_read(&service, &claim, NISABA_PROJECT).await,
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
        gate.read_source(&claim, NISABA_PROJECT, &any_id).await,
        Err(ObserverReadError::Denied(_))
    ));
}
