//! LK-022 — worker-level wrong-owner vs unknown-source isolation proof.
//!
//! The deploy smoke and the representation-seam test
//! (`lantern-mcp-core/tests/hosted_domain_refusal.rs`) pin the wire shapes:
//! a wrong-owner id (B: exists, owned in another scope) and a never-seen
//! id (C: does not exist) both render as one byte-identical
//! `CoreError::NotFound` → HTTP 200 + `isError` typed `not_found` result.
//! This file pins the seam *under* that decision with fictional data: the
//! statement the worker actually executes on the tools/call read path
//! (`store::source_bytes` through `d1_rows`) returns exactly the same row
//! set — none — for both misses, so the worker cannot tell B from C any
//! earlier than the rendering branch, and no content crosses the scope
//! boundary on the way. Run against real SQLite (the engine D1 exposes)
//! with the full hosted schema applied, mirroring production migrations
//! 0001–0003.

use lighting_store_d1::{
    REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL, SCHEMA_SQL, SqlStatement, SqlValue, source_bytes,
};
use rusqlite::{Connection, Result as SqlResult};

/// Fictional scopes; no real project or principal is named here.
const SCOPE_ALPHA: &str = "fictional-scope-alpha-hash-0202";
const SCOPE_BETA: &str = "fictional-scope-beta-hash-0202";

/// Id that DOES exist — but only in BETA (a wrong-owner target for ALPHA).
const SRC_BETA_OWNED: &str = "fictional-src-beta-owned-0001";
/// Id that exists in no scope at all.
const SRC_NEVER_SEEN: &str = "fictional-src-never-seen-0001";
/// Unique content markers proving no BETA bytes ever reach an ALPHA read.
const ALPHA_MARK: &str = "fictional-alpha-secret-content-2026";
const BETA_MARK: &str = "fictional-beta-secret-content-2026";

fn open_schema() -> SqlResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_ATTR_SCHEMA_SQL)?;
    Ok(conn)
}

/// One fictional source plus its scoped link row (the memory_item join is
/// what confines exact-byte reads to the owning scope — `source` itself
/// carries no scope column).
fn insert_owned_source(
    conn: &Connection,
    source_id: &str,
    scope: &str,
    marker: &str,
) -> SqlResult<()> {
    let stamp = "2026-12-02T00:00:00.000000000Z";
    conn.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?1, 'markdown', ?2, ?3, ?4, ?5)",
        rusqlite::params![source_id, format!("fictional title {source_id}"), format!("{marker}\n"), format!("fp-{source_id}"), stamp],
    )?;
    conn.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?1, ?2, ?3, 'note', 0.0, 0, ?3, ?4, ?5, 'fictional-test')",
        rusqlite::params![format!("note-{source_id}"), scope, format!("note about {marker}"), stamp, source_id],
    )?;
    Ok(())
}

fn run(conn: &Connection, statement: &SqlStatement) -> Vec<Vec<rusqlite::types::Value>> {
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
        let mut cells = Vec::new();
        for index in 0..row.as_ref().column_count() {
            cells.push(row.get::<_, rusqlite::types::Value>(index).expect("cell"));
        }
        out.push(cells);
    }
    out
}

