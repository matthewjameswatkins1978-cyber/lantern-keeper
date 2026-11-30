//! LK-12B runtime acceptance: the ranked lane on the native store, against the
//! same blind fixture pack the hosted lane was measured on.
//!
//! Four questions, answered with numbers and with negatives rather than praise:
//!   1. does the ranked lane beat the shipped whole-phrase baseline on the 12
//!      blind cases, and does it keep gold at rank 1?
//!   2. do negative cues abstain instead of returning near misses?
//!   3. can the lane reach another project's rows, or a superseded row?
//!   4. does bootstrap re-establish the index after a wipe, or is the index a
//!      one-time accident of the first migrate?
//!
//! Embedded SurrealKV only. No production contact, no network, no private data:
//! the fixture bodies are the committed synthetic pack.

use std::path::PathBuf;

use chrono::{DateTime, TimeZone, Utc};
use lighting_core::{
    Memory, MemoryKind, MemoryRepository, MemorySearchQuery, NewMemory, ProjectId,
};
use lighting_store_surreal::{RankedLane, StoreConfig, SurrealMemoryRepository, SurrealStore};
use serde_json::Value;
use uuid::Uuid;

const DOCS: &str = include_str!("../../../bench/deep-recall/docs.json");
const CASES: &str = include_str!("../../../bench/deep-recall/cases.json");
const TOP_K: usize = 5;
const LANTERN: &str = "lantern";
const OTHER: &str = "other-project";

fn store_path() -> PathBuf {
    std::env::temp_dir().join(format!("lantern-12b-ranked-{}", Uuid::new_v4().simple()))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "lk12b".to_owned();
    config.database = "ranked_runtime".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn project(raw: &str) -> ProjectId {
    ProjectId::new(raw.to_owned()).expect("fixture project id is acceptable")
}

fn at(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap())
}

fn memory_for(body: &str, project_id: Option<ProjectId>, created_at: DateTime<Utc>) -> Memory {
    Memory::new(NewMemory {
        content: body.to_owned(),
        kind: MemoryKind::Fact,
        project_id,
        confidence: 0.9,
        importance: 0.5,
        recorded_at: created_at,
        known_at: created_at,
        observed_at: Some(created_at),
        valid_from: created_at,
        valid_until: None,
        agent: "lk-12b-fixture".to_owned(),
        derived_from: Vec::new(),
        updates: Vec::new(),
        extends: Vec::new(),
        supersedes: Vec::new(),
        contradicts: Vec::new(),
        supports: Vec::new(),
    })
    .expect("fixture memory is valid")
}

struct Seed {
    body: String,
    created_at: String,
    label: Option<String>,
}

fn seeds() -> Vec<Seed> {
    let docs: Value = serde_json::from_str(DOCS).expect("docs json");
    docs["docs"]
        .as_array()
        .expect("docs")
        .iter()
        .map(|doc| Seed {
            body: doc["body"].as_str().expect("body").to_owned(),
            created_at: doc["created_at"].as_str().expect("created_at").to_owned(),
            label: doc["id"].as_str().map(str::to_owned),
        })
        .collect()
}

/// Case strings are owned: the JSON parse is local, so borrowing from it would
/// return references to dropped memory — the compiler caught exactly that.
struct Case {
    id: String,
    cues: String,
    gold: Vec<String>,
    abstain: bool,
}

fn cases() -> Vec<Case> {
    let raw: Value = serde_json::from_str(CASES).expect("cases json");
    raw["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| Case {
            id: case["id"].as_str().expect("id").to_owned(),
            cues: case["cues"].as_str().expect("cues").to_owned(),
            gold: case["expected"]["gold"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            abstain: case["expected"]["outcome"].as_str() == Some("abstain"),
        })
        .collect()
}

