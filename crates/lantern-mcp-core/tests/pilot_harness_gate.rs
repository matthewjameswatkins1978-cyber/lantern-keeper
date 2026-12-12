//! LK-MIMO Phase B gate 1 — deterministic pilot harness (no model, no
//! shared resources, frozen committed fixtures).
//!
//! Validates the ARMS MECHANICALLY before any model run can waste spend:
//!   - B1 (conventional vector arm): TF-IDF cosine over the same candidate
//!     pool — model-free, no provider, no new dependency. A vector arm the
//!     mission asked for, implemented the cheapest honest way.
//!   - B2 (strong exact + lexical arm): the shipped `assemble_context`
//!     path (exact, phrase, token boundaries, fuzzy fallback).
//!
//! What is GATED: determinism, budget adherence, and abstention exactly
//! when the arm has no signal (the deep-recall negatives are built with no
//! shared lexical signal, so a lexical vector arm must score them zero).
//! What is only REPORTED: arm quality (recall@1/@5 per case) — quality is
//! a pilot RESULT, not a harness property, and must never be gated by the
//! harness that measures it. Numbers print with `--nocapture`.

use lantern_mcp_core::{RecallCandidate, assemble_context};
use lighting_core::lexical::context_tokens;
use serde_json::Value;
use std::collections::BTreeMap;

const DOCS: &str = include_str!("../../../bench/deep-recall/docs.json");
const CASES: &str = include_str!("../../../bench/deep-recall/cases.json");

const ITEM_BUDGET: usize = 5;
const TOKEN_BUDGET: usize = 4_000;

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

fn gold_strings(value: &Value) -> Vec<String> {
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

/// B1: TF-IDF cosine similarity, deterministic tie-break (score desc, id
/// asc). Zero-similarity candidates are dropped, so an empty result means
/// "no signal", never "budget cut".
fn tfidf_rank(pool: &[RecallCandidate], query: &str, k: usize) -> Vec<String> {
    let n = pool.len() as f64;
    let mut document_frequency: BTreeMap<String, usize> = BTreeMap::new();
    let doc_tokens: Vec<Vec<String>> = pool
        .iter()
        .map(|candidate| context_tokens(&candidate.content))
        .collect();
    for tokens in &doc_tokens {
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for token in tokens {
            if seen.insert(token.as_str()) {
                *document_frequency.entry(token.clone()).or_insert(0) += 1;
            }
        }
    }
    let idf = |token: &str| -> f64 {
        let df = document_frequency.get(token).copied().unwrap_or(0) as f64;
        ((n + 1.0) / (df + 1.0)).ln() + 1.0
    };

    let query_tokens = context_tokens(query);
    let mut query_weight: BTreeMap<String, f64> = BTreeMap::new();
    for token in &query_tokens {
        *query_weight.entry(token.clone()).or_insert(0.0) += 1.0;
    }
    let query_norm = query_weight
        .values()
        .map(|weight| weight * weight)
        .sum::<f64>()
        .sqrt();
    if query_norm == 0.0 {
        return Vec::new();
    }

    let mut scored: Vec<(f64, String)> = Vec::new();
    for (index, candidate) in pool.iter().enumerate() {
        let mut term_frequency: BTreeMap<String, f64> = BTreeMap::new();
        for token in &doc_tokens[index] {
            *term_frequency.entry(token.clone()).or_insert(0.0) += 1.0;
        }
        let mut dot = 0.0;
        let mut doc_weight = 0.0;
        for (token, tf) in &term_frequency {
            let weight = tf * idf(token);
            doc_weight += weight * weight;
            if let Some(query_tf) = query_weight.get(token) {
                dot += weight * (query_tf * idf(token));
            }
        }
        let doc_norm = doc_weight.sqrt();
        if dot == 0.0 || doc_norm == 0.0 {
            continue;
        }
        scored.push((dot / (query_norm * doc_norm), candidate.id.clone()));
    }
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.1.cmp(&right.1))
    });
    scored.into_iter().take(k).map(|(_, id)| id).collect()
}

fn b2_rank(pool: &[RecallCandidate], cues: &str) -> Vec<String> {
    let pack = assemble_context(pool.to_vec(), cues, ITEM_BUDGET, TOKEN_BUDGET);
    pack.items
        .iter()
        .map(|scored| scored.candidate.id.clone())
        .collect()
}

struct ArmReport {
    recall_cases: usize,
    hit_at_1: usize,
    hit_at_5: usize,
    abstains_correct: usize,
}

