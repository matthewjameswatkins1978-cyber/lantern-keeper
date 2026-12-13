//! LK-EMBER-001 Mission E — the eight-step integration journey across the
//! merged candidate (lk/ember-integ-001 = DeepSeek persistence/identity +
//! Mimo resumption/evidence-compat, merged by Ember).
//!
//! 1. remember          2. retrieve within scope   3. form/revise knowledge
//! 4. preserve an unresolved objective             5. change a material assumption
//! 6. resume the objective                         7. what remains valid vs revalidation
//! 8. export, restore, repeat — and compare the restored system to the original.
//!
//! DeepSeek's three requested assertions: authorization DECISIONS (not row
//! counts) across restore, positive provenance markers on converted rows, and
//! continuation-state equality across export.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use chrono::Utc;
use lighting_core::EpistemicRepository;
use lighting_core::epistemic::Belief;
use lighting_core::evidence_compatibility::{EvidencePosition, EvidenceRecord, SemanticKey};
use lighting_core::identity::{
    Access, AccessPrincipal, Caller, Credential, CredentialState, PrincipalState, ScopeGrant,
    authorize, credential_fingerprint,
};
use lighting_core::resumption::{
    ContinuationRequest, Disposition, Lane, OrientedRecord, RecordKind, assess_resumption,
};
use lighting_core::{PrincipalId, RequiredFact, Scope};
use lighting_service::epistemic_ops::EpistemicService;
use lighting_service::{AppState, build_router, identity::IdentityMode};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
    diff_snapshots,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-journey-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ember_journey".to_owned();
    config.database = "journey".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn lantern() -> Scope {
    Scope::from([("workshop".to_owned(), "lantern".to_owned())])
}

struct Harness {
    app: axum::Router,
    store: SurrealStore,
    identity: SurrealIdentityRepository,
    _path: PathBuf,
}

async fn open_store(label: &str) -> Result<(SurrealStore, PathBuf), Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    Ok((store, path))
}

async fn harness(label: &str, mode: IdentityMode) -> Result<Harness, Box<dyn std::error::Error>> {
    let (store, path) = open_store(label).await?;
    let identity = SurrealIdentityRepository::new(store.clone());

    let principal = PrincipalId::new("alice")?;
    identity
        .upsert_principal(&AccessPrincipal {
            role: lighting_core::identity::PrincipalRole::Ordinary,
            id: principal.clone(),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        })
        .await?;
    identity
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint("journey-alice-secret")?,
            principal: principal.clone(),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;
    identity
        .set_grant(&principal, &ScopeGrant::new(lantern(), true, true)?)
        .await?;

    let identity_service = lighting_service::identity::IdentityService::new(identity.clone(), mode);

    let memory = lighting_service::memory_ops::MemoryService::new(Arc::new(
        SurrealMemoryRepository::new(store.clone()),
    ))
    .with_identity(identity_service.clone());

    let epistemic = EpistemicService::new_with_evidence(
        Arc::new(SurrealEpistemicRepository::new(store.clone())),
        Arc::new(SurrealSourceRepository::new(store.clone())),
        Arc::new(SurrealMemoryPathRepository::new(store.clone())),
    )
    .with_identity(identity_service);

    let mut state = AppState::new_unready();
    state.epistemic_service = Some(epistemic);
    state.memory_service = Some(memory);
    state.mark_ready();

    Ok(Harness {
        app: build_router(state),
        store,
        identity,
        _path: path,
    })
}