#[tokio::test]
async fn ranked_lane_beats_phrase_baseline_without_widening_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(store_path())).await?;
    let repository = SurrealMemoryRepository::new(store.clone());
    repository.migrate().await?;

    // Seed the blind pack into one project, and label-tag each row so a gold id
    // can be resolved without reading it back through the lane under test.
    let mut labels: Vec<(String, String)> = Vec::new();
    for seed in seeds() {
        let memory = memory_for(&seed.body, Some(project(LANTERN)), at(&seed.created_at));
        let stored = repository
            .store(memory)
            .await
            .map_err(|error| format!("seed store failed: {error}"))?;
        if let Some(label) = seed.label {
            labels.push((label, stored.id.to_string()));
        }
    }
    assert_eq!(labels.len(), seeds().len(), "every fixture doc is stored");

    let id_for = |label: &str| -> Option<String> {
        labels
            .iter()
            .find(|(name, _)| name == label)
            .map(|(_, id)| id.clone())
    };

    let mut baseline_hits = 0usize;
    let mut baseline_top = 0usize;
    let mut ranked_hits = 0usize;
    let mut ranked_top = 0usize;
    let mut abstentions_correct = 0usize;
    let mut abstentions_total = 0usize;
    let mut ranked_rows = 0usize;
    let mut baseline_rows = 0usize;

    println!(
        "{:<7} {:<28} {:>4} {:>4} {:>4} {:>4}  lanes",
        "case", "cues", "bN", "bHit", "rN", "rHit"
    );

    for case in cases() {
        let query = MemorySearchQuery {
            project_id: Some(project(LANTERN)),
            phrase: Some(case.cues.clone()),
            ..Default::default()
        };
        let baseline = repository.search(&query).await?;
        let ranked = repository.search_ranked(&query, TOP_K).await?;

        // Comparator: the shipped whole-phrase substring lane, bounded to the
        // same top-k so neither side wins by returning more.
        let baseline_ids: Vec<String> = baseline
            .iter()
            .take(TOP_K)
            .map(|memory| memory.id.to_string())
            .collect();
        let ranked_ids: Vec<String> = ranked
            .hits
            .iter()
            .map(|hit| hit.memory.id.to_string())
            .collect();
        let gold_ids: Vec<String> = case.gold.iter().filter_map(|label| id_for(label)).collect();

        let hit = |ids: &[String]| gold_ids.iter().any(|gold| ids.contains(gold));
        let top = |ids: &[String]| {
            ids.first()
                .map(|first| gold_ids.iter().any(|gold| gold == first))
                .unwrap_or(false)
        };

        baseline_rows += baseline_ids.len();
        ranked_rows += ranked_ids.len();

        if case.abstain {
            abstentions_total += 1;
            // A negative cue must return nothing from EITHER lane. Returning a
            // near miss here would be the widening this ticket forbids.
            assert!(
                ranked_ids.is_empty(),
                "negative cue {:?} returned {ranked_ids:?} from the ranked lane",
                case.cues
            );
            assert!(
                baseline_ids.is_empty(),
                "negative cue {:?} returned {baseline_ids:?} from the baseline lane",
                case.cues
            );
            abstentions_correct += 1;
        } else {
            baseline_hits += usize::from(hit(&baseline_ids));
            baseline_top += usize::from(top(&baseline_ids));
            ranked_hits += usize::from(hit(&ranked_ids));
            ranked_top += usize::from(top(&ranked_ids));
            assert!(
                hit(&ranked_ids),
                "case {} ({:?}) must be recalled, got {ranked_ids:?} vs gold {:?}",
                case.id,
                case.cues,
                case.gold
            );
        }

        println!(
            "{:<7} {:<28} {:>4} {:>4} {:>4} {:>4}  {:?}",
            case.id,
            case.cues,
            baseline_ids.len(),
            usize::from(hit(&baseline_ids)),
            ranked_ids.len(),
            usize::from(hit(&ranked_ids)),
            ranked.lanes()
        );
    }

    let recall_cases = cases().iter().filter(|case| !case.abstain).count();
    println!(
        "summary: recall_cases={recall_cases} baseline_hit@5={baseline_hits} \
         baseline_top1={baseline_top} ranked_hit@5={ranked_hits} ranked_top1={ranked_top} \
         abstentions={abstentions_correct}/{abstentions_total} \
         baseline_rows={baseline_rows} ranked_rows={ranked_rows}"
    );

    assert_eq!(
        abstentions_correct, abstentions_total,
        "every negative cue must abstain"
    );
    assert!(
        ranked_hits >= baseline_hits,
        "the ranked lane must not lose recall against the shipped baseline"
    );
    assert!(
        ranked_hits > 0,
        "the ranked lane must actually answer; a zero here means the index is \
         silently missing, which is the failure EW3 found by running it"
    );

    // Scope: a decoy in another project holds the same words. A scoped read must
    // never return it, and the unscoped read must, so the filter is proven
    // rather than assumed.
    let decoy_body = "The copper heron is on shelf nine.";
    let decoy = repository
        .store(memory_for(decoy_body, Some(project(OTHER)), Utc::now()))
        .await?;
    let scoped = repository
        .search_ranked(
            &MemorySearchQuery {
                project_id: Some(project(LANTERN)),
                phrase: Some("copper heron shelf nine".to_owned()),
                ..Default::default()
            },
            TOP_K,
        )
        .await?;
    assert!(
        scoped.hits.iter().all(|hit| hit.memory.id != decoy.id),
        "scoped ranked read returned a row from another project"
    );
    let unscoped = repository
        .search_ranked(
            &MemorySearchQuery {
                phrase: Some("copper heron shelf nine".to_owned()),
                ..Default::default()
            },
            TOP_K,
        )
        .await?;
    assert!(
        unscoped.hits.iter().any(|hit| hit.memory.id == decoy.id),
        "the decoy must be findable when no scope is requested, otherwise this \
         test proves nothing about the filter"
    );

    // Liveness: a superseded row must leave the active lane.
    let superseded = repository
        .supersede(&decoy.id, Utc::now())
        .await
        .map_err(|error| format!("supersede failed: {error}"))?;
    assert_eq!(superseded.status, lighting_core::MemoryStatus::Superseded);
    let after = repository
        .search_ranked(
            &MemorySearchQuery {
                project_id: Some(project(OTHER)),
                phrase: Some("copper heron shelf nine".to_owned()),
                ..Default::default()
            },
            TOP_K,
        )
        .await?;
    assert!(
        after.hits.iter().all(|hit| hit.memory.id != decoy.id),
        "a superseded row must not appear in an active-only ranked read"
    );

    // Disclosure: every hit names its lane, and a hit answered exactly says so.
    for hit in &scoped.hits {
        // Literal lanes carry a fixed score; only BM25 carries a computed one.
        match hit.lane {
            RankedLane::Exact | RankedLane::Identifier => assert!(hit.score >= 1.0),
            RankedLane::Bm25 => assert!(hit.score >= 0.0),
        }
    }

    Ok(())
}

