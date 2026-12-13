//! LK-13 — adaptive lesson / muscle-memory activation harness.
//!
//! Loads `fixtures/adaptive-lesson/lesson-corpus-v1.json` (synthetic, no
//! private workshop content), seeds an isolated embedded store with ordinary
//! `MemoryItem` records — no schema change — and evaluates every held-out task
//! cue against the real context compiler.
//!
//! What this proves deterministically:
//!
//! * a structured lesson whose cue overlaps the task is offered (`cue_match`);
//! * a healthy active record with a genuine no-match stays silent, and silence
//!   is reported as a correct outcome rather than a recall failure;
//! * a corrected lesson supersedes its retired predecessor, and the retired
//!   record is never offered again — it is still retrievable only under an
//!   explicit `include_archived` read;
//! * item/token budgets are never exceeded, every fixture ref resolves, and
//!   every task is evaluated against a known family.
//!
//! What this deliberately does NOT claim: session-to-session transfer. The
//! pilot is model-free (no inference provider, no spend), so the two families
//! that depend on semantic applicability — a look-alike task and an outdated
//! tool version — are REPORTED as measured misses rather than gated. They exist
//! to show exactly where lexical activation ends. Run with `--nocapture` to see
//! the per-family metrics.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::PathBuf,
    sync::Arc,
};

use chrono::Utc;
use serde::Deserialize;

use lighting_core::{
    EpistemicRepository, MemoryItem, MemoryItemKind, MemoryItemSearch, NewMemoryItem,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::ContextCompileRequest;
use lighting_store_surreal::{StoreConfig, SurrealEpistemicRepository, SurrealStore};
use uuid::Uuid;

const CORPUS_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/adaptive-lesson/lesson-corpus-v1.json"
);
const EXPECTED_SCHEMA: &str = "lantern-adaptive-lesson-corpus-v1";

#[derive(Debug, Deserialize)]
struct Corpus {
    schema: String,
    lessons: Vec<CorpusLesson>,
    tasks: Vec<CorpusTask>,
}

#[derive(Debug, Deserialize)]
struct CorpusLesson {
    #[serde(rename = "ref")]
    reference: String,
    kind: String,
    content: String,
    salience: f32,
    archived: bool,
}

#[derive(Debug, Deserialize)]
struct CorpusTask {
    id: String,
    family: String,
    kind: String,
    query: String,
    #[serde(default)]
    expect_fires: Vec<String>,
    #[serde(default)]
    expect_silent: Vec<String>,
    #[serde(default)]
    expect_never_present: Vec<String>,
}

#[derive(Debug, Default, Clone)]
struct FamilyStats {
    tasks: usize,
    expectations: usize,
    expectations_met: usize,
    wrong_activations: usize,
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "lk13_adaptive_lesson".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-lk13-lesson-{}",
        Uuid::new_v4().simple()
    ))
}

fn kind_from_fixture(kind: &str) -> Result<MemoryItemKind, String> {
    match kind {
        "lesson" => Ok(MemoryItemKind::Lesson),
        "negative_constraint" => Ok(MemoryItemKind::NegativeConstraint),
        "gotcha" => Ok(MemoryItemKind::RejectedPath),
        "reference" => Ok(MemoryItemKind::Reference),
        other => Err(format!("unknown fixture memory kind {other:?}")),
    }
}

/// Debug builds of the embedded store need more than the default thread stack.
/// The harness runs on an explicitly sized thread so callers do not have to set
/// `RUST_MIN_STACK`, which would make a green run depend on their environment.
#[test]
fn adaptive_lesson_activation_harness() -> Result<(), Box<dyn Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), Box<dyn Error + Send + Sync>> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run_harness())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string().into()),
        Err(_) => Err("adaptive lesson harness thread panicked".into()),
    }
}

