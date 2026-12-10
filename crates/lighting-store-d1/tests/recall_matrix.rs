//! Measured baseline-vs-candidate recall matrix (LK-IMPORT-RECALL-001).
//!
//! Baseline = the shipped hosted behaviour: a context read over the belief
//! lane only. Candidate = the same read plus the ordinary-note lane.
//!
//! Everything here is synthetic: fixtures are authored for the test, no
//! production note text, ids or scope values are used. The SQL is the real
//! scoped read path and the ranking/budget functions are the exact ones the
//! hosted worker calls.
//!
//! Run with `cargo test -p lighting-store-d1 --test recall_matrix -- --nocapture`
//! to print the measurement table.

use lantern_mcp_core::{RecallCandidate, RecallKind, assemble_context, recall_preview};
use lighting_store_d1::{
    REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL, SCHEMA_SQL, SqlStatement, SqlValue,
    search_beliefs, search_memory_notes,
};
use rusqlite::{Connection, Result as SqlResult};

const SCOPE_A: &str = "scope-a-hash";
const SCOPE_B: &str = "scope-b-hash";
const ITEM_BUDGET: usize = 32;
const TOKEN_BUDGET: usize = 8_000;

/// One synthetic fixture document. `archived` and `stale` let one fixture set
/// prove current-vs-stale selection instead of only the happy path.
struct Fixture {
    id: &'static str,
    content: &'static str,
    created_at: &'static str,
}

const NOTES_SCOPE_A: &[Fixture] = &[
    Fixture {
        id: "note-heron",
        content: "The copper heron is on shelf nine.",
        created_at: "2026-11-27T11:04:19.969000000Z",
    },
    Fixture {
        id: "note-stonecutter",
        content: "# Workshop ledger\n\nThe stonecutter keeps its chisels in the north drawer.\n",
        created_at: "2026-11-26T08:00:00.000000000Z",
    },
    Fixture {
        id: "note-distractor",
        content: "The brass heron weathervane was repainted last spring.",
        created_at: "2026-11-25T08:00:00.000000000Z",
    },
    Fixture {
        id: "note-plural-herons",
        content: "Two herons were counted at the reed bed.",
        created_at: "2026-11-24T08:00:00.000000000Z",
    },
    Fixture {
        id: "note-dated",
        content: "Recorded on 2026-11-23 for the audit trail.",
        created_at: "2026-11-23T08:00:00.000000000Z",
    },
    Fixture {
        id: "note-archived-heron",
        content: "The copper heron was temporarily on shelf nine.",
        created_at: "2026-11-28T08:00:00.000000000Z",
    },
    Fixture {
        id: "note-scope-b-heron",
        content: "The copper heron is on shelf nine.",
        created_at: "2026-11-29T08:00:00.000000000Z",
    },
];

fn open_schema() -> SqlResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_ATTR_SCHEMA_SQL)?;
    Ok(conn)
}

fn insert_note(
    conn: &Connection,
    id: &str,
    scope: &str,
    content: &str,
    created_at: &str,
    archived: bool,
) -> SqlResult<()> {
    let source_id = format!("src-{id}");
    conn.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?1, 'note', ?2, ?3, ?4, ?5)",
        rusqlite::params![source_id, id, content, format!("fp-{id}"), created_at],
    )?;
    conn.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?1, ?2, ?3, 'note', 0.0, ?4, ?3, ?5, ?6, 'import:test')",
        rusqlite::params![id, scope, content, i64::from(archived), created_at, source_id],
    )?;
    Ok(())
}

fn insert_belief(conn: &Connection, id: &str, scope: &str, stale: bool) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO belief (id, scope_hash, scope, holder_key, subject_key, predicate_key, current_value, state, stale, updated_at, payload) VALUES (?1, ?2, ?3, 'matthew', 'matthew', 'heron_preference', 'copper', 'active', ?4, ?5, ?6)",
        rusqlite::params![
            id,
            scope,
            format!("{{\"project\":\"{scope}\"}}"),
            i64::from(stale),
            "2026-11-27T10:00:00.000000000Z",
            format!("{id}: matthew.heron_preference = copper")
        ],
    )?;
    Ok(())
}

