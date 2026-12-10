//! LK-12B held-out fetch+rank benchmark (measure first, no new machinery).
//!
//! The existing `deep_recall_bench` measures the selection layer over an
//! already-fetched pool. This bench measures ONE lane of the hosted
//! surface end-to-end: the ordinary-note lexical lane — shared LIKE
//! pattern construction (`recall_query_patterns`, the same helper the
//! worker uses) → bounded scoped fetch (`search_memory_notes`, cap 128)
//! → `rank_recall`/`assemble_context`. It is deliberately NOT the whole
//! hosted path: the named title lane (#37/#38), the explicit alias lane
//! (LK-12A #39) and the fuzzy fallback are absent here, and hb-02's gold
//! title would be rescued by the title lane in the full worker. Corpus
//! filler is generated from a fixed-seed LCG over a small word list held
//! apart from the held-out query vocabularies, so cases are not tuned
//! to the implementation.
//!
//! Gating discipline: genuine recalled cases and the no-gold abstention
//! control are REQUIRED. Known positive misses (`Expect::KnownMiss`:
//! hb-02 fetch-cap, hb-03 paraphrase, hb-05 cross-language) are
//! REPORTED, not required: they print their measured outcome and never
//! fail the test, so a future improvement flips them visibly in the
//! table instead of being blocked by a stale assertion.
//!
//! Fetch selection measured as PRODUCTION here is the single combined
//! bounded fetch — the worker's current ordinary-note selection, kept
//! as default under LK-12B-QUAL-002. The per-pattern quota method is
//! retained ONLY as an experimental comparison printed per case
//! (`quota-exp:` rows): it rescues the unique-token non-title case
//! (hb-07) at rank 1 with no hb-01/hb-04 regression, cannot rescue
//! hb-02 (distractors share every pattern), and costs up to 8 statements
//! plus overlap-duplicate rows. Adoption beyond this bench requires
//! that evidence to be judged sufficient — it is not production
//! selection today. Existing statements only — no new index, no
//! provider.
//!
//! Run: `cargo test -p lighting-store-d1 --test heldout_recall_bench -- --nocapture`

use lantern_mcp_core::{RecallCandidate, assemble_context, rank_recall, recall_query_patterns};
use lighting_store_d1::{
    MAX_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL, SCHEMA_SQL,
    SOURCE_ALIAS_SCHEMA_SQL, SqlStatement, SqlValue, search_memory_notes,
};
use rusqlite::{Connection, params, params_from_iter, types::Value};
use std::time::Instant;

const SCOPE: &str = "workshop";
const OLD: &str = "2026-09-01T00:00:00.000000000Z";
const MID: &str = "2026-10-01T00:00:00.000000000Z";
const NEW: &str = "2026-11-01T00:00:00.000000000Z";

fn open() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    for schema in [
        SCHEMA_SQL,
        REMEMBER_SCHEMA_SQL,
        REMEMBER_ATTR_SCHEMA_SQL,
        SOURCE_ALIAS_SCHEMA_SQL,
    ] {
        db.execute_batch(schema).unwrap();
    }
    db
}

fn note(db: &Connection, id: &str, scope: &str, title: &str, content: &str, timestamp: &str) {
    let source = format!("source-{id}");
    db.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at)
         VALUES (?1, 'markdown', ?2, ?3, ?4, ?5)",
        params![source, title, content, format!("fp-{id}"), timestamp],
    )
    .unwrap();
    db.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor)
         VALUES (?1, ?2, ?3, 'note', 0, 0, ?3, ?4, ?5, 'heldout-bench')",
        params![id, scope, content, timestamp, source],
    )
    .unwrap();
}