fn run_arm(arm: &str, cases: &Value, rank: impl Fn(&str) -> Vec<String>) -> ArmReport {
    let mut report = ArmReport {
        recall_cases: 0,
        hit_at_1: 0,
        hit_at_5: 0,
        abstains_correct: 0,
    };
    for case in cases["cases"].as_array().expect("cases array") {
        let id = case["id"].as_str().expect("case id");
        let class = case["class"].as_str().expect("class");
        let cues = case["cues"].as_str().expect("cues");
        let expected = &case["expected"];
        let outcome = expected["outcome"].as_str().expect("outcome");
        let gold = gold_strings(&expected["gold"]);

        let ranked = rank(cues);
        println!(
            "pilot-gate arm={arm} case={id} class={class} outcome={outcome} ranked={ranked:?} gold={gold:?}"
        );

        match outcome {
            "recall" => {
                report.recall_cases += 1;
                if ranked.first().is_some_and(|top| gold.contains(top)) {
                    report.hit_at_1 += 1;
                }
                if ranked.iter().any(|item| gold.contains(item)) {
                    report.hit_at_5 += 1;
                }
            }
            "abstain" => {
                if ranked.is_empty() {
                    report.abstains_correct += 1;
                }
            }
            other => panic!("unknown expected outcome {other:?} in {id}"),
        }
    }
    println!(
        "pilot-gate summary arm={arm} recall_cases={} hit@1={} hit@5={} abstains_correct={}/4",
        report.recall_cases, report.hit_at_1, report.hit_at_5, report.abstains_correct
    );
    report
}

/// Mechanics gate: both arms are deterministic, respect the item budget,
/// and abstain exactly when they have no signal. Quality numbers print but
/// are never asserted — the harness must not grade the arms it measures.
#[test]
fn pilot_harness_gate_deterministic_bounded_and_honest() {
    let docs: Value = serde_json::from_str(DOCS).expect("docs json");
    let cases: Value = serde_json::from_str(CASES).expect("cases json");
    let pool = candidates(&docs);
    assert!(!pool.is_empty(), "fixture pool loaded");

    // Determinism: identical input, identical output — both arms, twice.
    for case in cases["cases"].as_array().expect("cases array") {
        let cues = case["cues"].as_str().expect("cues");
        assert_eq!(
            tfidf_rank(&pool, cues, ITEM_BUDGET),
            tfidf_rank(&pool, cues, ITEM_BUDGET),
            "B1 must be deterministic for {cues:?}"
        );
        assert_eq!(
            b2_rank(&pool, cues),
            b2_rank(&pool, cues),
            "B2 must be deterministic for {cues:?}"
        );
    }

    // Budget: neither arm ever returns more than ITEM_BUDGET items.
    for case in cases["cases"].as_array().expect("cases array") {
        let cues = case["cues"].as_str().expect("cues");
        assert!(
            tfidf_rank(&pool, cues, ITEM_BUDGET).len() <= ITEM_BUDGET,
            "B1 respects the item budget"
        );
        assert!(
            b2_rank(&pool, cues).len() <= ITEM_BUDGET,
            "B2 respects the item budget"
        );
    }

    // Honest abstention: the negative cues share no lexical signal with
    // the pool (the fixture guarantees it), so a lexical vector arm must
    // score them exactly zero and return nothing — not a near miss.
    for negative in [
        "pochaed",
        "crimson boulder",
        "around the 23rd",
        "zebra giraffe",
    ] {
        assert!(
            tfidf_rank(&pool, negative, ITEM_BUDGET).is_empty(),
            "B1 must abstain on the signal-free cue {negative:?}"
        );
    }

    // Reported, not gated: per-arm quality over the same pool.
    let b1 = run_arm("B1-tfidf", &cases, |cues| {
        tfidf_rank(&pool, cues, ITEM_BUDGET)
    });
    let b2 = run_arm("B2-lexical", &cases, |cues| b2_rank(&pool, cues));

    // Sanity on the REPORT itself: the fixture has 8 recall + 4 abstain
    // cases; a report that silently skipped cases would be a harness bug.
    assert_eq!(b1.recall_cases, 8, "all recall cases exercised by B1");
    assert_eq!(b2.recall_cases, 8, "all recall cases exercised by B2");
    assert_eq!(b1.abstains_correct, 4, "B1 abstains on all four negatives");
    assert_eq!(
        b2.abstains_correct, 4,
        "B2 abstains on all four negatives (shipped behaviour)"
    );
}
