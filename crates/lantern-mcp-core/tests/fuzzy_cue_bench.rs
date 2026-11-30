//! EW4 measurement: bounded typo tolerance as a fallback, never as a default.
//!
//! Four questions, answered with numbers rather than adjectives:
//!   1. does the fallback recover cues the exact pass cannot (typos)?
//!   2. does it stay silent when the exact pass already answered?
//!   3. does it invent hits on negative cues?
//!   4. what does the wider prefix probe cost in candidate rows?
//!
//! Fixtures are the committed synthetic `bench/deep-recall` pack plus inline
//! typo cases. No private data, no production call.

use lantern_mcp_core::{
    RecallCandidate, assemble_context, assemble_context_fallback, context_score,
    fuzzy_probe_patterns, fuzzy_token_match, rank_recall, rank_recall_fuzzy,
};
use serde_json::Value;

const DOCS: &str = include_str!("../../../bench/deep-recall/docs.json");

const ITEM_BUDGET: usize = 5;
const TOKEN_BUDGET: usize = 4_000;

fn candidates() -> Vec<RecallCandidate> {
    let docs: Value = serde_json::from_str(DOCS).expect("docs json");
    docs["docs"]
        .as_array()
        .expect("docs")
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

struct Case {
    cues: &'static str,
    gold: &'static str,
    /// True when the exact pass is expected to answer on its own.
    exact_expected: bool,
}

const CASES: &[Case] = &[
    Case {
        cues: "copper heron shelf nine",
        gold: "doc-heron",
        exact_expected: true,
    },
    Case {
        cues: "chisels north drawer",
        gold: "doc-stonecutter",
        exact_expected: true,
    },
    // Typo in a long token: unreachable by exact matching, reachable by the
    // bounded pass.
    Case {
        cues: "coopper herrons",
        gold: "doc-heron",
        exact_expected: false,
    },
    // Extra letter on a long name: one edit, no exact or prefix overlap.
    Case {
        cues: "pochaede",
        gold: "doc-pochade",
        exact_expected: false,
    },
    // Negative: no document is within budget of these words.
    Case {
        cues: "crimson boulder",
        gold: "",
        exact_expected: false,
    },
    Case {
        cues: "zebra giraffe",
        gold: "",
        exact_expected: false,
    },
];

#[test]
fn fuzzy_fallback_measures_recovered_cues_cost_and_false_positives() {
    let pool = candidates();
    let mut recovered = 0usize;
    let mut silent_when_exact = 0usize;
    let mut false_positives = 0usize;
    let mut exact_rows = 0usize;
    let mut with_fallback_rows = 0usize;

    println!(
        "{:<26} {:<10} {:<16} {:<16} {:>8} {:>7}",
        "cues", "gold", "exact", "with fallback", "fallbackRows", "kind"
    );

    for case in CASES {
        let exact = assemble_context(pool.clone(), case.cues, ITEM_BUDGET, TOKEN_BUDGET);
        let exact_ids: Vec<&str> = exact
            .items
            .iter()
            .map(|scored| scored.candidate.id.as_str())
            .collect();
        let (with_fallback, fuzzy_used) =
            assemble_context_fallback(pool.clone(), case.cues, ITEM_BUDGET, TOKEN_BUDGET);
        let fallback_ids: Vec<&str> = with_fallback
            .items
            .iter()
            .map(|scored| scored.candidate.id.as_str())
            .collect();

        exact_rows += exact_ids.len();
        // Items returned by the with-fallback path, exact and fuzzy together.
        let probe_matches = with_fallback.items.len();
        with_fallback_rows += probe_matches;

        let gold_hit = |ids: &[&str]| !case.gold.is_empty() && ids.contains(&case.gold);
        if case.exact_expected {
            assert!(
                gold_hit(&exact_ids),
                "exact pass should answer {:?} without help",
                case.cues
            );
            // When the exact pass answers, the fallback must not even engage.
            assert!(
                !fuzzy_used,
                "fallback must stay silent when exact matching already answered: {:?}",
                case.cues
            );
            silent_when_exact += 1;
        } else if case.gold.is_empty() {
            assert!(
                fallback_ids.is_empty(),
                "negative cue {:?} must stay unanswered (got {fallback_ids:?})",
                case.cues
            );
        } else {
            assert!(
                !gold_hit(&exact_ids),
                "typo cue {:?} must not be answered by the exact pass",
                case.cues
            );
            assert!(
                gold_hit(&fallback_ids),
                "fallback should recover {:?} (gold {}), got {fallback_ids:?}",
                case.cues,
                case.gold
            );
            assert!(fuzzy_used, "recovery must be disclosed as a fallback");
            recovered += 1;
        }
        if !case.gold.is_empty() && fallback_ids.first().is_some_and(|id| *id != case.gold) {
            // Ranking another plausible note first is ambiguity, not a false
            // positive, but it is worth printing.
            println!("  note: {} ranked a different document first", case.cues);
        }
        if case.gold.is_empty() && !fallback_ids.is_empty() {
            false_positives += 1;
        }

        println!(
            "{:<26} {:<10} {:<16} {:<16} {:>8} {:>7}",
            case.cues,
            if case.gold.is_empty() { "-" } else { case.gold },
            format!("{exact_ids:?}"),
            format!("{fallback_ids:?}"),
            probe_matches,
            match (fuzzy_used, fallback_ids.is_empty()) {
                (false, _) => "exact",
                (true, true) => "fuzzy-attempt",
                (true, false) => "fuzzy",
            }
        );
    }

    println!(
        "\nsummary: cases={} recovered={recovered} silent_when_exact={silent_when_exact} \
         false_positives={false_positives} exact_rows={exact_rows} with_fallback_rows={with_fallback_rows}",
        CASES.len()
    );
    assert_eq!(false_positives, 0, "the fallback must not invent hits");
    assert!(
        recovered >= 2,
        "the fixture must actually exercise recovery"
    );
}

#[test]
fn fuzzy_rules_are_conservative_by_construction() {
    // Long tokens tolerate one edit; adjacent transposition counts as one.
    assert!(fuzzy_token_match("cooper", "copper"));
    assert!(fuzzy_token_match("herno", "heron"));
    // Short tokens never enter the fuzzy pass.
    assert!(!fuzzy_token_match("her", "heron"));
    assert!(!fuzzy_token_match("cat", "cats"));
    // Two edits are only allowed on long tokens.
    assert!(fuzzy_token_match("migratons", "migrations"));
    // A two-edit budget needs BOTH sides long: the shorter side alone decides.
    assert!(!fuzzy_token_match("migrat", "migrations"));
    assert!(!fuzzy_token_match("heron", "stonecutter"));
    // Prefix probe is bounded and only for long tokens.
    let probe = fuzzy_probe_patterns("cooper heron shelf nine");
    assert!(probe.len() <= 4);
    assert!(probe.iter().all(|pattern| pattern.starts_with('%')));
    assert!(fuzzy_probe_patterns("a b c").is_empty());

    // An exact hit always outranks a fuzzy one: the fallback cannot displace it.
    let pool = candidates();
    let ranked = rank_recall(pool.clone(), "copper heron");
    assert!(ranked.iter().all(|scored| !scored.fuzzy));
    let fuzzy = rank_recall_fuzzy(pool, "cooper heron");
    assert!(fuzzy.iter().any(|scored| scored.fuzzy));
    assert!(context_score("copper heron shelf", "copper heron") > 0);
}
