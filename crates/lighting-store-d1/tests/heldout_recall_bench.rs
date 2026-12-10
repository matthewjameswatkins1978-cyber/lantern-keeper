//! LK-12B held-out fetch+rank benchmark (measure first, no new machinery).
//!
//! The existing `deep_recall_bench` measures the selection layer over an
//! already-fetched pool. This bench measures the whole hosted path a
//! caller actually gets: worker-style LIKE pattern construction
//! (`context_tokens` → escaped `%token%`, max 8) → bounded scoped fetch
//! (`search_memory_notes`, cap 128) → `rank_recall`/`assemble_context`.
//! Corpus filler is generated from a fixed-seed LCG over a small word
//! list held apart from the held-out query vocabularies, so cases are
//! not tuned to the implementation.
//!
//! Expectations below are pinned to MEASURED behaviour at the introducing
//! revision. Cases labelled `identified-miss` are known gaps recorded
//! precisely (fetch-cap exclusion, paraphrase with no shared token,
//! cross-language with no shared token) so that future machinery must
//! flip them visibly rather than silently. Nothing here asserts
//! aspirational recall the current paths do not have.
//!
//! Run: `cargo test -p lighting-store-d1 --test heldout_recall_bench -- --nocapture`

use lantern_mcp_core::{RecallCandidate, assemble_context, escape_like, rank_recall};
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

/// Mirror of the worker's `query_patterns`: shared canonical tokeniser,
/// at most eight bound LIKE patterns, stopwords never widen the fetch.
fn query_patterns(query: &str) -> Vec<String> {
    lighting_core::lexical::context_tokens(query)
        .into_iter()
        .take(8)
        .map(|token| format!("%{}%", escape_like(&token)))
        .collect()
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
    /// Gold is fetched and ranks first.
    RecallAt1,
    /// Nothing ranks (honest abstention), whether or not gold exists.
    Abstain,
    /// Gold exists but the bounded fetch cap excludes it before ranking:
    /// the fetch-cap miss class, recorded, not solved here.
    IdentifiedFetchCapMiss,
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
            expect: Expect::IdentifiedFetchCapMiss,
        },
        Case {
            id: "hb-03",
            class: "paraphrase",
            query: "ship captain checked anchor lines sunrise",
            gold: Some("target-paraphrase"),
            expect: Expect::Abstain,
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
            expect: Expect::Abstain,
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
        "{:<6} {:<22} {:>8} {:>10} {:>12} {:>8} {:>6}  top1",
        "id", "class", "fetched", "gold_fetch", "gold_rank", "fetch_ms", "tok"
    );
    let mut failures: Vec<String> = Vec::new();
    for case in &cases {
        let patterns = query_patterns(case.query);
        let fetch_started = Instant::now();
        let fetched = read(&db, search_memory_notes(SCOPE, &patterns, MAX_CANDIDATES));
        let fetch_ms = fetch_started.elapsed().as_millis();

        let ranked = rank_recall(fetched.clone(), case.query);
        let pack = assemble_context(fetched, case.query, 5, 4_000);
        let ranked_ids: Vec<&str> = ranked.iter().map(|r| r.candidate.id.as_str()).collect();
        let gold_fetch = case.gold.is_some_and(|gold| {
            ranked_ids.contains(&gold) || pack.items.iter().any(|r| r.candidate.id == gold)
        });
        let gold_rank = case
            .gold
            .and_then(|gold| ranked_ids.iter().position(|id| *id == gold));
        let top1 = ranked_ids.first().copied().unwrap_or("-");
        println!(
            "{:<6} {:<22} {:>8} {:>10} {:>12} {:>8} {:>6}  {}",
            case.id,
            case.class,
            ranked.len().max(pack.candidate_count),
            gold_fetch,
            gold_rank
                .map(|r| r.to_string())
                .unwrap_or_else(|| "-".into()),
            fetch_ms,
            pack.estimated_tokens,
            top1
        );

        // The wrong-scope twin must never appear in any fetched/ranked set.
        assert!(
            !ranked_ids.contains(&"outside-twin"),
            "{}: cross-scope leakage",
            case.id
        );

        let ok = match case.expect {
            Expect::RecallAt1 => {
                ranked_ids.first() == Some(&case.gold.expect("gold")) && gold_fetch
            }
            Expect::Abstain => ranked.is_empty() && pack.no_match(),
            Expect::IdentifiedFetchCapMiss => {
                !gold_fetch && fetched_len(&db, case) == MAX_CANDIDATES
            }
        };
        if !ok {
            failures.push(format!(
                "{} ({}): expected {:?}, ranked top5={:?} fetched={}",
                case.id,
                case.class,
                case.expect,
                &ranked_ids[..ranked_ids.len().min(5)],
                fetched_len(&db, case)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "held-out bench expectations (pinned to measured behaviour) failed:\n{}",
        failures.join("\n")
    );
}

/// Re-derive the fetched row count for one case (the bench prints ranked
/// counts; the fetch-cap assertion needs the raw fetch size).
fn fetched_len(db: &Connection, case: &Case) -> usize {
    read(
        db,
        search_memory_notes(SCOPE, &query_patterns(case.query), MAX_CANDIDATES),
    )
    .len()
}
