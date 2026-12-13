//! LK-MIMO Phase E — continuation envelope v2 (experiment, client-only).
//!
//! Extends the EW6 whitelist-closed resume envelope with the orientation
//! fields the LK-ACCELERATION continuation contract asks for, over the SAME
//! native Context Compiler output and the SAME synthetic corpus
//! (`fixtures/ew6-resume/corpus.json`). Production code stays untouched:
//! this transform lives in the test, so the slice is experiment evidence
//! for later productisation, not a shipped surface.
//!
//! What v2 adds over v1 (`ew6_resumption_fixture::resume_envelope`):
//! - `rejected_paths` / `constraints` / `failure_conditions`: RejectedPath,
//!   NegativeConstraint and Lesson soft memories the v1 envelope drops.
//!   (No Decision record kind exists in this lane - decisions live in the
//!   Memory note system; that cross-lane gap is recorded for Astra rather
//!   than faked with an always-empty field.)
//! - `retired_values`: the DOCUMENTED v1 gap — stale records were opaque
//!   ids, so an agent could not name which value was retired. v2 joins the
//!   pack's reported stale ids back to their records and carries the
//!   retired value, state and predicate beside the id;
//! - `uncertainty`: active selected beliefs below the confidence floor.
//!
//! Every added list is capped with a suppressed count (honest bound, never a
//! silent drop), the whitelist stays a CLOSED key set, and the v2 size is
//! measured against v1 with the compiler's own token formula. Numbers print
//! with `--nocapture`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use lighting_core::{
    Belief, BeliefState, EpistemicRepository, MemoryItemKind, NewBelief, NewSource, Scope, Source,
    SourceContent, SourceKind, SourceRepository, SourceTitle, StoreSourceResult, TrustClass,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::{ContextCompileRequest, MemoryItemRequest};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

const CORPUS: &str = include_str!("../../../fixtures/ew6-resume/corpus.json");
const NAMESPACE: &str = "continuation_v2";
const VERIFIED_STATE_CAP: usize = 6;
/// Cap for every v2 orientation list. The suppressed count discloses the cut.
const ORIENTATION_CAP: usize = 4;
/// Active beliefs below this confidence are disclosed as uncertainty.
const CONFIDENCE_FLOOR: f32 = 0.75;
/// The closed v2 key set. A key outside this list fails the run by
/// construction — availability language cannot appear in the envelope.
const V2_WHITELIST: &[&str] = &[
    "goal",
    "verified_state",
    "next_actions",
    "rejected_paths",
    "constraints",
    "failure_conditions",
    "retired_values",
    "uncertainty",
    "provenance",
    "stale",
];

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-continuation-v2-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = NAMESPACE.to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn fixture_scope() -> Scope {
    BTreeMap::from([(String::from("project"), String::from("ew6-fixture"))])
}

fn request(query: &str) -> ContextCompileRequest {
    ContextCompileRequest {
        query: query.to_owned(),
        actor: Some("ew6-fixture".to_owned()),
        project_hints: Vec::new(),
        scope: fixture_scope(),
        intent: None,
        item_budget: 64,
        token_budget: 4_000,
        task_context: None,
    }
}

/// Same formula as `lighting_service::epistemic_ops::estimate_tokens`
/// (chars/4, rounded up, minimum 1) so both sides speak the compiler's
/// token dialect.
fn estimate_tokens(value: &str) -> usize {
    value.chars().count().div_ceil(4).max(1)
}