fn read(db: &Connection, query: SqlStatement) -> Vec<RecallCandidate> {
    let bindings = query.params.into_iter().map(|value| match value {
        SqlValue::Text(x) => Value::Text(x),
        SqlValue::Integer(x) => Value::Integer(x),
        SqlValue::Real(x) => Value::Real(x),
        SqlValue::Null => Value::Null,
    });
    let mut statement = db.prepare(&query.sql).unwrap();
    statement
        .query_map(params_from_iter(bindings), |row| {
            Ok(RecallCandidate::note(
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Experimental per-pattern quota share, BENCH-ONLY (LK-12B-QUAL-002):
/// production selection remains the single combined fetch. This helper
/// exists solely so the comparison below measures the quota variant
/// with the existing statements and no new index.
fn quota_share(pattern_count: usize, cap: usize) -> usize {
    cap.checked_div(pattern_count)
        .map(|share| share.max(1))
        .unwrap_or(0)
}

/// Deterministic filler: fixed-seed LCG over a word list deliberately
/// disjoint from every held-out query vocabulary below.
fn filler(seed: &mut u64) -> String {
    const WORDS: [&str; 24] = [
        "workshop", "log", "routine", "station", "ledger", "crate", "bench", "shelf", "market",
        "river", "stone", "timber", "winter", "summer", "paper", "ink", "shift", "morning",
        "notes", "entry", "oil", "lamp", "bundle", "tally",
    ];
    let mut next = move || {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        WORDS[((*seed >> 33) as usize) % WORDS.len()]
    };
    (0..28).map(|_| next()).collect::<Vec<_>>().join(" ")
}

struct Case {
    id: &'static str,
    class: &'static str,
    query: &'static str,
    gold: Option<&'static str>,
    expect: Expect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Expect {
    /// Gold is fetched and ranks first. REQUIRED.
    RecallAt1,
    /// No gold exists; nothing may rank. REQUIRED (genuine abstention).
    Abstain,
    /// A known positive miss, REPORTED not required: the row always
    /// prints its measured outcome and never fails the bench, so future
    /// machinery flips it visibly in the table.
    KnownMiss,
}

#[test]
fn heldout_fetch_rank_benchmark_measures_distractor_paraphrase_multilingual_abstention() {
    let db = open();
    let mut seed = 0x6c6b_3230_425f_5859u64; // fixed: "lk20B_XY"-ish constant

    // T1: older rich target; newer single-token distractors around it.
    let rich = "copper kettle harbour lantern ".repeat(40);
    note(
        &db,
        "target-copper",
        SCOPE,
        "Copper Kettle Harbour Lantern",
        &rich,
        OLD,
    );
    for i in 0..40 {
        let token = ["copper", "kettle", "harbour", "lantern"][i % 4];
        note(
            &db,
            &format!("distractor-{i:02}"),
            SCOPE,
            "Routine log",
            &format!("{token} mention in a routine log entry"),
            NEW,
        );
    }
    // Wrong-scope twin of the T1 target, newest of all: must never fetch.
    note(
        &db,
        "outside-twin",
        "outside",
        "Copper Kettle Harbour Lantern",
        &rich,
        NEW,
    );

    // T2: target behind the fetch cap — 140 newer notes carry its phrase.
    note(
        &db,
        "target-deep",
        SCOPE,
        "Brass Compass Meridian",
        "brass compass meridian calibration record",
        OLD,
    );
    for i in 0..140 {
        note(
            &db,
            &format!("deep-filler-{i:03}"),
            SCOPE,
            "Observation log",
            "brass compass meridian observation logged",
            MID,
        );
    }

    // T3: paraphrase target — query shares no substantive token with it.
    note(
        &db,
        "target-paraphrase",
        SCOPE,
        "Dawn mooring",
        "The vessel harbourmaster reviewed mooring ropes at dawn",
        NEW,
    );

    // T4: Welsh target, Welsh query (shared tokens, same language).
    note(
        &db,
        "target-welsh",
        SCOPE,
        "Cyngor draenog",
        "Mae'r cyngor draenog yn trafod deddfwriaeth newydd heddiw",
        NEW,
    );

    // T5: English windows doc; the Welsh query shares no token with it.
    note(
        &db,
        "target-windows",
        SCOPE,
        "Window maintenance",
        "window door wall maintenance schedule for the boathouse",
        NEW,
    );

    // T6: misleading distractor — a newer spam-like note repeating the
    // query tokens far more often than the genuine older holder.
    note(
        &db,
        "target-ribbon",
        SCOPE,
        "Bench organiser",
        "The walnut ribbon tapestry organiser keeps bench tools sorted",
        OLD,
    );
    note(
        &db,
        "spam-ribbon",
        SCOPE,
        "Walnut ribbon tapestry",
        &"walnut ribbon tapestry ".repeat(40),
        NEW,
    );

    // Generated filler corpus (the held-out bulk around the targets).
    for i in 0..120 {
        let body = filler(&mut seed);
        note(
            &db,
            &format!("filler-{i:03}"),
            SCOPE,
            "Workshop log",
            &body,
            NEW,
        );
    }

    let cases = [
        Case {
            id: "hb-01",
            class: "distractor-rank",
            query: "copper kettle harbour lantern",
            gold: Some("target-copper"),
            expect: Expect::RecallAt1,
        },
        Case {
            id: "hb-02",
            class: "distractor-fetch-cap",
            query: "brass compass meridian",
            gold: Some("target-deep"),
            expect: Expect::KnownMiss,
        },
        Case {
            id: "hb-03",
            class: "paraphrase",
            query: "ship captain checked anchor lines sunrise",
            gold: Some("target-paraphrase"),
            expect: Expect::KnownMiss,
        },
        Case {
            id: "hb-04",
            class: "multilingual-hit",
            query: "cyngor draenog deddfwriaeth",
            gold: Some("target-welsh"),
            expect: Expect::RecallAt1,
        },
        Case {
            id: "hb-05",
            class: "multilingual-miss",
            query: "ffenestr drws wal",
            gold: Some("target-windows"),
            expect: Expect::KnownMiss,
        },
        Case {
            // Non-title cue for the hb-02 gold: shuffled body words plus
            // its unique "calibration". The title lane cannot rescue this
            // shape (not the title, not a title prefix), so any rescue
            // must come from fetch selection itself.
            id: "hb-07",
            class: "distractor-fetch-cap-nontitle",
            query: "meridian calibration brass compass",
            gold: Some("target-deep"),
            // Measured: production combined fetch misses this non-title
            // cue; the bench-only quota comparison below rescues it at
            // rank 1 via its unique-token lane. REPORTED here (main
            // lane), rescued only in the experimental comparison.
            expect: Expect::KnownMiss,
        },
        Case {
            id: "hb-08",
            class: "misleading-distractor",
            query: "walnut ribbon tapestry",
            gold: Some("target-ribbon"),
            // Measured surprise: token-repetition spam does NOT outrank
            // the genuine holder under the current scorer. REQUIRED.
            expect: Expect::RecallAt1,
        },
        Case {
            id: "hb-06",
            class: "abstention",
            query: "quokka semaphore ultraviolet",
            gold: None,
            expect: Expect::Abstain,
        },
    ];

    println!(
        "{:<6} {:<22} {:>8} {:>10} {:>10} {:>6} {:>8}  top1",
        "id", "class", "fetched", "gold_fetch", "gold_rank", "tok", "fetch_ms"
    );
    let mut failures: Vec<String> = Vec::new();
    for case in &cases {
        let patterns = recall_query_patterns(case.query);
        // RAW fetch first, exactly as production fetches this lane: ONE
        // combined bounded statement (LK-12B-QUAL-002 keeps this as the
        // default selection). Ids/count are captured before ranking;
        // scope is asserted on these raw rows, not ranked survivors.
        let fetch_started = Instant::now();
        let raw = read(&db, search_memory_notes(SCOPE, &patterns, MAX_CANDIDATES));
        let fetch_ms = fetch_started.elapsed().as_millis();
        let raw_ids: Vec<String> = raw.iter().map(|c| c.id.clone()).collect();
        assert!(
            !raw_ids.iter().any(|id| id == "outside-twin"),
            "{}: cross-scope leakage in raw fetch",
            case.id
        );
        let gold_fetch = case
            .gold
            .is_some_and(|gold| raw_ids.iter().any(|id| id == gold));

        let ranked = rank_recall(raw.clone(), case.query);
        let pack = assemble_context(raw, case.query, 5, 4_000);
        let ranked_ids: Vec<&str> = ranked.iter().map(|r| r.candidate.id.as_str()).collect();
        // Displayed 1-based: rank 1 is the first result a caller sees.
        let gold_rank = case
            .gold
            .and_then(|gold| ranked_ids.iter().position(|id| *id == gold))
            .map(|position| position + 1);
        let top1 = ranked_ids.first().copied().unwrap_or("-");

        // EXPERIMENTAL quota comparison (bench-only, never gated): fetch
        // per pattern with an equal share of the same total budget,
        // union by id, then rank. Reports raw union rows, statement
        // count, overlap waste (per-pattern rows dropped as duplicates;
        // high overlap = common-token patterns), gold rescue, and top-1.
        let quota = quota_share(patterns.len(), MAX_CANDIDATES);
        let mut seen = std::collections::HashSet::new();
        let mut quota_rows: Vec<RecallCandidate> = Vec::new();
        let mut per_pattern_rows = 0usize;
        for pattern in &patterns {
            let rows = read(
                &db,
                search_memory_notes(SCOPE, std::slice::from_ref(pattern), quota),
            );
            per_pattern_rows += rows.len();
            for row in rows {
                if seen.insert(row.id.clone()) {
                    quota_rows.push(row);
                }
            }
        }
        let quota_gold_fetch = case
            .gold
            .is_some_and(|gold| quota_rows.iter().any(|r| r.id == gold));
        let quota_ranked = rank_recall(quota_rows.clone(), case.query);
        let quota_top1 = quota_ranked
            .first()
            .map(|r| r.candidate.id.as_str())
            .unwrap_or("-");
        let quota_gold_rank1 = case
            .gold
            .is_some_and(|gold| quota_ranked.first().is_some_and(|r| r.candidate.id == gold));
        println!(
            "  quota-exp: rows={} statements={} overlap_dropped={} gold_fetch={} gold_rank1={} top1={}",
            quota_rows.len(),
            patterns.len(),
            per_pattern_rows - quota_rows.len(),
            quota_gold_fetch,
            quota_gold_rank1,
            quota_top1
        );

        println!(
            "{:<6} {:<22} {:>8} {:>10} {:>10} {:>6} {:>8}  {}",
            case.id,
            case.class,
            raw_ids.len(),
            gold_fetch,
            gold_rank
                .map(|r| r.to_string())
                .unwrap_or_else(|| "-".into()),
            pack.estimated_tokens,
            fetch_ms,
            top1
        );

        let ok = match case.expect {
            Expect::RecallAt1 => {
                ranked_ids.first() == Some(&case.gold.expect("gold")) && gold_fetch
            }
            Expect::Abstain => ranked.is_empty() && pack.no_match(),
            // Known positive misses are reported above, never required:
            // a future improvement must show up in this table, and must
            // not be blocked by a stale expectation.
            Expect::KnownMiss => true,
        };
        if !ok {
            failures.push(format!(
                "{} ({}): expected {:?}, ranked top5={:?} raw_fetched={}",
                case.id,
                case.class,
                case.expect,
                &ranked_ids[..ranked_ids.len().min(5)],
                raw_ids.len()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "held-out bench expectations (pinned to measured behaviour) failed:\n{}",
        failures.join("\n")
    );
}
