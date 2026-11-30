//! EW5 recorded-time window proofs: the window narrows a scoped, bounded read
//! and can never resurrect current-vs-stale material.
//!
//! All fixtures are synthetic. The window filters by the timestamp a row
//! *records* (`created_at` for a note, `updated_at` for a belief) — the hosted
//! schema has no validity columns, so "what was true then" is deliberately not
//! tested here; that would be a false claim dressed as a test.

use lighting_store_d1::{
    MAX_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL, RecordedWindow, SCHEMA_SQL,
    SqlStatement, SqlValue, memory_note_list_between, search_beliefs_between,
    search_memory_notes_between,
};
use rusqlite::{Connection, Result as SqlResult};

const SCOPE_A: &str = "scope-a-hash";
const SCOPE_B: &str = "scope-b-hash";

fn open_schema() -> SqlResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_ATTR_SCHEMA_SQL)?;
    Ok(conn)
}

fn at(day: u32) -> String {
    format!("2026-11-{day:02}T00:00:00.000000000Z")
}

fn insert_note(
    conn: &Connection,
    id: &str,
    scope: &str,
    day: u32,
    archived: bool,
) -> SqlResult<()> {
    let created_at = at(day);
    let source_id = format!("src-{id}");
    conn.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?1, 'note', ?2, ?3, ?4, ?5)",
        rusqlite::params![source_id, id, format!("note {id}"), format!("fp-{id}"), created_at],
    )?;
    conn.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?1, ?2, ?3, 'note', 0.0, ?4, ?3, ?5, ?6, 'import:test')",
        rusqlite::params![id, scope, format!("note {id}"), i64::from(archived), created_at, source_id],
    )?;
    Ok(())
}

fn insert_belief(conn: &Connection, id: &str, scope: &str, day: u32, stale: bool) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO belief (id, scope_hash, scope, holder_key, subject_key, predicate_key, current_value, state, stale, updated_at, payload) VALUES (?1, ?2, ?3, 'matthew', 'matthew', 'heron_preference', 'copper', 'active', ?4, ?5, ?6)",
        rusqlite::params![
            id,
            scope,
            format!("{{\"project\":\"{scope}\"}}"),
            i64::from(stale),
            at(day),
            format!("{id}: matthew.heron_preference = copper")
        ],
    )?;
    Ok(())
}

fn seed(conn: &Connection) {
    for day in [20u32, 22, 24, 26] {
        insert_note(conn, &format!("note-{day}"), SCOPE_A, day, false).expect("note");
    }
    // Archived note inside the window: must stay invisible.
    insert_note(conn, "note-archived-23", SCOPE_A, 23, true).expect("archived note");
    // Same words in another scope: must stay out even when in-window.
    insert_note(conn, "note-scope-b-22", SCOPE_B, 22, false).expect("scope-b note");
    // Beliefs: current and superseded, both inside the window.
    insert_belief(conn, "belief-current-22", SCOPE_A, 22, false).expect("current belief");
    insert_belief(conn, "belief-stale-22", SCOPE_A, 22, true).expect("stale belief");
}

fn rows(conn: &Connection, statement: &SqlStatement) -> Vec<String> {
    let params: Vec<rusqlite::types::Value> = statement
        .params
        .iter()
        .map(|param| match param {
            SqlValue::Text(text) => rusqlite::types::Value::Text(text.clone()),
            SqlValue::Integer(int) => rusqlite::types::Value::Integer(*int),
            SqlValue::Real(real) => rusqlite::types::Value::Real(*real),
            SqlValue::Null => rusqlite::types::Value::Null,
        })
        .collect();
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let mut query = prepared
        .query(rusqlite::params_from_iter(params))
        .expect("query");
    let mut out = Vec::new();
    while let Some(row) = query.next().expect("row") {
        out.push(row.get::<_, String>(0).expect("id"));
    }
    out
}

#[test]
fn window_is_half_open_and_excludes_its_upper_bound() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let window = RecordedWindow {
        after: Some(at(22)),
        before: Some(at(24)),
    };
    let listed = rows(
        &conn,
        &memory_note_list_between(SCOPE_A, MAX_CANDIDATES, Some(&window)),
    );
    // 22 inclusive, 24 exclusive, and the archived note on 23 stays invisible.
    assert_eq!(listed, vec!["note-22".to_owned()]);
}

#[test]
fn window_without_bounds_behaves_exactly_as_before() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let empty = RecordedWindow {
        after: None,
        before: None,
    };
    assert!(empty.is_empty());
    let unwindowed = rows(
        &conn,
        &memory_note_list_between(SCOPE_A, MAX_CANDIDATES, None),
    );
    let empty_windowed = rows(
        &conn,
        &memory_note_list_between(SCOPE_A, MAX_CANDIDATES, Some(&empty)),
    );
    assert_eq!(
        unwindowed, empty_windowed,
        "an empty window must not narrow the read"
    );
    assert_eq!(unwindowed.len(), 4, "scope A has four live notes");
}

#[test]
fn window_never_reaches_another_scope_or_a_superseded_belief() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let window = RecordedWindow {
        after: Some(at(20)),
        before: Some(at(28)),
    };
    let listed = rows(
        &conn,
        &memory_note_list_between(SCOPE_A, MAX_CANDIDATES, Some(&window)),
    );
    assert!(
        !listed.iter().any(|id| id == "note-scope-b-22"),
        "the window must not widen scope"
    );
    let beliefs = rows(
        &conn,
        &search_beliefs_between(
            SCOPE_A,
            &["%heron%".to_owned()],
            MAX_CANDIDATES,
            Some(&window),
        ),
    );
    assert_eq!(
        beliefs,
        vec!["belief-current-22".to_owned()],
        "a window cannot make a superseded belief visible"
    );
}

#[test]
fn windowed_search_keeps_the_content_filter_and_stays_parameterised() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let window = RecordedWindow {
        after: Some(at(20)),
        before: Some(at(28)),
    };
    let statement = search_memory_notes_between(
        SCOPE_A,
        &["%note%".to_owned()],
        MAX_CANDIDATES,
        Some(&window),
    );
    assert!(
        !statement.sql.contains("2026-11"),
        "bounds stay bound parameters"
    );
    assert!(statement.sql.contains("created_at >= ?"));
    assert!(statement.sql.contains("created_at < ?"));
    let hits = rows(&conn, &statement);
    assert_eq!(hits.len(), 4, "all four live scope-A notes match %note%");
}

#[test]
fn out_of_range_window_returns_nothing_rather_than_everything() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let window = RecordedWindow {
        after: Some(at(27)),
        before: Some(at(28)),
    };
    let listed = rows(
        &conn,
        &memory_note_list_between(SCOPE_A, MAX_CANDIDATES, Some(&window)),
    );
    assert!(
        listed.is_empty(),
        "a window with no rows must return none, never fall back to unfiltered"
    );
}