async fn seed() -> Result<EpistemicService, Box<dyn std::error::Error>> {
    let corpus: Value = serde_json::from_str(CORPUS)?;
    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
    store.initialise_schema().await?;
    let epistemic_repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    epistemic_repo.migrate().await?;
    let source_repo = Arc::new(SurrealSourceRepository::new(store.clone()));
    source_repo.migrate().await?;
    let memory_path_repo = Arc::new(SurrealMemoryPathRepository::new(store.clone()));
    memory_path_repo.migrate().await?;
    let service = EpistemicService::new_with_evidence(
        epistemic_repo.clone(),
        source_repo.clone(),
        memory_path_repo,
    );

    let mut source_db_id = BTreeMap::new();
    for note in corpus["sources"].as_array().expect("sources array") {
        let seeded = source_repo
            .store(Source::create(NewSource {
                kind: SourceKind::Markdown,
                title: SourceTitle::new(note["title"].as_str().expect("title").to_owned())
                    .map_err(|error| format!("bad title: {error}"))?,
                content: SourceContent::new(note["content"].as_str().expect("content").to_owned())
                    .map_err(|error| format!("bad content: {error}"))?,
            }))
            .await?;
        match seeded {
            StoreSourceResult::Stored(source) => {
                source_db_id.insert(
                    note["id"].as_str().expect("id").to_owned(),
                    source.id().as_str().to_owned(),
                );
            }
            StoreSourceResult::Duplicate { existing_id, .. } => {
                source_db_id.insert(
                    note["id"].as_str().expect("id").to_owned(),
                    existing_id.as_str().to_owned(),
                );
            }
        }
    }

    let now = Utc::now();
    let scope = fixture_scope();
    for (index, entry) in corpus["beliefs"]
        .as_array()
        .expect("beliefs array")
        .iter()
        .enumerate()
    {
        let at = now + chrono::Duration::milliseconds(index as i64);
        let mut belief = Belief::new(NewBelief {
            holder_key: "matthew".to_owned(),
            subject_key: entry["subject_key"].as_str().expect("subject").to_owned(),
            predicate_key: entry["predicate_key"]
                .as_str()
                .expect("predicate")
                .to_owned(),
            current_value: entry["current_value"].as_str().expect("value").to_owned(),
            scope: scope.clone(),
            confidence: 0.9,
            trust_class: TrustClass::Direct,
            known_from: at,
            valid_from: Some(at),
            created_at: at,
        })?;
        belief.updated_at = at;
        if entry["state"].as_str() == Some("Superseded") {
            belief.state = BeliefState::Superseded;
            belief.stale = true;
        }
        epistemic_repo.store_belief(belief).await?;
    }

    for item in corpus["memory_items"].as_array().expect("items array") {
        let kind: MemoryItemKind = serde_json::from_value(item["kind"].clone())
            .map_err(|error| format!("bad memory kind: {error}"))?;
        let source_id = item["source_id"]
            .as_str()
            .and_then(|raw| source_db_id.get(raw).cloned());
        service
            .remember_soft(MemoryItemRequest {
                kind,
                content: item["content"].as_str().expect("content").to_owned(),
                source_id,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some("shared:matthew-lucy".to_owned()),
                scope: None,
                visible_to_holders: Vec::new(),
                salience: item["salience"].as_f64().unwrap_or(0.5) as f32,
                lesson_applicability: None,
            })
            .await?;
    }

    let bulk = &corpus["bulk"];
    let bulk_beliefs = bulk["beliefs"].as_u64().unwrap_or(0) as usize;
    let seed_text = bulk["content_seed"].as_str().unwrap_or("retrieval");
    for index in 0..bulk_beliefs {
        let at = now + chrono::Duration::milliseconds(1000 + index as i64);
        let mut belief = Belief::new(NewBelief {
            holder_key: "matthew".to_owned(),
            subject_key: format!("ew6.bulk.{index}"),
            predicate_key: format!("bulk_k{index}"),
            current_value: format!("{seed_text} item {index}"),
            scope: scope.clone(),
            confidence: 0.6,
            trust_class: TrustClass::Direct,
            known_from: at,
            valid_from: Some(at),
            created_at: at,
        })?;
        belief.updated_at = at;
        epistemic_repo.store_belief(belief).await?;
    }
    let bulk_items = bulk["items"].as_u64().unwrap_or(0) as usize;
    let bulk_kinds = [
        MemoryItemKind::Lesson,
        MemoryItemKind::Idea,
        MemoryItemKind::Fragment,
        MemoryItemKind::Quote,
    ];
    for index in 0..bulk_items {
        service
            .remember_soft(MemoryItemRequest {
                kind: bulk_kinds[index % bulk_kinds.len()],
                content: format!("{seed_text} follow-up {index}"),
                source_id: None,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some("shared:matthew-lucy".to_owned()),
                scope: None,
                visible_to_holders: Vec::new(),
                salience: 0.4,
                lesson_applicability: None,
            })
            .await?;
    }
    Ok(service)
}

