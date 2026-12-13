//! LK-R3-M: real claim snapshot churn, using store-written claim rows.
//!
//! The earlier claim-churn evidence named claim ids in a synthetic `ChangeSet`, because I had not
//! found a claim write path and said so rather than implying a stronger fixture. That was wrong:
//! `EpistemicRepository::store_claim` exists (`epistemic_store.rs`), so a genuine two-snapshot claim
//! diff is producible. This test replaces the synthetic naming with the real thing.
//!
//! What it proves: two exports of the same store where ONLY claims differ produce a change set whose
//! `epistemic_claim` entry is non-empty and whose `belief` entry is absent, and the bridge accepts
//! that diff without refusal and without producing a single belief edit — so no cached belief answer
//! needs rematerialising for a change that cannot alter a Row.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use lighting_core::{
    Belief, BeliefId, BeliefState, Claim, EpistemicRepository, NewBelief, NewClaim,
    PredicateStatus, Row, Scope, SemanticKey, Stance, TrustClass, materialize,
};
use lighting_store_surreal::invalidation_bridge::bridge;
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealLedgerRepository, SurrealMemoryPathRepository,
    SurrealMemoryRepository, SurrealSourceRepository, SurrealStore, diff_snapshots,
};
use uuid::Uuid;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-r3m-claim-churn-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "r3m_claim_churn".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(
    path: PathBuf,
    database: &str,
) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path, database)).await?;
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
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

fn scope() -> Scope {
    BTreeMap::from([("project".to_owned(), "lantern".to_owned())])
}

fn belief(id: &str, predicate: &str, value: &str) -> Belief {
    let now = Utc::now();
    let mut belief = Belief::new(NewBelief {
        holder_key: "reader".to_owned(),
        subject_key: "workshop".to_owned(),
        predicate_key: predicate.to_owned(),
        current_value: value.to_owned(),
        scope: scope(),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: now,
        valid_from: None,
        created_at: now,
    })
    .expect("belief fixture");
    belief.id = BeliefId::new(id.to_owned()).expect("fixture id");
    belief
}

fn claim(value: &str, dedupe: &str) -> Claim {
    Claim::new(NewClaim {
        episode_id: None,
        source_id: None,
        evidence_span: None,
        subject_key: "workshop".to_owned(),
        predicate_key: Some("gate-state".to_owned()),
        predicate_candidate: None,
        predicate_status: PredicateStatus::Resolved,
        value: value.to_owned(),
        scope: scope(),
        polarity: true,
        originator_actor_id: "matthew".to_owned(),
        speaker_actor_id: "matthew".to_owned(),
        transmitter_actor_id: None,
        holder_actor_id: Some("matthew".to_owned()),
        stance: Stance::Endorsing,
        framing_path: Vec::new(),
        confidence: 0.9,
        known_at: Utc::now(),
        valid_from: None,
        valid_to: None,
        extractor: dedupe.to_owned(),
        extractor_version: "1".to_owned(),
        created_at: Utc::now(),
    })
    .expect("claim fixture")
}

#[tokio::test]
async fn a_real_claim_only_snapshot_pair_produces_no_belief_edits()
-> Result<(), Box<dyn std::error::Error>> {
    let dir_a = test_path("snap-a");
    let dir_b = test_path("snap-b");

    // Snapshot A: one belief and one claim.
    let store_a = open_store(test_path("store-a"), "a").await?;
    let repo_a = SurrealEpistemicRepository::new(store_a.clone());
    let gate = belief("gate", "gate-state", "green at 5c65dd7");
    repo_a.store_belief(gate.clone()).await?;
    repo_a
        .store_claim(claim("green at 5c65dd7", "claim-a"))
        .await?;
    store_a.export_to(&dir_a).await?;
    let _ = store_a.shutdown().await;

    // Snapshot B: the SAME belief, a DIFFERENT claim. Only claims differ.
    let store_b = open_store(test_path("store-b"), "b").await?;
    let repo_b = SurrealEpistemicRepository::new(store_b.clone());
    repo_b.store_belief(gate.clone()).await?;
    repo_b
        .store_claim(claim("still green after review", "claim-b"))
        .await?;
    store_b.export_to(&dir_b).await?;
    let _ = store_b.shutdown().await;

    let changes = diff_snapshots(&dir_a, &dir_b).await?;
    assert!(
        changes
            .added
            .get("epistemic_claim")
            .map(|ids| !ids.is_empty())
            .unwrap_or(false)
            || changes
                .changed
                .get("epistemic_claim")
                .map(|ids| !ids.is_empty())
                .unwrap_or(false),
        "the fixture must actually change claims, otherwise this test proves nothing"
    );
    assert!(
        changes
            .added
            .get("belief")
            .map(|ids| ids.is_empty())
            .unwrap_or(true)
            && changes
                .changed
                .get("belief")
                .map(|ids| ids.is_empty())
                .unwrap_or(true)
            && changes
                .removed
                .get("belief")
                .map(|ids| ids.is_empty())
                .unwrap_or(true),
        "beliefs must be identical across the pair, got {changes:?}"
    );

    // The consumer consequence: no refusal, no belief edits, cached answers reusable unchanged.
    let stamp = lighting_core::QueryStamp {
        snapshot: changes.from.clone(),
        scope: scope(),
        holder: "reader".to_owned(),
        permissions: "unchanged".to_owned(),
        rule_revision: "unchanged".to_owned(),
    };
    let outcome = bridge(&changes, &dir_a, &dir_b, &stamp).await?;
    assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
    assert!(
        outcome.batches.is_empty(),
        "a claim-only pair must produce no belief edits, got {:?}",
        outcome.batches
    );

    let rows = vec![Row {
        record_id: "belief:gate".to_owned(),
        key: SemanticKey::new("workshop", "gate-state").expect("key"),
        value: gate.current_value.clone(),
        state: BeliefState::Active,
    }];
    let answer = materialize(
        &rows,
        &SemanticKey::new("workshop", "gate-state").expect("key"),
    );
    assert_eq!(answer.value.as_deref(), Some("green at 5c65dd7"));

    let _ = std::fs::remove_dir_all(dir_a);
    let _ = std::fs::remove_dir_all(dir_b);
    Ok(())
}
