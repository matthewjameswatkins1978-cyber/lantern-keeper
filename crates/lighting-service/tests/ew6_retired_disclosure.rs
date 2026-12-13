//! LK-EW6 PR-B — a pack discloses *which value* was retired, not only its id.
//!
//! The fresh-context trial found that a reader handed stale or superseded ids
//! still had no way to know what those ids used to say, so it either re-read
//! the store or guessed. `retired_records` closes that gap with a bounded,
//! copied-not-inferred disclosure of the retired value.
//!
//! This file proves the path end to end on a real embedded store: a belief that
//! a correction supersedes appears in `retired_records` with its retired value,
//! its state, and an explicit truncation flag when the value exceeds the bound.
//! Nothing here invents a suppressed total and nothing re-reads the store.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{Duration, Utc};
use lighting_core::{
    Belief, EpistemicRepository, MAX_RETIRED_RECORDS, MAX_RETIRED_VALUE_CHARS, NewBelief, Scope,
    TrustClass,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::{ContextCompileRequest, CorrectionRequest};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use uuid::Uuid;

fn scope() -> Scope {
    BTreeMap::from([("project".to_owned(), "retired".to_owned())])
}

struct Harness {
    repo: Arc<SurrealEpistemicRepository>,
    service: EpistemicService,
}

async fn harness() -> Result<Harness, Box<dyn std::error::Error + Send + Sync>> {
    let path = std::env::temp_dir().join(format!(
        "lantern-keeper-retired-{}",
        Uuid::new_v4().simple()
    ));
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew6_retired".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();

    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    let epistemic = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    epistemic.migrate().await?;
    let sources = Arc::new(SurrealSourceRepository::new(store.clone()));
    sources.migrate().await?;
    let memory_paths = Arc::new(SurrealMemoryPathRepository::new(store));
    memory_paths.migrate().await?;
    let service = EpistemicService::new_with_evidence(epistemic.clone(), sources, memory_paths);
    Ok(Harness {
        repo: epistemic,
        service,
    })
}

async fn seed_belief(
    repo: &SurrealEpistemicRepository,
    predicate_key: &str,
    value: &str,
    at: chrono::DateTime<Utc>,
) -> Result<Belief, Box<dyn std::error::Error + Send + Sync>> {
    let mut belief = Belief::new(NewBelief {
        holder_key: "matthew".to_owned(),
        subject_key: "release.pinned_target".to_owned(),
        predicate_key: predicate_key.to_owned(),
        current_value: value.to_owned(),
        scope: scope(),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: at,
        valid_from: Some(at),
        created_at: at,
    })
    .map_err(|error| format!("belief construction failed: {error}"))?;
    belief.updated_at = at;
    Ok(repo.store_belief(belief).await?)
}

fn correction(target: &Belief, replacement: &str) -> CorrectionRequest {
    CorrectionRequest {
        target_belief_id: Some(target.id.to_string()),
        target_query: None,
        correction_text: format!("EW6: adopt {replacement} as the corrected value"),
        replacement_value: replacement.to_owned(),
        context_pack_id: None,
        scope: BTreeMap::new(),
        idempotency_key: None,
        expected_revision: None,
    }
}

fn compile_request() -> ContextCompileRequest {
    ContextCompileRequest {
        query: "resume the release: pinned target rollback commit".to_owned(),
        actor: Some("matthew".to_owned()),
        project_hints: Vec::new(),
        scope: scope(),
        intent: Some("resume release work".to_owned()),
        item_budget: 16,
        token_budget: 4_000,
        task_context: None,
    }
}

/// A superseded belief must disclose the value it used to hold — bounded, and
/// with an explicit truncation flag rather than a silent cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superseded_beliefs_disclose_the_retired_value()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let harness = harness().await?;
    let base = Utc::now() - Duration::minutes(5);

    let short = seed_belief(&harness.repo, "rollback_target", "alpha-commit", base).await?;
    harness
        .service
        .record_correction(correction(&short, "gamma-commit"))
        .await?;

    let long_value = "beta-commit-".repeat(80); // 960 chars, past the bound.
    let long = seed_belief(
        &harness.repo,
        "rollback_commit",
        &long_value,
        base + Duration::minutes(1),
    )
    .await?;
    harness
        .service
        .record_correction(correction(&long, "gamma-commit"))
        .await?;

    let pack = harness
        .service
        .compile_context_scoped(compile_request())
        .await?;

    println!(
        "ew6-retired records={} ids={:?}",
        pack.retired_records.len(),
        pack.retired_records
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>()
    );
    assert!(
        !pack.retired_records.is_empty(),
        "a superseded belief must be disclosed as retired, not silently dropped from the pack"
    );
    assert!(
        pack.retired_records.len() <= MAX_RETIRED_RECORDS,
        "retired disclosure is bounded: {} records",
        pack.retired_records.len()
    );

    let short_record = pack
        .retired_records
        .iter()
        .find(|record| record.id == short.id.to_string())
        .ok_or("the superseded belief must appear in retired_records")?;
    assert_eq!(short_record.kind, "belief");
    assert_eq!(
        short_record.retired_value, "alpha-commit",
        "the retired value is disclosed verbatim, not as an id: {short_record:?}"
    );
    assert!(
        !short_record.truncated,
        "a value inside the bound is not marked truncated"
    );
    assert_ne!(
        short_record.state, "active",
        "the disclosure must say which state retired the value: {short_record:?}"
    );
    assert!(
        short_record.retired_at.is_some(),
        "a retired record carries when it stopped being current: {short_record:?}"
    );

    let long_record = pack
        .retired_records
        .iter()
        .find(|record| record.id == long.id.to_string())
        .ok_or("the long superseded belief must appear in retired_records")?;
    assert_eq!(
        long_record.retired_value.chars().count(),
        MAX_RETIRED_VALUE_CHARS,
        "the disclosed value is bounded in characters"
    );
    assert!(
        long_record.truncated,
        "an over-bound value must be flagged rather than silently shortened: {long_record:?}"
    );
    assert!(
        long_value.starts_with(&long_record.retired_value),
        "truncation keeps a prefix of the recorded value, never a summary"
    );

    Ok(())
}