#[tokio::test]
async fn bootstrap_rebuilds_the_index_after_a_wipe() -> Result<(), Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(store_path())).await?;
    let repository = SurrealMemoryRepository::new(store.clone());
    repository.migrate().await?;

    let body = "The copper heron is on shelf nine.";
    repository
        .store(memory_for(body, Some(project(LANTERN)), Utc::now()))
        .await
        .map_err(|error| format!("seed store failed: {error}"))?;
    let cues = MemorySearchQuery {
        project_id: Some(project(LANTERN)),
        phrase: Some("copper heron shelf nine".to_owned()),
        ..Default::default()
    };
    assert!(
        !repository
            .search_ranked(&cues, TOP_K)
            .await?
            .hits
            .is_empty(),
        "the lane must work before the wipe, or this test proves nothing"
    );

    // Wipe the rows, keep the schema, re-run bootstrap: a restore replays
    // bootstrap rather than restoring a separate index artefact, so the lane has
    // to come back from DDL alone.
    store.query("DELETE memory;").await?;
    repository.migrate().await?;
    let after_wipe = repository.search_ranked(&cues, TOP_K).await?;
    assert!(
        after_wipe.hits.is_empty(),
        "the wipe must actually empty the table before re-seeding"
    );

    repository
        .store(memory_for(body, Some(project(LANTERN)), Utc::now()))
        .await
        .map_err(|error| format!("re-seed store failed: {error}"))?;
    let rebuilt = repository.search_ranked(&cues, TOP_K).await?;
    assert!(
        !rebuilt.hits.is_empty(),
        "bootstrap must re-establish the index: an empty result here means the \
         index was a one-time accident of the first migrate"
    );

    // Bounded read: the lane never returns more than asked for, and says so.
    let bounded = repository.search_ranked(&cues, 1).await?;
    assert!(bounded.hits.len() <= 1);
    let unbounded_phrase = MemorySearchQuery {
        project_id: Some(project(LANTERN)),
        phrase: Some("heron".to_owned()),
        ..Default::default()
    };
    let many = repository.search_ranked(&unbounded_phrase, 64).await?;
    assert!(many.hits.len() <= 64);

    Ok(())
}
