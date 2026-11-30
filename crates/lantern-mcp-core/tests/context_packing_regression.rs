//! LK-DOGFOOD-020-A regression: hosted ranking and context packing.
//!
//! Reproduces the production Chat observation with sanitised synthetic data:
//! a one-sentence source, a long report written ABOUT that source, a relevant
//! longer note, and an unrelated negative. Limits match the observed call
//! (item_budget 1 with token_budget 512, then 8/4000).
//!
//! Two defects are pinned here:
//!   1. packing stopped at the first over-budget candidate, so an oversized top
//!      hit starved every smaller hit behind it — a 1-item/512-token context
//!      returned ZERO items while `truncated` claimed a budget cut;
//!   2. ranking could not tell the note that IS the cue from a long document
//!      that mentions its words, because equal token overlap fell through to
//!      "newest first" and the report was newer.
//!
//! Scope and archived filtering are upstream (store `scope_hash` + `archived`)
//! and are not exercised here; this file must not be read as covering them.

use lantern_mcp_core::{
    RecallCandidate, assemble_context, assemble_context_fallback, context_score, rank_recall,
};

const ORIGINAL: &str = "The amber otter is on shelf seven.";

/// Same one-sentence source, quoted verbatim inside a long document. This is the
/// "references crowding the budget" case: the report contains the phrase, so
/// token overlap cannot separate them — only the fact that the source IS the
/// sentence and the report is commentary.
fn report_quoting_verbatim() -> String {
    let body = "Incident review: the retrieval lane returned a long document ahead of \
                the original note, and the original note read \"The amber otter is on \
                shelf seven.\" exactly. ";
    let mut report = String::new();
    while report.len() < 5_600 {
        report.push_str(body);
    }
    report
}

/// A long document that mentions the cue words separately but never as a phrase.
fn report_mentioning_words_only() -> String {
    let body = "Weekly ledger: amber pigment stock, otter habitat survey, shelf \
                inventory rotation and seven unrelated workshop notes. ";
    let mut report = String::new();
    while report.len() < 5_600 {
        report.push_str(body);
    }
    report
}

fn note(id: &str, content: String, created_at: &str) -> RecallCandidate {
    RecallCandidate::note(
        id.to_owned(),
        content,
        created_at.to_owned(),
        format!("src-{id}"),
    )
}

fn corpus() -> Vec<RecallCandidate> {
    vec![
        // The source, oldest: newest-first tie-breaking used to bury it.
        note("note-original", ORIGINAL.to_owned(), "2026-11-01T09:00:00Z"),
        note(
            "note-report-verbatim",
            report_quoting_verbatim(),
            "2026-11-29T10:00:00Z",
        ),
        note(
            "note-report-words",
            report_mentioning_words_only(),
            "2026-11-28T10:00:00Z",
        ),
        note(
            "note-longer-relevant",
            format!("{ORIGINAL} {ORIGINAL} Related: shelf seven inventory is checked weekly."),
            "2026-11-20T10:00:00Z",
        ),
        note(
            "note-negative",
            "The zebra giraffe ignores all ledgers.".to_owned(),
            "2026-11-30T10:00:00Z",
        ),
    ]
}

fn ids(items: &[lantern_mcp_core::ScoredRecall]) -> Vec<String> {
    items
        .iter()
        .map(|scored| scored.candidate.id.clone())
        .collect()
}

#[test]
fn small_budget_returns_the_short_source_instead_of_nothing() {
    let pack = assemble_context(corpus(), "amber otter", 1, 512);
    println!(
        "1/512 → items={:?} estimated_tokens={} truncated={} no_match={}",
        ids(&pack.items),
        pack.estimated_tokens,
        pack.truncated,
        pack.no_match()
    );
    assert!(
        !pack.no_match(),
        "candidates exist, so this is never a no-match"
    );
    assert_eq!(
        pack.items.len(),
        1,
        "a 1-item budget that returns zero items is the defect being fixed"
    );
    assert_eq!(
        pack.items[0].candidate.id, "note-original",
        "the oversized report must be skipped, not allowed to starve the source"
    );
    assert!(pack.estimated_tokens <= 512);
    assert!(
        pack.truncated,
        "skipping an over-budget candidate is a cut, and must be disclosed"
    );
}