/// Orientation extras the shared corpus does not carry (the corpus stays
/// untouched for EW6). Contents deliberately overlap the fixture query so
/// the compiler selects them — a lesson nobody retrieves cannot orient
/// anyone.
async fn seed_orientation_extras(
    service: &EpistemicService,
) -> Result<(), Box<dyn std::error::Error>> {
    let extras = [
        (
            MemoryItemKind::RejectedPath,
            "rejected path: bounded retrieval via full-context handover, too expensive",
        ),
        (
            MemoryItemKind::NegativeConstraint,
            "constraint: bounded retrieval must never skip the fmt gate",
        ),
        (
            MemoryItemKind::Lesson,
            "lesson: bounded retrieval must disclose truncation instead of dropping rows",
        ),
        (
            MemoryItemKind::Lesson,
            "lesson: bounded retrieval budgets must skip, never stop the pack",
        ),
        (
            MemoryItemKind::Lesson,
            "lesson: bounded retrieval phrase ties need token boundaries",
        ),
    ];
    for (kind, content) in extras {
        service
            .remember_soft(MemoryItemRequest {
                kind,
                content: content.to_owned(),
                source_id: None,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some("shared:matthew-lucy".to_owned()),
                scope: None,
                visible_to_holders: Vec::new(),
                salience: 0.7,
                lesson_applicability: None,
            })
            .await?;
    }
    Ok(())
}

fn orientation_list(items: Vec<String>) -> Value {
    let suppressed = items.len().saturating_sub(ORIENTATION_CAP);
    json!({
        "items": items.into_iter().take(ORIENTATION_CAP).collect::<Vec<_>>(),
        "suppressed": suppressed,
    })
}

/// The v1 envelope, replicated from `ew6_resumption_fixture::resume_envelope`
/// so the size comparison measures v2's delta against the real v1 shape.
fn v1_envelope(pack: &lighting_core::ContextPack) -> Value {
    let goal = pack
        .current_beliefs
        .iter()
        .find(|belief| belief.predicate_key == "goal")
        .map(|belief| belief.current_value.clone());
    let verified_all: Vec<Value> = pack
        .current_beliefs
        .iter()
        .filter(|belief| belief.predicate_key != "goal")
        .map(|belief| {
            json!({
                "predicate": belief.predicate_key,
                "value": belief.current_value,
            })
        })
        .collect();
    let suppressed = verified_all.len().saturating_sub(VERIFIED_STATE_CAP);
    let next_actions: Vec<&str> = pack
        .soft_memories
        .iter()
        .filter(|item| item.kind == MemoryItemKind::OpenLoop)
        .map(|item| item.content.as_str())
        .collect();
    let mut sources: Vec<String> = pack
        .soft_memories
        .iter()
        .filter_map(|item| item.source_id.clone())
        .collect();
    sources.extend(pack.source_refs.iter().cloned());
    sources.sort();
    sources.dedup();
    let sections: Vec<Value> = pack
        .sections
        .iter()
        .map(|section| {
            json!({
                "source_id": section.source_id,
                "title": section.title,
                "start_byte": section.start_byte,
                "end_byte": section.end_byte,
            })
        })
        .collect();
    let mut stale_ids = pack.omitted_stale_ids.clone();
    stale_ids.extend(pack.retrieval_trace.excluded_stale_ids.iter().cloned());
    stale_ids.sort();
    stale_ids.dedup();
    json!({
        "goal": goal,
        "verified_state": {
            "items": verified_all.into_iter().take(VERIFIED_STATE_CAP).collect::<Vec<_>>(),
            "suppressed": suppressed,
        },
        "next_actions": next_actions,
        "provenance": { "sources": sources, "sections": sections },
        "stale": { "reported_ids": stale_ids },
    })
}

/// The v2 envelope: v1 fields verbatim plus the orientation additions.
/// `all_beliefs` is the repository view used only to join reported stale
/// ids back to their retired values — the join the v1 contract could not
/// express.
fn v2_envelope(pack: &lighting_core::ContextPack, all_beliefs: &[Belief]) -> Value {
    let mut base = v1_envelope(pack);
    let object = base.as_object_mut().expect("v1 envelope is an object");

    let pick = |kind: MemoryItemKind| -> Vec<String> {
        pack.soft_memories
            .iter()
            .filter(|item| item.kind == kind)
            .map(|item| item.content.clone())
            .collect()
    };
    object.insert(
        "rejected_paths".to_owned(),
        orientation_list(pick(MemoryItemKind::RejectedPath)),
    );
    object.insert(
        "constraints".to_owned(),
        orientation_list(pick(MemoryItemKind::NegativeConstraint)),
    );
    let failures = pick(MemoryItemKind::Lesson);
    object.insert("failure_conditions".to_owned(), orientation_list(failures));

    let reported: BTreeSet<String> = pack
        .omitted_stale_ids
        .iter()
        .chain(pack.retrieval_trace.excluded_stale_ids.iter())
        .cloned()
        .collect();
    let retired: Vec<String> = all_beliefs
        .iter()
        .filter(|belief| reported.contains(belief.id.as_str()))
        .map(|belief| {
            format!(
                "{} = \"{}\" (state {:?}, retired, id {})",
                belief.predicate_key, belief.current_value, belief.state, belief.id
            )
        })
        .collect();
    object.insert("retired_values".to_owned(), orientation_list(retired));

    let uncertainty: Vec<String> = pack
        .current_beliefs
        .iter()
        .filter(|belief| belief.confidence < CONFIDENCE_FLOOR)
        .map(|belief| {
            format!(
                "{} = \"{}\" (confidence {:.2})",
                belief.predicate_key, belief.current_value, belief.confidence
            )
        })
        .collect();
    object.insert("uncertainty".to_owned(), orientation_list(uncertainty));
    base
}

