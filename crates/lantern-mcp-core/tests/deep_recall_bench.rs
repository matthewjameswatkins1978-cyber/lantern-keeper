//! LK-12B human deep-recall fixture harness (blinded).
//!
//! `bench/deep-recall/{docs,cases}.json` are committed synthetic fixtures. The
//! gold label in each case is read only *after* ranking, so this measures
//! recall rather than grading the harness against itself.
//!
//! What this measures: the selection layer over an already-fetched candidate
//! set — recall@1/recall@5, explicit abstention, estimated context tokens and
//! how many returned items would need hydration to see their full body. The
//! LIKE fetch gate is measured separately in `recall_matrix`; keeping the two
//! apart stops a fetch miss from being mistaken for a ranking miss.

use lantern_mcp_core::{RECALL_PREVIEW_CHARS, RecallCandidate, assemble_context};
use serde_json::Value;

const DOCS: &str = include_str!("../../../bench/deep-recall/docs.json");
const CASES: &str = include_str!("../../../bench/deep-recall/cases.json");

const ITEM_BUDGET: usize = 5;
const TOKEN_BUDGET: usize = 4_000;

struct Row {
    id: String,
    class: String,
    outcome: String,
    ranked: Vec<String>,
    hit_at_1: bool,
    hit_at_5: bool,
    abstained: bool,
    tokens: usize,
    hydration_calls: usize,
    ok: bool,
    failure: Option<String>,
}

fn candidates(docs: &Value) -> Vec<RecallCandidate> {
    docs["docs"]
        .as_array()
        .expect("docs array")
        .iter()
        .map(|doc| {
            RecallCandidate::note(
                doc["id"].as_str().expect("id").to_owned(),
                doc["body"].as_str().expect("body").to_owned(),
                doc["created_at"].as_str().expect("created_at").to_owned(),
                doc["source_id"].as_str().expect("source_id").to_owned(),
            )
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

#[test]
fn deep_recall_fixture_pack_scores_recall_abstention_and_cost() {
    let docs: Value = serde_json::from_str(DOCS).expect("docs json");
    let cases: Value = serde_json::from_str(CASES).expect("cases json");
    let pool = candidates(&docs);

    let mut rows: Vec<Row> = Vec::new();
    for case in cases["cases"].as_array().expect("cases array") {
        let id = case["id"].as_str().expect("case id").to_owned();
        let class = case["class"].as_str().expect("class").to_owned();
        let cues = case["cues"].as_str().expect("cues");

        // ---- blind phase: only cues go in ----
        let pack = assemble_context(pool.clone(), cues, ITEM_BUDGET, TOKEN_BUDGET);
        let ranked: Vec<String> = pack
            .items
            .iter()
            .map(|scored| scored.candidate.id.clone())
            .collect();

        // ---- scoring phase: gold is read only now ----
        let expected = &case["expected"];
        let outcome = expected["outcome"].as_str().expect("outcome");
        let gold = strings(&expected["gold"]);
        let allowed_extra = strings(&expected["allowed_extra"]);

        let hit_at_1 = ranked.first().map(|id| gold.contains(id)).unwrap_or(false);
        let hit_at_5 = ranked.iter().any(|id| gold.contains(id));
        let abstained = ranked.is_empty() && pack.no_match();
        let unexpected: Vec<&String> = ranked
            .iter()
            .filter(|id| !gold.contains(id) && !allowed_extra.contains(id))
            .collect();
        // How many returned items a caller would have to hydrate to read the
        // full body: bounded previews mean this is an extra call per item.
        let hydration_calls = pack
            .items
            .iter()
            .filter(|scored| scored.candidate.content.chars().count() > RECALL_PREVIEW_CHARS)
            .count();

        let ok = match outcome {
            "recall" => hit_at_5 && hit_at_1 && unexpected.is_empty(),
            "abstain" => abstained,
            other => panic!("unknown expected outcome {other:?} in {id}"),
        };
        let failure = if ok {
            None
        } else if outcome == "abstain" {
            Some(format!("expected abstention, returned {ranked:?}"))
        } else {
            Some(format!(
                "expected gold {gold:?} first, returned {ranked:?} (unexpected {unexpected:?})"
            ))
        };

        rows.push(Row {
            id,
            class,
            outcome: outcome.to_owned(),
            ranked,
            hit_at_1,
            hit_at_5,
            abstained,
            tokens: pack.estimated_tokens,
            hydration_calls,
            ok,
            failure,
        });
    }

    println!(
        "{:<6} {:<12} {:<8} {:>5} {:>5} {:>7} {:>5} {:>4}  ranked",
        "id", "class", "expect", "hit1", "hit5", "abstain", "tok", "hyd"
    );
    for row in &rows {
        println!(
            "{:<6} {:<12} {:<8} {:>5} {:>5} {:>7} {:>5} {:>4}  {:?}",
            row.id,
            row.class,
            row.outcome,
            row.hit_at_1,
            row.hit_at_5,
            row.abstained,
            row.tokens,
            row.hydration_calls,
            row.ranked
        );
    }

    let recalls: Vec<&Row> = rows.iter().filter(|row| row.outcome == "recall").collect();
    let abstains: Vec<&Row> = rows.iter().filter(|row| row.outcome == "abstain").collect();
    let total_tokens: usize = rows.iter().map(|row| row.tokens).sum();
    let total_hydration: usize = rows.iter().map(|row| row.hydration_calls).sum();
    println!(
        "\nsummary: cases={} recall@1={}/{} recall@5={}/{} abstention={}/{} tokens={} hydration_calls={}",
        rows.len(),
        recalls.iter().filter(|row| row.hit_at_1).count(),
        recalls.len(),
        recalls.iter().filter(|row| row.hit_at_5).count(),
        recalls.len(),
        abstains.iter().filter(|row| row.abstained).count(),
        abstains.len(),
        total_tokens,
        total_hydration
    );

    let failures: Vec<&Row> = rows.iter().filter(|row| !row.ok).collect();
    assert!(
        failures.is_empty(),
        "deep-recall fixture expectations failed: {:?}",
        failures
            .iter()
            .map(|row| (row.id.as_str(), row.failure.clone()))
            .collect::<Vec<_>>()
    );
    // The pack must actually exercise every declared class.
    for class in [
        "multi-cue",
        "partial-name",
        "multilingual",
        "temporal",
        "negative",
        "ambiguous",
        "token-cost",
    ] {
        assert!(
            rows.iter().any(|row| row.class == class),
            "fixture pack is missing class {class}"
        );
    }
}