fn seed(conn: &Connection) {
    for fixture in NOTES_SCOPE_A {
        let scope = if fixture.id == "note-scope-b-heron" {
            SCOPE_B
        } else {
            SCOPE_A
        };
        let archived = fixture.id == "note-archived-heron";
        insert_note(
            conn,
            fixture.id,
            scope,
            fixture.content,
            fixture.created_at,
            archived,
        )
        .expect("insert note");
    }
    insert_belief(conn, "belief-heron", SCOPE_A, false).expect("current belief");
    insert_belief(conn, "belief-stale-heron", SCOPE_A, true).expect("stale belief");
    insert_belief(conn, "belief-scope-b", SCOPE_B, false).expect("scope-b belief");
}

fn sql_params(statement: &SqlStatement) -> Vec<rusqlite::types::Value> {
    statement
        .params
        .iter()
        .map(|param| match param {
            SqlValue::Text(text) => rusqlite::types::Value::Text(text.clone()),
            SqlValue::Integer(int) => rusqlite::types::Value::Integer(*int),
            SqlValue::Real(real) => rusqlite::types::Value::Real(*real),
            SqlValue::Null => rusqlite::types::Value::Null,
        })
        .collect()
}

fn pattern(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .map(|token| format!("%{token}%"))
        .collect()
}

/// The shipped baseline: belief lane only.
fn baseline_ids(conn: &Connection, scope: &str, query: &str) -> Vec<String> {
    let statement = search_beliefs(scope, &pattern(query), 128);
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let mut rows = prepared
        .query(rusqlite::params_from_iter(sql_params(&statement)))
        .expect("query");
    let mut candidates = Vec::new();
    while let Some(row) = rows.next().expect("row") {
        candidates.push(RecallCandidate::belief(
            row.get::<_, String>(0).expect("id"),
            row.get::<_, String>(1).expect("payload"),
            row.get::<_, String>(2).expect("updated_at"),
        ));
    }
    assemble_context(candidates, query, ITEM_BUDGET, TOKEN_BUDGET)
        .items
        .iter()
        .map(|scored| scored.candidate.id.clone())
        .collect()
}

/// The candidate: both typed lanes, same scope, same bounds.
fn candidate_items(
    conn: &Connection,
    scope: &str,
    query: &str,
) -> (Vec<(String, RecallKind)>, bool, usize) {
    let patterns = pattern(query);
    let mut candidates = Vec::new();
    let belief_statement = search_beliefs(scope, &patterns, 128);
    let mut prepared = conn.prepare(&belief_statement.sql).expect("prepare");
    let mut rows = prepared
        .query(rusqlite::params_from_iter(sql_params(&belief_statement)))
        .expect("query");
    while let Some(row) = rows.next().expect("row") {
        candidates.push(RecallCandidate::belief(
            row.get::<_, String>(0).expect("id"),
            row.get::<_, String>(1).expect("payload"),
            row.get::<_, String>(2).expect("updated_at"),
        ));
    }
    let note_statement = search_memory_notes(scope, &patterns, 128);
    let mut prepared = conn.prepare(&note_statement.sql).expect("prepare");
    let mut rows = prepared
        .query(rusqlite::params_from_iter(sql_params(&note_statement)))
        .expect("query");
    while let Some(row) = rows.next().expect("row") {
        candidates.push(RecallCandidate::note(
            row.get::<_, String>(0).expect("id"),
            row.get::<_, String>(1).expect("content"),
            row.get::<_, String>(2).expect("created_at"),
            row.get::<_, String>(3).expect("source_id"),
        ));
    }
    let pack = assemble_context(candidates, query, ITEM_BUDGET, TOKEN_BUDGET);
    (
        pack.items
            .iter()
            .map(|scored| (scored.candidate.id.clone(), scored.candidate.kind))
            .collect(),
        pack.truncated,
        pack.candidate_count,
    )
}