async fn call(
    harness: &Harness,
    method: &str,
    uri: &str,
    body: Option<String>,
    authorization: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    let payload = body.unwrap_or_else(|| "{}".to_owned());
    let response = harness
        .app
        .clone()
        .oneshot(builder.body(Body::from(payload)).expect("request"))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const ALICE: &str = "Bearer journey-alice-secret";

fn fact(subject: &str, value: &str) -> RequiredFact {
    RequiredFact {
        key: SemanticKey::new(subject, "status").expect("key"),
        value: value.to_owned(),
    }
}

/// Evidence record as a continuation pack would carry it, derived from a
/// fetched belief — the store is the source of both sides of the journey.
fn evidence_from(belief: &Belief, revision: &str) -> EvidenceRecord {
    EvidenceRecord {
        record_id: belief.id.to_string(),
        key: SemanticKey::new(belief.subject_key.clone(), belief.predicate_key.clone())
            .expect("belief key"),
        value: belief.current_value.clone(),
        state: belief.state,
        stale: belief.stale,
        position: EvidencePosition::Revision(revision.to_owned()),
        scope: belief.scope.clone(),
        bound_holder: None,
        dependencies: Vec::new(),
    }
}

fn pack(
    answer: Vec<RequiredFact>,
    records: Vec<OrientedRecord>,
    current_revision: Option<&str>,
) -> ContinuationRequest {
    ContinuationRequest {
        answer,
        required_lanes: vec![Lane::Beliefs],
        readable_lanes: vec![Lane::Beliefs],
        records,
        history: None,
        current_revision: current_revision.map(str::to_owned),
        rule_revision: Some("journey-rules-1".to_owned()),
        access: lighting_core::ScopedMemoryAccess::new(lantern(), "alice").expect("access"),
    }
}

fn oriented(record: EvidenceRecord) -> OrientedRecord {
    OrientedRecord {
        lane: Lane::Beliefs,
        kind: RecordKind::Fact,
        disposition: Disposition::Evidence,
        evidence: record,
        source_pointer: None,
    }
}

/// D1-converted rows for the provenance leg: a belief, a claim and a
/// holder-bearing memory item, shaped exactly as the hosted export carries them.
fn converted_fixture() -> &'static str {
    "INSERT INTO \"belief\" (\"id\",\"scope_hash\",\"scope\",\"holder_key\",\"subject_key\",\"predicate_key\",\"current_value\",\"state\",\"stale\",\"stale_since\",\"stale_reason\",\"dependency_generation\",\"updated_at\",\"payload\") VALUES \
     ('belief_journey','sh_alpha','{\"workshop\":\"lantern\"}','holder-a','unit-journey','status','green','sound',0,NULL,NULL,1,'2026-12-10 09:00:03','{\"subject\":\"unit-journey\",\"predicate\":\"status\",\"value\":\"green\",\"state\":\"sound\",\"scope\":{\"workshop\":\"lantern\"},\"holder\":{\"agent\":\"tester\"}}');\n\
     INSERT INTO \"epistemic_claim\" (\"id\",\"scope_hash\",\"subject_key\",\"predicate_key\",\"predicate_candidate\",\"predicate_status\",\"value\",\"polarity\",\"speaker_actor_id\",\"holder_actor_id\",\"dedupe_key\",\"episode_id\",\"source_id\",\"payload\",\"known_at\",\"created_at\") VALUES \
     ('claim_journey','sh_alpha','unit-journey','status',NULL,'accepted','green','asserted','agent:tester','agent:tester','dedupe-journey','epi_j','src_j','{\"subject\":\"unit-journey\",\"predicate\":\"status\",\"value\":\"green\",\"scope\":{\"workshop\":\"lantern\"},\"holder\":{\"agent\":\"tester\"}}','2026-12-10 09:00:02','2026-12-10 09:00:02');\n\
     INSERT INTO \"memory_item\" (\"id\",\"kind\",\"content\",\"salience\",\"archived\",\"created_at\",\"payload\") VALUES \
     ('mi_journey','lesson','Journey converted lesson',0.9,0,'2026-12-10 09:05:00','{\"content\":\"Journey converted lesson\",\"kind\":\"lesson\",\"scope\":{\"workshop\":\"lantern\"},\"holder_actor_id\":\"agent:holder\"}');"
}