#[test]
fn eight_item_budget_includes_the_source_and_stays_within_budget() {
    let pack = assemble_context(corpus(), "amber otter", 8, 4_000);
    let got = ids(&pack.items);
    println!(
        "8/4000 → items={got:?} estimated_tokens={} truncated={}",
        pack.estimated_tokens, pack.truncated
    );
    assert!(
        got.contains(&"note-original".to_owned()),
        "the source must survive a budget that fits it, got {got:?}"
    );
    assert!(pack.items.len() <= 8);
    assert!(pack.estimated_tokens <= 4_000);
}

#[test]
fn a_quoted_sentence_ranks_its_source_first() {
    let ranked = rank_recall(corpus(), ORIGINAL);
    let got = ids(&ranked);
    println!("quoted sentence → {got:?}");
    assert_eq!(
        got.first().map(String::as_str),
        Some("note-original"),
        "a quoted sentence must return the document that states it, not a report about it"
    );
}

#[test]
fn a_distinctive_cue_prefers_the_statement_over_commentary() {
    let ranked = rank_recall(corpus(), "amber otter");
    let got = ids(&ranked);
    println!("distinctive cue → {got:?}");
    assert_eq!(
        got.first().map(String::as_str),
        Some("note-original"),
        "both long reports match the words; the source states the cue and the \
         reports are commentary, so the source comes first"
    );
}

#[test]
fn negatives_abstain_rather_than_filling_the_budget() {
    let pack = assemble_context(corpus(), "xqvzzk9174nmb", 8, 4_000);
    println!(
        "negative → items={:?} no_match={} truncated={}",
        ids(&pack.items),
        pack.no_match(),
        pack.truncated
    );
    assert!(pack.items.is_empty());
    assert!(pack.no_match(), "no candidate matched: that is a no-match");
    assert!(
        !pack.truncated,
        "an empty result must not claim a budget cut"
    );
}

#[test]
fn ranking_is_deterministic_and_ties_resolve_by_declared_keys() {
    let first = ids(&rank_recall(corpus(), "amber otter"));
    let second = ids(&rank_recall(corpus(), "amber otter"));
    assert_eq!(first, second, "repeated calls must not reorder");

    // Two candidates with identical content and revision: id is the final key.
    let twin_a = note(
        "note-aaa",
        "amber otter shelf".to_owned(),
        "2026-11-02T00:00:00Z",
    );
    let twin_b = note(
        "note-bbb",
        "amber otter shelf".to_owned(),
        "2026-11-02T00:00:00Z",
    );
    let ranked = rank_recall(vec![twin_b, twin_a], "amber otter");
    assert_eq!(
        ids(&ranked),
        vec!["note-aaa".to_owned(), "note-bbb".to_owned()]
    );

    // Newest wins only when phrase presence, score and length all tie.
    let older = note(
        "note-old",
        "amber otter shelf".to_owned(),
        "2026-11-01T00:00:00Z",
    );
    let newer = note(
        "note-new",
        "amber otter shelf".to_owned(),
        "2026-11-05T00:00:00Z",
    );
    assert_eq!(
        ids(&rank_recall(vec![older, newer], "amber otter"))[0],
        "note-new"
    );
}

#[test]
fn budgets_are_hard_in_every_direction() {
    for (items, tokens) in [(1usize, 128usize), (2, 256), (8, 4_000), (32, 8_000)] {
        let pack = assemble_context(corpus(), "amber otter", items, tokens);
        assert!(
            pack.items.len() <= items,
            "item budget {items} exceeded: {} items",
            pack.items.len()
        );
        assert!(
            pack.estimated_tokens <= tokens,
            "token budget {tokens} exceeded: {}",
            pack.estimated_tokens
        );
        // Every selected item is individually accounted for.
        let summed: usize = pack
            .items
            .iter()
            .map(|scored| scored.candidate.content.len() / 4 + 24)
            .sum();
        assert_eq!(pack.estimated_tokens, summed);
    }
}