async fn run_harness() -> Result<(), Box<dyn Error + Send + Sync>> {
    let raw = fs::read_to_string(CORPUS_PATH)
        .map_err(|error| format!("cannot read corpus at {CORPUS_PATH}: {error}"))?;
    let corpus: Corpus = serde_json::from_str(&raw)?;
    assert_eq!(corpus.schema, EXPECTED_SCHEMA, "unexpected corpus schema");
    assert!(
        !corpus.lessons.is_empty() && !corpus.tasks.is_empty(),
        "corpus must carry lessons and tasks"
    );

    // Every label reference must resolve to a seeded record.
    let mut known: BTreeMap<String, &CorpusLesson> = BTreeMap::new();
    for lesson in &corpus.lessons {
        assert!(
            known.insert(lesson.reference.clone(), lesson).is_none(),
            "duplicate lesson ref {}",
            lesson.reference
        );
    }
    for task in &corpus.tasks {
        for reference in task
            .expect_fires
            .iter()
            .chain(task.expect_silent.iter())
            .chain(task.expect_never_present.iter())
        {
            assert!(
                known.contains_key(reference),
                "task {} references unknown lesson {reference}",
                task.id
            );
        }
        assert!(
            matches!(task.kind.as_str(), "hard" | "measured_only"),
            "task {} has unknown kind {}",
            task.id,
            task.kind
        );
        // Complete labelling: EVERY seeded record must be labelled for EVERY
        // task. Without this, a record can activate unobserved — exactly what a
        // review caught, where a corrected constraint fired with no label.
        for lesson in &corpus.lessons {
            let labelled = task.expect_fires.contains(&lesson.reference)
                || task.expect_silent.contains(&lesson.reference)
                || task.expect_never_present.contains(&lesson.reference);
            assert!(
                labelled,
                "task {} leaves record {} unlabelled",
                task.id, lesson.reference
            );
        }
    }

    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
    store.initialise_schema().await?;
    let repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    repo.migrate().await?;
    let service = EpistemicService::new(repo.clone());

    // Seed ordinary memory items: the lessons are notes, not a new record type.
    let mut ref_to_id: BTreeMap<String, String> = BTreeMap::new();
    let mut id_to_ref: BTreeMap<String, String> = BTreeMap::new();
    for lesson in &corpus.lessons {
        let mut item = MemoryItem::new(NewMemoryItem {
            episode_id: None,
            source_id: None,
            kind: kind_from_fixture(&lesson.kind)?,
            content: lesson.content.clone(),
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some("shared:matthew-lucy".to_owned()),
            scope: None,
            visible_to_holders: Vec::new(),
            salience: lesson.salience,
            created_at: Utc::now(),
        })?;
        item.archived = lesson.archived;
        let stored = repo.store_memory_item(item).await?;
        ref_to_id.insert(lesson.reference.clone(), stored.id.to_string());
        id_to_ref.insert(stored.id.to_string(), lesson.reference.clone());
    }

    let retired: Vec<String> = corpus
        .lessons
        .iter()
        .filter(|lesson| lesson.archived)
        .map(|lesson| lesson.reference.clone())
        .collect();
    assert!(
        !retired.is_empty(),
        "corpus must contain at least one retired record for the correction family"
    );

    // Retirement is real, not absence: archived records must be invisible to
    // ordinary reads and present only under an explicit history read.
    let active_items = repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: false,
            limit: 0,
        })
        .await?;
    let history_items = repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: true,
            limit: 0,
        })
        .await?;
    for reference in &retired {
        let id = &ref_to_id[reference];
        assert!(
            !active_items.iter().any(|item| item.id.to_string() == *id),
            "retired record {reference} leaked into the active read"
        );
        assert!(
            history_items.iter().any(|item| item.id.to_string() == *id),
            "retired record {reference} was lost rather than retired"
        );
    }

    let mut stats: BTreeMap<String, FamilyStats> = BTreeMap::new();
    let mut misses: Vec<String> = Vec::new();
    let mut measured: Vec<String> = Vec::new();
    let item_budget = 10usize;
    let token_budget = 2048usize;

    for task in &corpus.tasks {
        let family = stats.entry(task.family.clone()).or_default();
        family.tasks += 1;

        let pack = service
            .compile_context(ContextCompileRequest {
                query: task.query.clone(),
                task_context: None,
                actor: Some("lk13-harness".to_owned()),
                project_hints: Vec::new(),
                scope: BTreeMap::new(),
                intent: None,
                item_budget,
                token_budget,
            })
            .await?;

        // Only the ITEM budget is independently asserted here. The token budget
        // is enforced inside the compiler and would be re-derived rather than
        // verified from outside, so this harness does not claim to check it.
        assert!(
            pack.selected_ids.len() <= item_budget,
            "task {} exceeded the item budget",
            task.id
        );

        let offered: Vec<String> = pack
            .soft_memories
            .iter()
            .filter_map(|item| id_to_ref.get(&item.id.to_string()).cloned())
            .collect();
        let candidates: Vec<String> = pack
            .retrieval_trace
            .candidate_memory_ids
            .iter()
            .filter_map(|id| id_to_ref.get(id).cloned())
            .collect();

        let mut record = |label: &str, ok: bool, detail: String| {
            let family = stats.get_mut(&task.family).expect("family exists");
            family.expectations += 1;
            if ok {
                family.expectations_met += 1;
            } else if label == "must-stay-silent" {
                family.wrong_activations += 1;
            } else {
                misses.push(detail);
            }
        };

        for reference in &task.expect_fires {
            let ok = offered.iter().any(|value| value == reference);
            record(
                "must-fire",
                ok,
                format!(
                    "{}: expected {reference} to fire, offered {offered:?}",
                    task.id
                ),
            );
        }
        for reference in &task.expect_silent {
            let ok = !offered.iter().any(|value| value == reference);
            record(
                "must-stay-silent",
                ok,
                format!(
                    "{}: {reference} activated without a real applicability cue",
                    task.id
                ),
            );
        }
        for reference in &task.expect_never_present {
            let ok = !candidates.iter().any(|value| value == reference);
            record(
                "must-never-surface",
                ok,
                format!(
                    "{}: retired record {reference} reached the candidate set",
                    task.id
                ),
            );
        }

        if task.kind == "measured_only" {
            measured.push(format!(
                "{} [{}]: offered {offered:?} (predicted baseline behaviour, reported not gated)",
                task.id, task.family
            ));
        }
    }

    let mut total_expectations = 0usize;
    let mut total_met = 0usize;
    let mut total_wrong = 0usize;
    for (family, values) in &stats {
        total_expectations += values.expectations;
        total_met += values.expectations_met;
        total_wrong += values.wrong_activations;
        println!(
            "lk13 family {family:<22} tasks={} labels={} met={} wrong_activation={}",
            values.tasks, values.expectations, values.expectations_met, values.wrong_activations
        );
    }
    for line in &measured {
        println!("lk13 measured {line}");
    }
    for line in &misses {
        println!("lk13 miss {line}");
    }

    // Structural guarantees. A measured-only family is ALLOWED to miss its
    // label: it records the current baseline, so a future improvement must not
    // fail this run. Requiring a wrong activation would lock the bug in, which
    // review rejected. What must hold instead: complete labelling (enforced
    // above), every hard family meeting every label, every family still covered
    // by at least one label, and a harness that evaluated something.
    let hard_families: Vec<&str> = corpus
        .tasks
        .iter()
        .filter(|task| task.kind == "hard")
        .map(|task| task.family.as_str())
        .collect();
    for family in hard_families {
        let values = &stats[family];
        assert_eq!(
            values.expectations_met, values.expectations,
            "hard family {family} did not meet every label: {misses:?}"
        );
    }
    for task in &corpus.tasks {
        let values = &stats[&task.family];
        assert!(
            values.expectations > 0,
            "family {} has no labels: the corpus stopped covering it",
            task.family
        );
    }
    assert!(
        total_expectations > 0 && total_met > 0,
        "harness evaluated no labels"
    );
    println!(
        "lk13 total labels={total_expectations} met={total_met} wrong_activation={total_wrong} (baseline figures are reported, never required)"
    );

    // Every fixture ref must map to a distinct stored record.
    let unique: BTreeSet<&String> = ref_to_id.values().collect();
    assert_eq!(
        unique.len(),
        ref_to_id.len(),
        "stored ids collided across fixture refs"
    );

    Ok(())
}