#[tokio::test]
async fn ember_eight_step_journey() -> Result<(), Box<dyn std::error::Error>> {
    let original = harness("original", IdentityMode::Require).await?;

    // --- 1. remember -------------------------------------------------------
    let (status, body) = call(
        &original,
        "POST",
        "/api/v1/beliefs",
        Some(
            serde_json::json!({
                "holder_key": "matthew",
                "subject_key": "ember-journey",
                "predicate_key": "status",
                "current_value": "green",
                "scope": lantern(),
            })
            .to_string(),
        ),
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "S1 belief: {body}");
    let belief_id = body["belief"]["id"].as_str().expect("belief id").to_owned();

    let (status, body) = call(
        &original,
        "POST",
        "/api/v1/memory-items",
        Some(
            serde_json::json!({
                "kind": "lesson",
                "content": "Journey native lesson",
                "scope": lantern(),
                "holder_actor_id": "alice",
            })
            .to_string(),
        ),
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "S1 memory: {body}");

    // --- 2. retrieve within the appropriate scope --------------------------
    let (status, body) = call(
        &original,
        "POST",
        "/api/v1/epistemic/context",
        Some(
            serde_json::json!({"query": "ember journey", "scope": lantern(), "actor": "alice", "item_budget": 16})
                .to_string(),
        ),
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "S2 compile: {body}");
    let pack_json = body.to_string();
    assert!(
        pack_json.contains("green"),
        "S2: own belief retrievable in scope: {pack_json}"
    );
    assert!(
        pack_json.contains("Journey native lesson"),
        "S2: own memory retrievable in scope"
    );

    // --- 3. form or revise knowledge ---------------------------------------
    let correction = |target: &str, text: &str, value: &str, key: &str| {
        serde_json::json!({
            "target_belief_id": target,
            "correction_text": text,
            "replacement_value": value,
            "scope": lantern(),
            "idempotency_key": key,
        })
        .to_string()
    };
    let (status, body) = call(
        &original,
        "POST",
        "/api/v1/corrections",
        Some(correction(
            &belief_id,
            "journey revision one",
            "blue",
            "journey-K1",
        )),
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "S3 correction: {body}");
    // Supersede semantics: the original projection is preserved as history and
    // the revised knowledge lives on a NEW belief id carried in the response.
    let mut live_id = body["correction"]["reconciliation"]["belief"]["id"]
        .as_str()
        .expect("replacement belief id")
        .to_owned();
    assert_ne!(
        live_id, belief_id,
        "S3: revision produced a new live projection"
    );
    assert_eq!(
        body["correction"]["reconciliation"]["belief"]["current_value"], "blue",
        "S3: revised projection carries the new value"
    );
    let (status, old) = call(
        &original,
        "GET",
        &format!("/api/v1/beliefs/{belief_id}"),
        None,
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "S3 get original: {old}");
    assert_eq!(
        old["belief"]["state"], "superseded",
        "S3: original preserved as superseded history"
    );
    assert_eq!(
        old["belief"]["current_value"], "green",
        "S3: historical value intact"
    );
    let (status, history) = call(
        &original,
        "GET",
        &format!("/api/v1/beliefs/{belief_id}/history"),
        None,
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "S3 history: {history}");
    assert!(
        history["revisions"]
            .as_array()
            .map(|r| !r.is_empty())
            .unwrap_or(false),
        "S3: historical retrieval non-empty: {history}"
    );
    let (status, live) = call(
        &original,
        "GET",
        &format!("/api/v1/beliefs/{live_id}"),
        None,
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "S3 get live: {live}");
    assert_eq!(
        live["belief"]["current_value"], "blue",
        "S3: live projection revised"
    );

    // --- 4. preserve an unresolved objective -------------------------------
    // The objective still asserts the ORIGINAL value and no frontier is
    // declared: the answer cannot be established and the state is incomplete.
    let repo = SurrealEpistemicRepository::new(original.store.clone());
    let belief_now = repo
        .get_belief(&lighting_core::BeliefId::new(live_id.clone())?)
        .await?
        .expect("live belief");
    assert_eq!(
        belief_now.current_value, "blue",
        "S4: live value after first revision"
    );
    let unresolved = pack(
        vec![fact("ember-journey", "green")],
        vec![oriented(evidence_from(&belief_now, "R1"))],
        None,
    );
    let report = assess_resumption(&unresolved).expect("S4 assess");
    assert!(
        !report.answer_known(),
        "S4: objective unresolved — old value no longer holds"
    );
    assert!(!report.state_sufficient(), "S4: no frontier declared");
    assert!(
        report.evidence_required.iter().any(|request| matches!(
            request.target,
            lighting_core::resumption::RequestTarget::Frontier
        )),
        "S4: frontier request present: {:?}",
        report.evidence_required
    );
    eprintln!(
        "S4 answer={:?} gaps={:?}",
        report.current_answer, report.resumable_state
    );

    // --- 5. change a material assumption -----------------------------------
    let (status, body) = call(
        &original,
        "POST",
        "/api/v1/corrections",
        Some(correction(
            &live_id,
            "journey assumption change",
            "red",
            "journey-K2",
        )),
        Some(ALICE),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "S5 correction: {body}");
    live_id = body["correction"]["reconciliation"]["belief"]["id"]
        .as_str()
        .expect("second replacement belief id")
        .to_owned();
    assert_eq!(
        body["correction"]["reconciliation"]["belief"]["current_value"], "red",
        "S5: assumption change applied"
    );

    // --- 6. resume the objective -------------------------------------------
    let belief_changed = repo
        .get_belief(&lighting_core::BeliefId::new(live_id.clone())?)
        .await?
        .expect("live belief after assumption change");
    assert_eq!(belief_changed.current_value, "red", "S6: resumed value");
    let resumed = pack(
        vec![fact("ember-journey", "red")],
        vec![oriented(evidence_from(&belief_changed, "R2"))],
        Some("R2"),
    );
    let resumed_report = assess_resumption(&resumed).expect("S6 assess");
    assert!(
        resumed_report.answer_known(),
        "S6: resumed answer established: {:?}",
        resumed_report.current_answer
    );
    assert!(
        resumed_report.state_sufficient(),
        "S6: resumed state sufficient: {:?}",
        resumed_report.resumable_state
    );

    // --- 7. what remains valid vs what requires revalidation ----------------
    // Same current answer, but a STALE witness for the key is carried and a
    // rejected alternative is preserved regardless: the answer stays known
    // while the state demands refresh of exactly the stale record.
    let mut stale_witness = evidence_from(&belief_changed, "R2");
    stale_witness.record_id = "journey-stale-witness".to_owned();
    stale_witness.stale = true;
    let mut rejected = evidence_from(&belief_changed, "R2");
    rejected.record_id = "journey-rejected-path".to_owned();
    let split = pack(
        vec![fact("ember-journey", "red")],
        vec![
            oriented(evidence_from(&belief_changed, "R2")),
            OrientedRecord {
                lane: Lane::Beliefs,
                kind: RecordKind::Fact,
                disposition: Disposition::Evidence,
                evidence: stale_witness,
                source_pointer: None,
            },
            OrientedRecord {
                lane: Lane::Beliefs,
                kind: RecordKind::RejectedAlternative,
                disposition: Disposition::PreserveOnly,
                evidence: rejected,
                source_pointer: Some("journey:pointer".to_owned()),
            },
        ],
        Some("R2"),
    );
    let split_report = assess_resumption(&split).expect("S7 assess");
    eprintln!(
        "S7 answer_known={} state={:?} preserve={:?} required={:?}",
        split_report.answer_known(),
        split_report.resumable_state,
        split_report.preserve,
        split_report.evidence_required
    );
    assert!(
        split_report.answer_known(),
        "S7: current answer still valid"
    );
    assert!(
        !split_report.state_sufficient(),
        "S7: stale witness forces revalidation"
    );
    assert!(
        matches!(
            &split_report.resumable_state,
            lighting_core::resumption::StateStatus::Insufficient { gaps }
                if gaps.iter().any(|gap| matches!(gap, lighting_core::resumption::StateGap::StaleWitness { .. }))
        ),
        "S7: the gap names the stale record: {:?}",
        split_report.resumable_state
    );
    assert!(
        split_report.evidence_required.iter().any(|request| matches!(
            &request.target,
            lighting_core::resumption::RequestTarget::Record(id) if id.id == "journey-stale-witness"
        )),
        "S7: refresh request targets exactly the stale record: {:?}",
        split_report.evidence_required
    );
    assert_eq!(
        split_report.preserve.len(),
        1,
        "S7: rejected alternative preserved"
    );
    assert_eq!(
        split_report.preserve[0].source_pointer.as_deref(),
        Some("journey:pointer")
    );

    // --- 8. export, restore, repeat ----------------------------------------
    let export_dir = scratch("export");
    original.store.export_to(&export_dir).await?;

    // Authorization DECISION before restore (row count is not the claim).
    let fingerprint = credential_fingerprint("journey-alice-secret")?;
    let caller = Caller {
        principal: lighting_core::PrincipalId::new("alice")?,
        credential: fingerprint.clone(),
    };
    let grants_before = original.identity.grants_for(&caller.principal).await?;
    let before_ok = authorize(&caller, &grants_before, &lantern(), Access::Write);
    let wrong = Scope::from([("workshop".to_owned(), "other".to_owned())]);
    let before_wrong = authorize(&caller, &grants_before, &wrong, Access::Read);
    assert!(before_ok.is_ok(), "before: grant authorizes");
    assert!(before_wrong.is_err(), "before: wrong scope refused");

    let (restored_store, restored_path) = open_store("restored").await?;
    let restored = restored_store.restore_from(&export_dir).await?;
    assert!(restored.verified, "S8 restore verified");
    let restored_identity = SurrealIdentityRepository::new(restored_store.clone());

    // The same DECISIONS after restore.
    let grants_after = restored_identity.grants_for(&caller.principal).await?;
    let after_ok = authorize(&caller, &grants_after, &lantern(), Access::Write);
    let after_wrong = authorize(&caller, &grants_after, &wrong, Access::Read);
    assert!(
        format!("{after_ok:?}") == format!("{before_ok:?}"),
        "S8 DECISION drift on granted scope: before={before_ok:?} after={after_ok:?}"
    );
    assert!(
        format!("{after_wrong:?}") == format!("{before_wrong:?}"),
        "S8 DECISION drift on ungranted scope: before={before_wrong:?} after={after_wrong:?}"
    );
    assert!(
        after_ok.is_ok() && after_wrong.is_err(),
        "S8: decisions preserved"
    );

    // The restored system is byte-comparable at the snapshot level.
    let restored_export = scratch("restored-export");
    restored_store.export_to(&restored_export).await?;
    let changes = diff_snapshots(&export_dir, &restored_export).await?;
    assert!(
        changes.changed.values().map(|v| v.len()).sum::<usize>() == 0
            && changes.added.is_empty()
            && changes.removed.is_empty(),
        "S8: restored snapshot differs: {changes:?}"
    );

    // The same continuation state from the restored store.
    let restored_repo = SurrealEpistemicRepository::new(restored_store.clone());
    let belief_restored = restored_repo
        .get_belief(&lighting_core::BeliefId::new(live_id.clone())?)
        .await?
        .expect("restored live belief");
    let resumed_restored = pack(
        vec![fact("ember-journey", "red")],
        vec![oriented(evidence_from(&belief_restored, "R2"))],
        Some("R2"),
    );
    let restored_report = assess_resumption(&resumed_restored).expect("S8 assess");
    assert_eq!(
        format!("{restored_report:?}"),
        format!("{resumed_report:?}"),
        "S8: continuation state must be identical across export"
    );

    // A live routed call against the restored store: the grant works end to end.
    let mut restored_state = AppState::new_unready();
    let restored_identity_service = lighting_service::identity::IdentityService::new(
        restored_identity.clone(),
        IdentityMode::Require,
    );
    restored_state.epistemic_service = Some(
        EpistemicService::new_with_evidence(
            Arc::new(SurrealEpistemicRepository::new(restored_store.clone())),
            Arc::new(SurrealSourceRepository::new(restored_store.clone())),
            Arc::new(SurrealMemoryPathRepository::new(restored_store.clone())),
        )
        .with_identity(restored_identity_service.clone()),
    );
    restored_state.memory_service = Some(
        lighting_service::memory_ops::MemoryService::new(Arc::new(SurrealMemoryRepository::new(
            restored_store.clone(),
        )))
        .with_identity(restored_identity_service),
    );
    restored_state.mark_ready();
    let restored_app = build_router(restored_state);
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/epistemic/context")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, HeaderValue::from_str(ALICE)?);
    let response = restored_app
        .oneshot(
            builder
                .body(Body::from(
                    serde_json::json!({"query": "ember journey", "scope": lantern(), "actor": "alice", "item_budget": 8})
                        .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("router");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        status,
        StatusCode::OK,
        "S8 routed read on restored store: {body}"
    );
    assert!(
        body.to_string().contains("red"),
        "S8: restored store serves the revised value"
    );

    // --- 8b. converted-row provenance leg ----------------------------------
    // Restore D1-converted rows into the SAME restored store and assert the
    // three markers positively, then reach the converted memory item through a
    // holder-matched scoped read (the F-A4 gate, end to end after restore).
    let converted_dir = scratch("converted");
    let (converted_outcome, _) = lighting_migrate::write_logical_export(
        converted_fixture(),
        &converted_dir,
        Some("journey"),
    )
    .await?;
    assert_eq!(
        converted_outcome.report.rows_refused, 0,
        "converted fixture refuses nothing"
    );
    let after = restored_store.restore_from(&converted_dir).await?;
    assert!(after.verified, "converted rows restore verified");

    let converted_claim = restored_repo
        .get_claim(&lighting_core::ClaimId::new("claim_journey".to_owned())?)
        .await?
        .expect("converted claim readable");
    assert_eq!(
        converted_claim.extractor, "d1-import",
        "provenance marker: claim"
    );
    let converted_belief = restored_repo
        .get_belief(&lighting_core::BeliefId::new("belief_journey".to_owned())?)
        .await?
        .expect("converted belief readable");
    assert_eq!(
        format!("{:?}", converted_belief.trust_class),
        "MigratedCanonical",
        "provenance marker: belief"
    );
    let holder_access = lighting_core::ScopedMemoryAccess::new(lantern(), "agent:holder")?;
    let converted_visible = restored_repo
        .search_memory_items_scoped(&lighting_core::ScopedMemoryQuery {
            phrase: None,
            limit: 8,
            access: holder_access,
        })
        .await?;
    assert_eq!(
        converted_visible.items.len(),
        1,
        "converted memory item reachable by its holder after restore"
    );
    assert!(
        converted_visible.items[0].dedupe_key.starts_with("d1:"),
        "provenance marker: memory dedupe_key"
    );

    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&restored_export);
    let _ = std::fs::remove_dir_all(&converted_dir);
    let _ = std::fs::remove_dir_all(&restored_path);
    Ok(())
}