/// The observed production case: a typo activated the bounded fallback, and the
/// returned items were labelled `match_kind: exact`.
///
/// Investigated, not assumed, and the finding is more interesting than the
/// report: the shared lexical authority matches inflections and truncations by
/// PREFIX rule inside the *exact* pass, so `otterr` is an exact-pass hit for
/// `otter` and never triggers the fallback at all. A transposition like `ottar`
/// is what the exact pass cannot reach, and only then does the fallback answer —
/// and that item is labelled `fuzzy: true`.
///
/// So the metadata is not lying: `match_kind` means *match rule*, while
/// `fuzzy_fallback` means *which pass answered*. A client reading only
/// `match_kind` can still mistake a prefix hit for a literal one, so both halves
/// are pinned here and the doc states the reading. Adding a third `match_kind`
/// value would be a client-visible widening, and belongs in its own ticket with
/// agreement rather than in a dogfood repair.
#[test]
fn fallback_disclosure_separates_which_pass_answered_from_how_an_item_matched() {
    let candidates = vec![note(
        "note-original",
        ORIGINAL.to_owned(),
        "2026-11-01T09:00:00Z",
    )];

    // Prefix rule lives in the EXACT pass, so a truncation never falls back.
    let prefix = assemble_context(candidates.clone(), "otterr", 8, 4_000);
    assert_eq!(
        prefix.items.len(),
        1,
        "the shared prefix rule is an exact-pass match, not a fuzzy one"
    );
    assert!(!prefix.items[0].fuzzy);

    // A transposition is the case the exact pass cannot reach.
    let exact = assemble_context(candidates.clone(), "ottar", 8, 4_000);
    assert!(
        exact.items.is_empty(),
        "the exact pass must find nothing for a transposition, otherwise this proves nothing"
    );

    let (pack, used) = assemble_context_fallback(candidates, "ottar", 8, 4_000);
    assert!(used, "the fallback must disclose that it answered");
    assert_eq!(
        pack.items.len(),
        1,
        "the typo must still retrieve the source"
    );
    assert!(
        pack.items[0].fuzzy,
        "an edit-distance hit is the one case that is genuinely fuzzy"
    );
    println!(
        "typo → fuzzy_fallback={used} items={:?} item_fuzzy={}",
        ids(&pack.items),
        pack.items[0].fuzzy
    );
}

#[test]
fn score_semantics_are_unchanged() {
    // The public scoring contract must not move under this fix: distinct query
    // tokens matched, nothing more.
    assert_eq!(context_score(ORIGINAL, "amber otter"), 2);
    assert_eq!(context_score(ORIGINAL, "xqvzzk9174nmb"), 0);
    assert_eq!(
        context_score(report_mentioning_words_only().as_str(), "amber otter"),
        2
    );
}

// ---------------------------------------------------------------------------
// Comparator corrections from independent review (30 November 2026)
//
// The first version put "contains the query as a substring" ahead of overlap
// score. Review disproved that with `red otter`: "A bored otter." contains the
// literal substring across a word boundary and scores 1, while "The otter is
// red." scores 2 without any phrase. Score is now the unconditional primary
// key, and phrase matching requires token boundaries on both edges.
// ---------------------------------------------------------------------------

fn scored_pairs(candidates: Vec<RecallCandidate>, query: &str) -> Vec<(String, u32)> {
    rank_recall(candidates, query)
        .into_iter()
        .map(|scored| (scored.candidate.id, scored.score))
        .collect()
}

#[test]
fn review_oracle_score_beats_a_straddling_substring() {
    let candidates = vec![
        note(
            "note-bored",
            "A bored otter.".to_owned(),
            "2026-11-29T00:00:00Z",
        ),
        note(
            "note-red",
            "The otter is red.".to_owned(),
            "2026-11-20T00:00:00Z",
        ),
    ];
    let order = scored_pairs(candidates, "red otter");
    println!("oracle → {order:?}");
    assert_eq!(
        order.first().map(|(id, _)| id.as_str()),
        Some("note-red"),
        "higher overlap must win even though the other candidate contains the \
         queried characters across a word boundary"
    );
    assert_eq!(
        order,
        vec![("note-red".to_owned(), 2), ("note-bored".to_owned(), 1)]
    );
}

#[test]
fn phrase_matches_require_token_boundaries_on_both_edges() {
    // Right edge: "otter" inside "otters" is not the phrase "amber otter".
    let suffix = vec![
        note(
            "note-plural",
            "amber otters".to_owned(),
            "2026-11-29T00:00:00Z",
        ),
        note(
            "note-plain",
            "the amber otter".to_owned(),
            "2026-11-01T00:00:00Z",
        ),
    ];
    // Equal scores, so the phrase/boundary rule decides; the plain candidate
    // states the cue and the plural one only contains its characters.
    assert_eq!(
        scored_pairs(suffix, "amber otter")
            .first()
            .map(|(id, _)| id.as_str()),
        Some("note-plain")
    );

    // Left edge: "red" inside "bored" is not the phrase "red otter".
    let prefix = vec![
        note(
            "note-bored",
            "A bored otter.".to_owned(),
            "2026-11-29T00:00:00Z",
        ),
        note(
            "note-words",
            "red otter notes".to_owned(),
            "2026-11-01T00:00:00Z",
        ),
    ];
    assert_eq!(
        scored_pairs(prefix, "red otter")
            .first()
            .map(|(id, _)| id.as_str()),
        Some("note-words")
    );
}

