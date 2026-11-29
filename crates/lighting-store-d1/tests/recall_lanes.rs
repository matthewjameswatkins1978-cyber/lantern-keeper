//! Recall-lane read proofs (LK-IMPORT-RECALL-001): the two lanes a hosted
//! context/search call now reads must each stay inside the exact scope, keep
//! current material only, and stay bounded/parameterised.
//!
//! Imported Basic Memory notes are ordinary notes (`memory_item`), not claims
//! or beliefs. These are SQL-construction and real-SQLite execution proofs of
//! the two candidate reads; ranking and budgeting live in `lantern-mcp-core`.
//! All fixture text is synthetic.

use lighting_store_d1::{
    MAX_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL, SCHEMA_SQL, SqlStatement,
    SqlValue, search_beliefs, search_memory_notes,
};
use rusqlite::{Connection, Result as SqlResult};

const SCOPE_A: &str = "scope-a-hash";
const SCOPE_B: &str = "scope-b-hash";
const NOTE_SENTENCE: &str = "The copper heron is on shelf nine.";

fn open_schema() -> SqlResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_ATTR_SCHEMA_SQL)?;
    Ok(conn)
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

fn insert_note(
    conn: &Connection,
    id: &str,
    scope: &str,
    archived: bool,
    created_at: &str,
) -> SqlResult<()> {
    let source_id = format!("src-{id}");
    conn.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?1, 'note', ?2, ?3, ?4, ?5)",
        rusqlite::params![source_id, id, NOTE_SENTENCE, format!("fp-{id}"), created_at],
    )?;
    conn.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?1, ?2, ?3, 'note', 0.0, ?4, ?3, ?5, ?6, 'import:test')",
        rusqlite::params![id, scope, NOTE_SENTENCE, i64::from(archived), created_at, source_id],
    )?;
    Ok(())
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

/// (id, content, created_at, source_id) per row of a note read.
fn note_rows(conn: &Connection, statement: &SqlStatement) -> Vec<(String, String, String, String)> {
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let mut query = prepared
        .query(rusqlite::params_from_iter(sql_params(statement)))
        .expect("query");
    let mut out = Vec::new();
    while let Some(row) = query.next().expect("row") {
        out.push((
            row.get::<_, String>(0).expect("id"),
            row.get::<_, String>(1).expect("content"),
            row.get::<_, String>(2).expect("created_at"),
            row.get::<_, String>(3).expect("source_id"),
        ));
    }
    out
}

fn belief_ids(conn: &Connection, statement: &SqlStatement) -> Vec<String> {
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let mut query = prepared
        .query(rusqlite::params_from_iter(sql_params(statement)))
        .expect("query");
    let mut out = Vec::new();
    while let Some(row) = query.next().expect("row") {
        out.push(row.get::<_, String>(0).expect("id"));
    }
    out
}

fn seed(conn: &Connection) {
    // Scope A: current belief, superseded belief, current note, archived note.
    insert_belief(conn, "belief-active", SCOPE_A, false).expect("active belief");
    insert_belief(conn, "belief-stale", SCOPE_A, true).expect("stale belief");
    insert_note(
        conn,
        "note-live",
        SCOPE_A,
        false,
        "2026-11-27T11:04:19.969000000Z",
    )
    .expect("live note");
    insert_note(
        conn,
        "note-archived",
        SCOPE_A,
        true,
        "2026-11-28T11:04:19.969000000Z",
    )
    .expect("archived note");
    // Scope B: same words, different authorised scope.
    insert_belief(conn, "belief-b", SCOPE_B, false).expect("scope-b belief");
    insert_note(
        conn,
        "note-b",
        SCOPE_B,
        false,
        "2026-11-29T11:04:19.969000000Z",
    )
    .expect("scope-b note");
}

#[test]
fn belief_lane_is_scope_confined_and_suppresses_superseded_rows() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let ids = belief_ids(
        &conn,
        &search_beliefs(SCOPE_A, &["%heron%".to_owned()], MAX_CANDIDATES),
    );
    assert_eq!(
        ids,
        vec!["belief-active".to_owned()],
        "only the current in-scope belief may be recalled"
    );
}

#[test]
fn note_lane_is_scope_confined_and_suppresses_archived_rows() {
    let conn = open_schema().expect("schema");
    seed(&conn);
    let rows = note_rows(
        &conn,
        &search_memory_notes(SCOPE_A, &["%heron%".to_owned()], MAX_CANDIDATES),
    );
    assert_eq!(rows.len(), 1, "only the live in-scope note may be recalled");
    let (id, content, created_at, source_id) = &rows[0];
    assert_eq!(id, "note-live");
    assert_eq!(content, NOTE_SENTENCE);
    assert_eq!(created_at, "2026-11-27T11:04:19.969000000Z");
    assert_eq!(
        source_id, "src-note-live",
        "the note must carry its exact-evidence handle"
    );
}

#[test]
fn both_lanes_refuse_an_unscoped_scan() {
    let empty_notes = search_memory_notes(SCOPE_A, &[], MAX_CANDIDATES);
    let empty_beliefs = search_beliefs(SCOPE_A, &[], MAX_CANDIDATES);
    assert!(empty_notes.sql.contains("WHERE 0"));
    assert!(empty_beliefs.sql.contains("WHERE 0"));
    assert!(empty_notes.sql.starts_with("SELECT "));
    assert!(empty_beliefs.sql.starts_with("SELECT "));
}

#[test]
fn both_lanes_bind_scope_patterns_and_limit_as_parameters() {
    let notes = search_memory_notes(SCOPE_A, &["%heron%".to_owned()], 9_999);
    let beliefs = search_beliefs(SCOPE_A, &["%heron%".to_owned()], 9_999);
    for statement in [&notes, &beliefs] {
        assert!(
            !statement.sql.contains("heron"),
            "the query pattern must never be interpolated"
        );
        assert!(statement.sql.ends_with("LIMIT ?"));
        let texts: Vec<&str> = statement
            .params
            .iter()
            .filter_map(|param| match param {
                SqlValue::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec![SCOPE_A, "%heron%"]);
        let limit = statement
            .params
            .iter()
            .find_map(|param| match param {
                SqlValue::Integer(value) => Some(*value),
                _ => None,
            })
            .expect("limit param");
        assert_eq!(limit, MAX_CANDIDATES as i64, "limits clamp at the bound");
    }
}