fn report(case: &str, query: &str, baseline: &[String], candidate: &[(String, RecallKind)]) {
    println!("case={case} query={query:?}");
    println!("  baseline(belief-only)={baseline:?}");
    println!(
        "  candidate(belief+note)={:?}",
        candidate
            .iter()
            .map(|(id, kind)| format!("{id}:{}", kind.as_str()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn recall_matrix_baseline_vs_candidate() {
    let conn = open_schema().expect("schema");
    seed(&conn);

    // 1. Exact cue: the imported-note case that motivated the fix.
    let query = "copper heron shelf";
    let baseline = baseline_ids(&conn, SCOPE_A, query);
    let (candidate, truncated, candidates) = candidate_items(&conn, SCOPE_A, query);
    report("exact-cue", query, &baseline, &candidate);
    assert!(
        !baseline.iter().any(|id| id == "note-heron"),
        "baseline cannot recall an ordinary note"
    );
    assert_eq!(
        candidate.first().map(|(id, kind)| (id.as_str(), *kind)),
        Some(("note-heron", RecallKind::Note)),
        "candidate recalls the note first and types it as a note"
    );
    assert!(!truncated);
    assert!(candidates >= 2, "distractor overlaps on one token");

    // 2. Partial multi-cue: wording never appears in the note's title.
    let query = "chisels north drawer";
    let baseline = baseline_ids(&conn, SCOPE_A, query);
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report("partial-multi-cue", query, &baseline, &candidate);
    assert!(baseline.is_empty(), "baseline has no belief for this cue");
    assert_eq!(
        candidate,
        vec![("note-stonecutter".to_owned(), RecallKind::Note)],
        "candidate reaches the note by content words"
    );

    // 3. Current-vs-stale: archived note and superseded belief stay out.
    let query = "copper heron";
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report(
        "current-vs-stale",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    let ids: Vec<&str> = candidate.iter().map(|(id, _)| id.as_str()).collect();
    assert!(!ids.contains(&"note-archived-heron"));
    assert!(!ids.contains(&"belief-stale-heron"));
    assert!(ids.contains(&"belief-heron"));

    // 4. Wrong-scope deny: the identically worded scope-B note never leaks.
    assert!(
        !ids.contains(&"note-scope-b-heron") && !ids.contains(&"belief-scope-b"),
        "exact scope is the partition, not a post-filter"
    );

    // 5. Misspelt cue: one surviving token still reaches the note, and the
    //    shared "heron" distractor is ranked behind it by recency.
    let query = "coper heron";
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report(
        "misspelt-cue",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    assert_eq!(
        candidate.first().map(|(id, _)| id.as_str()),
        Some("note-heron"),
        "one intact token is enough to recall, ranked first"
    );

    // 5b. Inflected cue: the baseline substring scorer matched "otters" for
    //     "otter"; exact whole-token equality would have been a recall
    //     regression, so the shared prefix rule must keep reaching the note.
    let query = "heron";
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report(
        "inflected-cue",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    assert!(
        candidate.iter().any(|(id, _)| id == "note-plural-herons"),
        "an inflected form still recalls the note"
    );

    // 6. No-answer cases stay honest: no false confidence, and stopwords
    //    cannot manufacture a match.
    for query in ["where is the metal bird kept", "zebra giraffe"] {
        let baseline = baseline_ids(&conn, SCOPE_A, query);
        let (candidate, truncated, candidates) = candidate_items(&conn, SCOPE_A, query);
        report("no-answer", query, &baseline, &candidate);
        assert!(
            candidate.is_empty(),
            "lexical lane must abstain rather than guess: {query}"
        );
        assert!(!truncated);
        assert_eq!(candidates, 0, "no-match is not truncation");
    }

    // 6b. Fetch-gate limit: patterns are LIKE %token%, so a longer query form
    //     never reaches scoring against a note that only holds the shorter
    //     form. Exact baseline parity (the old scorer had the same gate), but
    //     recorded rather than claimed as recall.
    let query = "herons";
    let (candidate, truncated, candidates) = candidate_items(&conn, SCOPE_A, query);
    report(
        "fetch-gate-limit",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    assert!(
        candidate.iter().any(|(id, _)| id == "note-plural-herons"),
        "the longer form recalls the longer-form note"
    );
    assert!(
        !candidate.iter().any(|(id, _)| id == "note-heron"),
        "the shorter-form note is behind the fetch gate, not mis-scored"
    );
    assert!(!truncated);
    assert_eq!(candidates, 1);

    // 7. Budget: a hard item cap is reported, not hidden.
    let query = "copper heron shelf";
    let statement = search_memory_notes(SCOPE_A, &pattern(query), 128);
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let mut rows = prepared
        .query(rusqlite::params_from_iter(sql_params(&statement)))
        .expect("query");
    let mut candidates = Vec::new();
    while let Some(row) = rows.next().expect("row") {
        candidates.push(RecallCandidate::note(
            row.get::<_, String>(0).expect("id"),
            row.get::<_, String>(1).expect("content"),
            row.get::<_, String>(2).expect("created_at"),
            row.get::<_, String>(3).expect("source_id"),
        ));
    }
    let pack = assemble_context(candidates, query, 1, TOKEN_BUDGET);
    assert_eq!(pack.items.len(), 1);
    assert!(pack.truncated);
    assert!(!pack.no_match());
}

/// EW2 proof (LK-1.1-EASY-WINS): compact previews plus the honest date-cue
/// boundary. Discovery must not ship a whole long note, and date language that
/// only a human understands must abstain rather than pretend.
#[test]
fn easy_win_previews_bound_context_bytes_and_date_cues_abstain() {
    let conn = open_schema().expect("schema");
    seed(&conn);

    // 1. An exact date string in the body is lexical, so it is recallable.
    let query = "2026-11-23";
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report(
        "exact-date-cue",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    assert_eq!(
        candidate,
        vec![("note-dated".to_owned(), RecallKind::Note)],
        "an exact date in the body is a lexical match"
    );

    // 2. Approximate date language is NOT lexical: abstain, do not guess.
    for query in ["around the 23rd", "a few days ago"] {
        let (candidate, truncated, candidates) = candidate_items(&conn, SCOPE_A, query);
        report(
            "approximate-date-cue",
            query,
            &baseline_ids(&conn, SCOPE_A, query),
            &candidate,
        );
        assert!(
            candidate.is_empty(),
            "approximate date language is not semantic recall: {query}"
        );
        assert!(!truncated);
        assert_eq!(candidates, 0);
    }

    // 2b. Measured noise, not a capability: "last Tuesday" is never resolved
    //     to a date, it merely shares the common word "last" with an unrelated
    //     note. Recorded so this cannot be mistaken for temporal recall, and
    //     so a future temporal lane has a red-to-green target.
    let query = "last Tuesday";
    let (candidate, _, _) = candidate_items(&conn, SCOPE_A, query);
    report(
        "temporal-word-noise",
        query,
        &baseline_ids(&conn, SCOPE_A, query),
        &candidate,
    );
    assert_eq!(
        candidate,
        vec![("note-distractor".to_owned(), RecallKind::Note)],
        "the match is the word 'last', not the date"
    );

    // 3. Preview bounding: a long imported note must not ship whole in a
    //    discovery result, and must keep its exact-evidence handle.
    let long_body = format!(
        "# Long ledger\n\n{}copper heron shelf\n",
        "line of workshop notes\n".repeat(120)
    );
    let long_note = RecallCandidate::note(
        "note-long-ledger".to_owned(),
        long_body.clone(),
        "2026-11-22T08:00:00.000000000Z".to_owned(),
        "src-note-long-ledger".to_owned(),
    );
    let pack = assemble_context(
        vec![long_note.clone()],
        "copper heron shelf",
        32,
        TOKEN_BUDGET,
    );
    assert_eq!(pack.items.len(), 1);
    let preview = recall_preview(&long_body);
    assert!(preview.truncated, "the body exceeds the discovery bound");
    assert_eq!(preview.total_chars, long_body.chars().count());
    assert!(
        preview.text.len() < long_body.len(),
        "the preview must be smaller than the stored body"
    );
    assert_eq!(
        long_note.source_id.as_deref(),
        Some("src-note-long-ledger"),
        "the hydration handle survives the preview"
    );
    println!(
        "preview-bytes case: full={} preview={} saved={}",
        long_body.len(),
        preview.text.len(),
        long_body.len() - preview.text.len()
    );
}