#[test]
fn non_phrase_ties_fall_through_to_the_declared_tail() {
    let candidates = vec![
        note(
            "note-older",
            "otter and amber and shelf".to_owned(),
            "2026-11-01T00:00:00Z",
        ),
        note(
            "note-newer",
            "amber and otter and shelf".to_owned(),
            "2026-11-10T00:00:00Z",
        ),
    ];
    // Neither contains the phrase "amber otter"; equal scores; newest wins.
    assert_eq!(
        scored_pairs(candidates, "amber otter")
            .first()
            .map(|(id, _)| id.as_str()),
        Some("note-newer")
    );
}

#[test]
fn a_shared_phrase_tie_prefers_the_shorter_statement() {
    let candidates = vec![
        note(
            "note-short",
            "amber otter on shelf".to_owned(),
            "2026-11-01T00:00:00Z",
        ),
        note(
            "note-long",
            format!("amber otter on shelf {}", "ledger detail ".repeat(40)),
            "2026-11-29T00:00:00Z",
        ),
    ];
    assert_eq!(
        scored_pairs(candidates, "amber otter")
            .first()
            .map(|(id, _)| id.as_str()),
        Some("note-short"),
        "both state the cue, so the statement outranks the commentary"
    );
}

#[test]
fn fuzzy_path_also_orders_by_score_first() {
    let candidates = vec![
        note(
            "note-frag",
            "bored otter".to_owned(),
            "2026-11-29T00:00:00Z",
        ),
        note("note-full", "otter red".to_owned(), "2026-11-01T00:00:00Z"),
    ];
    let ranked = lantern_mcp_core::rank_recall_fuzzy(candidates, "red otter");
    let pairs: Vec<(String, u32)> = ranked
        .into_iter()
        .map(|scored| (scored.candidate.id, scored.score))
        .collect();
    println!("fuzzy → {pairs:?}");
    assert_eq!(
        pairs.first().map(|(id, _)| id.as_str()),
        Some("note-full"),
        "the typo lane must agree with the exact lane about what better means"
    );
}

#[test]
fn sorted_output_is_monotonic_and_phrase_key_never_outranks_score() {
    // An invariant over adversarial pairs, rather than another happy path:
    // whatever the fixture, returned scores never increase, and a candidate may
    // only be promoted on a phrase key while its score ties the one above it.
    let corpus = vec![
        note("c1", "A bored otter.".to_owned(), "2026-11-29T00:00:00Z"),
        note("c2", "The otter is red.".to_owned(), "2026-11-20T00:00:00Z"),
        note("c3", "red otter".to_owned(), "2026-11-05T00:00:00Z"),
        note(
            "c4",
            format!("red otter {}", "context ".repeat(60)),
            "2026-11-27T00:00:00Z",
        ),
        note("c5", "otters red".to_owned(), "2026-11-28T00:00:00Z"),
        note(
            "c6",
            "nothing to see here".to_owned(),
            "2026-11-30T00:00:00Z",
        ),
    ];
    for query in [
        "red otter",
        "amber otter",
        "otter",
        "red otters",
        "café crème",
        "red",
    ] {
        let ranked = rank_recall(corpus.clone(), query);
        let scores: Vec<u32> = ranked.iter().map(|scored| scored.score).collect();
        println!("{query:?} → {scores:?}");
        assert!(
            scores.windows(2).all(|pair| pair[0] >= pair[1]),
            "scores must never increase after sorting for {query:?}: {scores:?}"
        );
    }
}

#[test]
fn non_ascii_queries_are_measured_without_panicking() {
    let candidates = vec![
        note(
            "note-cafe",
            "Le café crème est prêt.".to_owned(),
            "2026-11-01T00:00:00Z",
        ),
        note(
            "note-emoji",
            "🏮 lantern 🏮 on the shelf".to_owned(),
            "2026-11-02T00:00:00Z",
        ),
    ];
    let by_query = scored_pairs(candidates.clone(), "café crème");
    assert_eq!(
        by_query.first().map(|(id, _)| id.as_str()),
        Some("note-cafe")
    );

    let emoji = scored_pairs(candidates, "🏮 lantern");
    assert_eq!(emoji.first().map(|(id, _)| id.as_str()), Some("note-emoji"));
}