async fn build_pack(
    service: &EpistemicService,
) -> Result<(lighting_core::ContextPack, Vec<Belief>), Box<dyn std::error::Error>> {
    let query = "bounded retrieval goal next";
    let pack = service.compile_context(request(query)).await?;
    let all_beliefs = service.list_beliefs(true).await?;
    Ok((pack, all_beliefs))
}

/// Gate 1: the whitelist is exactly the closed v2 key set, the v1 fields
/// keep their shape, and no agent-availability term can appear by
/// construction.
#[tokio::test]
async fn v2_whitelist_is_closed_and_v1_fields_survive() -> Result<(), Box<dyn std::error::Error>> {
    let service = seed().await?;
    seed_orientation_extras(&service).await?;
    let (pack, all_beliefs) = build_pack(&service).await?;

    let v2 = v2_envelope(&pack, &all_beliefs);
    let mut keys: Vec<String> = v2
        .as_object()
        .expect("envelope is an object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    let mut expected: Vec<String> = V2_WHITELIST.iter().map(|key| (*key).to_owned()).collect();
    expected.sort();
    assert_eq!(
        keys, expected,
        "whitelist must be exactly the closed v2 set"
    );

    let corpus: Value = serde_json::from_str(CORPUS)?;
    let availability_terms: Vec<String> = corpus["expect"]["availability_terms"]
        .as_array()
        .expect("availability terms")
        .iter()
        .map(|term| term.as_str().expect("term").to_owned())
        .collect();
    let serialized = serde_json::to_string(&v2)?;
    for term in &availability_terms {
        assert!(
            !serialized.contains(term),
            "availability term {term} leaked into the envelope"
        );
    }

    // v1 fields keep their shape inside v2.
    assert!(v2["goal"].is_string(), "goal survives");
    assert!(
        v2["verified_state"]["items"].is_array(),
        "verified_state survives"
    );
    assert!(v2["next_actions"].is_array(), "next_actions survives");
    assert!(
        v2["provenance"]["sources"].is_array(),
        "provenance survives"
    );
    assert!(v2["stale"]["reported_ids"].is_array(), "stale survives");
    Ok(())
}

/// Gate 2 — the documented v1 gap: stale records were opaque ids. v2 must
/// NAME the retired value beside the id, so an agent can tell a retired
/// value from a live one.
#[tokio::test]
async fn retired_value_is_nameable_not_opaque() -> Result<(), Box<dyn std::error::Error>> {
    let service = seed().await?;
    seed_orientation_extras(&service).await?;
    let (pack, all_beliefs) = build_pack(&service).await?;

    let v2 = v2_envelope(&pack, &all_beliefs);
    let reported_ids: Vec<String> = v2["stale"]["reported_ids"]
        .as_array()
        .expect("reported ids")
        .iter()
        .map(|id| id.as_str().expect("id").to_owned())
        .collect();
    assert!(
        !reported_ids.is_empty(),
        "the superseded corpus belief must be reported as stale"
    );

    let retired = v2["retired_values"]["items"]
        .as_array()
        .expect("retired items");
    assert_eq!(
        retired.len(),
        reported_ids.len(),
        "every reported stale id gains its retired value"
    );
    let joined = retired
        .iter()
        .map(|entry| entry.as_str().expect("retired entry"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("old_deadline"),
        "the retired predicate is nameable:\n{joined}"
    );
    assert!(
        joined.contains("ship on the superseded november date"),
        "the retired VALUE is nameable, not opaque:\n{joined}"
    );
    assert!(
        joined.contains("Superseded"),
        "the retired state travels with the value:\n{joined}"
    );
    assert_eq!(
        v2["retired_values"]["suppressed"].as_u64(),
        Some(0),
        "one stale record, nothing suppressed"
    );
    Ok(())
}

/// Gate 3: rejected paths, constraints and failure conditions are captured —
/// and the failure list proves the cap discloses instead of dropping.
#[tokio::test]
async fn orientation_fields_capture_decisions_constraints_and_failures()
-> Result<(), Box<dyn std::error::Error>> {
    let service = seed().await?;
    seed_orientation_extras(&service).await?;
    let (pack, all_beliefs) = build_pack(&service).await?;
    let v2 = v2_envelope(&pack, &all_beliefs);

    let rejected = v2["rejected_paths"]["items"]
        .as_array()
        .expect("rejected paths");
    assert!(
        rejected.iter().any(|entry| {
            entry
                .as_str()
                .is_some_and(|text| text.contains("full-context handover"))
        }),
        "the seeded rejected path must be captured: {rejected:?}"
    );
    let constraints = v2["constraints"]["items"].as_array().expect("constraints");
    assert!(
        constraints
            .iter()
            .any(|entry| { entry.as_str().is_some_and(|text| text.contains("fmt gate")) }),
        "the seeded negative constraint must be captured: {constraints:?}"
    );

    let failures = v2["failure_conditions"]["items"]
        .as_array()
        .expect("failures");
    assert!(
        failures.len() <= ORIENTATION_CAP,
        "failure list respects the cap: {failures:?}"
    );
    assert!(
        failures.iter().any(|entry| {
            entry
                .as_str()
                .is_some_and(|text| text.contains("disclose truncation"))
        }),
        "a bounded-retrieval lesson is present: {failures:?}"
    );
    let suppressed = v2["failure_conditions"]["suppressed"]
        .as_u64()
        .expect("suppressed count");
    assert!(
        suppressed >= 1,
        "more lessons than the cap — the overflow must be disclosed, got {suppressed}"
    );
    Ok(())
}

/// Gate 4: low-confidence active state is disclosed as uncertainty, capped
/// with a suppressed count (the corpus carries 40 confidence-0.6 bulk
/// beliefs, so suppression is real, not theoretical).
#[tokio::test]
async fn uncertainty_lists_low_confidence_active_state() -> Result<(), Box<dyn std::error::Error>> {
    let service = seed().await?;
    seed_orientation_extras(&service).await?;
    let (pack, all_beliefs) = build_pack(&service).await?;
    let v2 = v2_envelope(&pack, &all_beliefs);

    let items = v2["uncertainty"]["items"].as_array().expect("uncertainty");
    assert!(!items.is_empty(), "bulk beliefs are low confidence");
    assert!(
        items.len() <= ORIENTATION_CAP,
        "uncertainty respects the cap"
    );
    for entry in items {
        let text = entry.as_str().expect("uncertainty entry");
        assert!(
            text.contains("confidence 0.60"),
            "confidence travels: {text}"
        );
    }
    let suppressed = v2["uncertainty"]["suppressed"]
        .as_u64()
        .expect("suppressed count");
    assert!(
        suppressed >= 1,
        "40 low-confidence beliefs exist — suppression must be disclosed, got {suppressed}"
    );
    Ok(())
}

/// Gate 5: size. v2 must stay bounded against v1 on the same pack; both
/// numbers print with --nocapture so the delta is evidence, not a claim.
#[tokio::test]
async fn v2_size_is_measured_against_v1() -> Result<(), Box<dyn std::error::Error>> {
    let service = seed().await?;
    seed_orientation_extras(&service).await?;
    let (pack, all_beliefs) = build_pack(&service).await?;

    let v1 = serde_json::to_string(&v1_envelope(&pack))?;
    let v2 = serde_json::to_string(&v2_envelope(&pack, &all_beliefs))?;
    let v1_tokens = estimate_tokens(&v1);
    let v2_tokens = estimate_tokens(&v2);
    println!("continuation envelope v1 tokens={v1_tokens} v2 tokens={v2_tokens}");
    println!("v2 envelope: {v2}");

    assert!(v1_tokens > 0, "v1 measured");
    assert!(
        v2_tokens <= v1_tokens + 700,
        "v2 pays a bounded premium over v1: v1={v1_tokens} v2={v2_tokens}"
    );
    // Hard ceiling: the envelope stays an envelope, not a context pack.
    assert!(v2_tokens <= 1_500, "v2 stays compact: {v2_tokens} tokens");
    Ok(())
}