/// Positive controls first, so the isolation assertions below can never be
/// vacuous: both fictional sources exist, and each resolves in full in its
/// own scope through the very join the worker uses.
#[test]
fn owned_sources_resolve_in_their_own_scopes() {
    let conn = open_schema().expect("schema");
    insert_owned_source(
        &conn,
        "fictional-src-alpha-owned-0001",
        SCOPE_ALPHA,
        ALPHA_MARK,
    )
    .expect("seed alpha");
    insert_owned_source(&conn, SRC_BETA_OWNED, SCOPE_BETA, BETA_MARK).expect("seed beta");

    let alpha_read = run(
        &conn,
        &source_bytes("fictional-src-alpha-owned-0001", SCOPE_ALPHA),
    );
    assert_eq!(alpha_read.len(), 1, "owning scope resolves its source");
    let content = match &alpha_read[0][1] {
        rusqlite::types::Value::Text(text) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    assert!(content.contains(ALPHA_MARK));

    let beta_read = run(&conn, &source_bytes(SRC_BETA_OWNED, SCOPE_BETA));
    assert_eq!(beta_read.len(), 1, "beta source resolves under beta");
}

/// B ≡ C at the store seam: for the entitled ALPHA scope, a wrong-owner id
/// that demonstrably exists in BETA and a never-seen id execute the *same*
/// SQL text, differ only in the one bound id parameter, and return exactly
/// the same row set — none. The worker's `rows.first().cloned().
/// ok_or(CoreError::NotFound)` therefore renders both through the one
/// byte-identical wire shape pinned in
/// `lantern-mcp-core/tests/hosted_domain_refusal.rs`; no oracle exists at
/// any layer between the request and that single rendering branch.
#[test]
fn wrong_owner_and_unknown_source_are_indistinguishable_at_the_store_seam() {
    let conn = open_schema().expect("schema");
    insert_owned_source(&conn, SRC_BETA_OWNED, SCOPE_BETA, BETA_MARK).expect("seed beta");

    let wrong_owner = source_bytes(SRC_BETA_OWNED, SCOPE_ALPHA);
    let never_seen = source_bytes(SRC_NEVER_SEEN, SCOPE_ALPHA);

    // Identical question, only the requested id differs — and even that is
    // a bound parameter, never interpolated.
    assert_eq!(wrong_owner.sql, never_seen.sql);
    assert_eq!(wrong_owner.params.len(), never_seen.params.len());
    assert!(
        never_seen
            .params
            .iter()
            .any(|p| matches!(p, SqlValue::Text(t) if t == SRC_NEVER_SEEN)),
        "the unknown id is a bound parameter"
    );
    assert!(
        !wrong_owner.sql.contains(SRC_BETA_OWNED),
        "the existing id is never interpolated into SQL"
    );

    // Both execute to the exact same empty row set.
    let wrong_owner_rows = run(&conn, &wrong_owner);
    let never_seen_rows = run(&conn, &never_seen);
    assert_eq!(wrong_owner_rows, never_seen_rows);
    assert!(
        wrong_owner_rows.is_empty(),
        "a source owned by BETA must be a miss for ALPHA"
    );
    assert!(never_seen_rows.is_empty());

    // No BETA content byte reaches an ALPHA read on any path through the
    // join: neither result can contain the BETA marker.
    for row in wrong_owner_rows.iter().chain(never_seen_rows.iter()) {
        for cell in row {
            if let rusqlite::types::Value::Text(text) = cell {
                assert!(!text.contains(BETA_MARK), "BETA bytes leaked: {text}");
            }
        }
    }
}

/// The join is the entire confinement: a `source` row with no scoped
/// `memory_item` link (the only shape an unlinked import or a
/// partially-written batch could leave) is unreachable by the exact-bytes
/// read, even though the id exists in the `source` table. Existence alone
/// is not readability.
#[test]
fn an_unlinked_source_row_is_also_a_plain_miss() {
    let conn = open_schema().expect("schema");
    conn.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?1, 'markdown', ?2, ?3, ?4, ?5)",
        rusqlite::params![SRC_NEVER_SEEN, "unlinked fiction", "unlinked-fictional-content-2026", "fp-unlinked", "2026-12-02T00:00:00.000000000Z"],
    )
    .expect("seed unlinked source");

    for scope in [SCOPE_ALPHA, SCOPE_BETA] {
        let rows = run(&conn, &source_bytes(SRC_NEVER_SEEN, scope));
        assert!(
            rows.is_empty(),
            "an existing-but-unlinked id must miss in every scope"
        );
    }
}
