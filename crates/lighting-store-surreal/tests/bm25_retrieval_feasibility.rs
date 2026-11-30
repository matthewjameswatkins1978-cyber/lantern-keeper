//! EW3 feasibility: SurrealDB 4.0.1 native analyzer/BM25 versus the shipped
//! lexical baseline, plus a separate exact title/identifier lane.
//!
//! Self-contained by design: it defines its own table, analyzer and indexes in
//! an isolated embedded store, and reads no product code path. `memory_store.rs`
//! (EW1's file) is not edited — the baseline shape is *replicated* here from the
//! shipped query so the comparison is against what exists, not an aspiration.
//!
//! Baseline replicated read-only from `MemoryStore::search`:
//!   SELECT * FROM memory ... content CONTAINS $phrase
//!   ORDER BY importance DESC, confidence DESC, known_at DESC, id ASC   (no LIMIT)
//!
//! Two engine facts learned by running 4.0.1 rather than reading about it, and
//! encoded here:
//!   1. a FULLTEXT index takes ONE column ("Expected one column, found 2"), so
//!      the BM25 lane indexes a concatenated `searchable` projection;
//!   2. statement-level errors do NOT surface from `.await?` alone — every DDL
//!      and write calls `.check()?`, otherwise a failed CREATE looks like an
//!      empty corpus.
//!
//! Run: `cargo test -p lighting-store-surreal --test bm25_retrieval_feasibility -- --nocapture`

use std::path::PathBuf;

use lighting_store_surreal::{StoreConfig, SurrealStore};
use serde_json::Value;
use surrealdb::types::Object;
use uuid::Uuid;

const LABELS: &str = include_str!("fixtures/ew3-labels.json");
const TOP_K: usize = 5;

fn store_path() -> PathBuf {
    std::env::temp_dir().join(format!("lantern-ew3-bm25-{}", Uuid::new_v4().simple()))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew3".to_owned();
    config.database = "bm25_feasibility".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

/// Record ids are selected as strings (`type::string(id)`) so conversion cannot
/// silently drop every row and turn a real result into a fake zero.
fn record_ids(rows: &[Object]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| row.get("id").cloned())
        .filter_map(|value| value.into_t::<String>().ok())
        .map(|raw| {
            raw.trim_matches(|ch| ch == '\u{27E8}' || ch == '\u{27E9}')
                .trim_start_matches("doc:")
                .to_owned()
        })
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

struct Row {
    case: String,
    cues: String,
    gold: Vec<String>,
    baseline_n: usize,
    baseline_hit: bool,
    baseline_top: bool,
    bm25_n: usize,
    bm25_hit: bool,
    bm25_top: bool,
    exact_n: usize,
    exact_hit: bool,
}

fn scored(ranked: &[String], gold: &[String]) -> (bool, bool) {
    let hit = ranked
        .iter()
        .take(TOP_K)
        .any(|candidate| gold.iter().any(|id| id == candidate));
    let top = ranked
        .first()
        .map(|first| gold.iter().any(|id| id == first))
        .unwrap_or(false);
    (hit, top)
}

#[tokio::test]
async fn bm25_and_exact_lane_feasibility_on_db4() -> Result<(), Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(store_path())).await?;

    // SurrealDB 4.0.1 syntax, taken from the pinned crate's own tests: analyzers
    // are defined, not assumed builtin, and a FULLTEXT index takes one column.
    store
        .query(
            "DEFINE ANALYZER IF NOT EXISTS lantern_ws TOKENIZERS blank,class FILTERS lowercase;
             DEFINE TABLE IF NOT EXISTS doc SCHEMAFULL;
             DEFINE FIELD IF NOT EXISTS external_id ON doc TYPE string;
             DEFINE FIELD IF NOT EXISTS title ON doc TYPE string;
             DEFINE FIELD IF NOT EXISTS body ON doc TYPE string;
             DEFINE FIELD IF NOT EXISTS searchable ON doc TYPE string;
             DEFINE INDEX IF NOT EXISTS doc_fts ON doc FIELDS searchable FULLTEXT ANALYZER lantern_ws BM25;
             DEFINE INDEX IF NOT EXISTS doc_exact ON doc FIELDS external_id, title;",
        )
        .await?
        .check()?;

    let labels: Value = serde_json::from_str(LABELS)?;
    let mut created = 0usize;
    for doc in labels["docs"].as_array().expect("docs") {
        let title = doc["title"].as_str().expect("title");
        let body = doc["body"].as_str().expect("body");
        store
            .query(
                "CREATE type::record('doc', $id) CONTENT {
                    external_id: $external_id,
                    title: $title,
                    body: $body,
                    searchable: $searchable
                 }",
            )
            .bind(("id", doc["id"].as_str().expect("id").to_owned()))
            .bind((
                "external_id",
                doc["external_id"].as_str().expect("external_id").to_owned(),
            ))
            .bind(("title", title.to_owned()))
            .bind(("body", body.to_owned()))
            .bind(("searchable", format!("{title}\n{body}")))
            .await?
            .check()?;
        created += 1;
    }
    let expected_docs = labels["docs"].as_array().expect("docs").len();
    assert_eq!(
        created, expected_docs,
        "every fixture document must be created"
    );
    let stored: Vec<Object> = store
        .query("SELECT record::id(id) AS id FROM doc")
        .await?
        .take(0)?;
    assert_eq!(
        stored.len(),
        expected_docs,
        "the corpus must actually be present before any lane is measured"
    );

    let mut rows: Vec<Row> = Vec::new();
    for case in labels["cases"].as_array().expect("cases") {
        let case_id = case["id"].as_str().expect("case id").to_owned();
        let cues = case["cues"].as_str().expect("cues").to_owned();
        let gold = strings(&case["gold"]);

        // L1 — shipped lexical baseline: one whole-phrase substring match.
        let baseline: Vec<Object> = store
            .query(
                "SELECT record::id(id) AS id FROM doc
                 WHERE body CONTAINS $q OR title CONTAINS $q
                 ORDER BY id ASC",
            )
            .bind(("q", cues.clone()))
            .await?
            .take(0)?;

        // L2 — native BM25 over the analyzer index, bounded to TOP_K.
        let bm25: Vec<Object> = store
            .query(
                "SELECT record::id(id) AS id, search::score(1) AS score FROM doc
                 WHERE searchable @1@ $q
                 ORDER BY score DESC, id ASC
                 LIMIT $k",
            )
            .bind(("q", cues.clone()))
            .bind(("k", TOP_K as i64))
            .await?
            .take(0)?;

        // L3 — exact title/identifier lane: precise, and nothing else.
        let exact: Vec<Object> = store
            .query(
                "SELECT record::id(id) AS id FROM doc
                 WHERE external_id = $q OR title = $q
                 ORDER BY id ASC",
            )
            .bind(("q", cues.clone()))
            .await?
            .take(0)?;

        let baseline_ids = record_ids(&baseline);
        let bm25_ids = record_ids(&bm25);
        let exact_ids = record_ids(&exact);
        let (baseline_hit, baseline_top) = scored(&baseline_ids, &gold);
        let (bm25_hit, bm25_top) = scored(&bm25_ids, &gold);
        let (exact_hit, _) = scored(&exact_ids, &gold);

        rows.push(Row {
            case: case_id,
            cues,
            gold,
            baseline_n: baseline_ids.len(),
            baseline_hit,
            baseline_top,
            bm25_n: bm25_ids.len(),
            bm25_hit,
            bm25_top,
            exact_n: exact_ids.len(),
            exact_hit,
        });
    }

    println!(
        "{:<7} {:>4} {:>5} {:>4} | {:>4} {:>5} {:>4} | {:>4} {:>5}  cue",
        "case", "bN", "bHit", "bT1", "mN", "mHit", "mT1", "eN", "eHit"
    );
    for row in &rows {
        println!(
            "{:<7} {:>4} {:>5} {:>4} | {:>4} {:>5} {:>4} | {:>4} {:>5}  {}",
            row.case,
            row.baseline_n,
            row.baseline_hit,
            row.baseline_top,
            row.bm25_n,
            row.bm25_hit,
            row.bm25_top,
            row.exact_n,
            row.exact_hit,
            row.cues
        );
    }

    let positives = rows.iter().filter(|row| !row.gold.is_empty()).count();
    let negatives = rows.len() - positives;
    let baseline_hits = rows.iter().filter(|row| row.baseline_hit).count();
    let bm25_hits = rows.iter().filter(|row| row.bm25_hit).count();
    let baseline_rows: usize = rows.iter().map(|row| row.baseline_n).sum();
    let bm25_rows: usize = rows.iter().map(|row| row.bm25_n).sum();
    let exact_inventions = rows
        .iter()
        .filter(|row| row.exact_hit && row.gold.is_empty())
        .count();
    println!(
        "\nsummary: cases={} positives={positives} negatives={negatives} \
         baseline_hits={baseline_hits} bm25_hits={bm25_hits} \
         baseline_rows={baseline_rows} bm25_rows={bm25_rows} exact_false_positives={exact_inventions}",
        rows.len()
    );

    // Labelled expectations, asserted rather than eyeballed.
    assert_eq!(
        exact_inventions, 0,
        "the exact lane must never invent a hit from prose"
    );
    assert!(
        bm25_hits >= baseline_hits,
        "BM25 must not do worse than the substring baseline: bm25={bm25_hits} baseline={baseline_hits}"
    );
    let multi = rows
        .iter()
        .find(|row| row.case == "dc-01")
        .expect("dc-01 present");
    assert!(
        !multi.baseline_hit && multi.bm25_hit,
        "dc-01 must show the substring baseline missing and BM25 hitting: \
         baseline={} bm25={}",
        multi.baseline_hit,
        multi.bm25_hit
    );

    // Negatives abstain in every lane.
    for row in rows.iter().filter(|row| row.gold.is_empty()) {
        assert!(
            !row.bm25_hit && !row.baseline_hit && !row.exact_hit,
            "negative case {} must not produce a hit",
            row.case
        );
    }

    // Exact lane positive control: the real identifier still resolves.
    let title_hit: Vec<Object> = store
        .query("SELECT record::id(id) AS id FROM doc WHERE title = $q ORDER BY id ASC")
        .bind(("q", "Pochade".to_owned()))
        .await?
        .take(0)?;
    assert_eq!(
        record_ids(&title_hit),
        vec!["doc-pochade".to_owned()],
        "exact title lane must resolve a known title"
    );

    store.shutdown().await?;
    Ok(())
}

/// Scope must constrain the BM25 lane, not merely decorate it: a document in
/// another project must be unreachable even when it matches the query text.
///
/// This is the composition test the first harness deliberately lacked — an FTS
/// index that cannot be combined with an indexed scope filter is not usable in
/// a scoped memory service, however good its ranking looks.
#[tokio::test]
async fn bm25_lane_respects_exact_scope_filter() -> Result<(), Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(store_path())).await?;
    store
        .query(
            "DEFINE ANALYZER IF NOT EXISTS lantern_ws TOKENIZERS blank,class FILTERS lowercase;
             DEFINE TABLE IF NOT EXISTS doc SCHEMAFULL;
             DEFINE FIELD IF NOT EXISTS project ON doc TYPE string;
             DEFINE FIELD IF NOT EXISTS searchable ON doc TYPE string;
             DEFINE INDEX IF NOT EXISTS doc_scope ON doc FIELDS project;
             DEFINE INDEX IF NOT EXISTS doc_fts ON doc FIELDS searchable FULLTEXT ANALYZER lantern_ws BM25;",
        )
        .await?
        .check()?;

    for (id, project) in [("doc-a", "project=alpha"), ("doc-b", "project=beta")] {
        store
            .query(
                "CREATE type::record('doc', $id) CONTENT {
                    project: $project, searchable: $searchable
                 }",
            )
            .bind(("id", id.to_owned()))
            .bind(("project", project.to_owned()))
            .bind(("searchable", "the copper heron is on shelf nine".to_owned()))
            .await?
            .check()?;
    }

    for (project, expected) in [("project=alpha", "doc-a"), ("project=beta", "doc-b")] {
        let scoped: Vec<Object> = store
            .query(
                "SELECT record::id(id) AS id, search::score(1) AS score FROM doc
                 WHERE project = $project AND searchable @1@ $q
                 ORDER BY score DESC, id ASC
                 LIMIT $k",
            )
            .bind(("project", project.to_owned()))
            .bind(("q", "copper heron".to_owned()))
            .bind(("k", 5i64))
            .await?
            .take(0)?;
        assert_eq!(
            record_ids(&scoped),
            vec![expected.to_owned()],
            "scope {project} must return exactly its own document"
        );
    }

    store.shutdown().await?;
    Ok(())
}
