//! Production-shaped synthetic fixtures: exact older title, many newer mentions.
use lantern_mcp_core::{
    NamedRecallMatch, RecallCandidate, assemble_context_with_named, rank_recall_with_named,
};
use lighting_store_d1::{
    MAX_CANDIDATES, MAX_TITLE_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL,
    RecordedWindow, SCHEMA_SQL, SqlStatement, SqlValue, note_by_source_id, search_memory_notes,
    search_note_titles,
};
use rusqlite::{Connection, params, params_from_iter, types::Value};

const SCOPE: &str = "workshop";
const TITLE: &str = "Copper Heron";
const OLD: &str = "2026-10-01T00:00:00.000000000Z";
const NEW: &str = "2026-11-01T00:00:00.000000000Z";
const AFTER: &str = "2026-10-31T00:00:00.000000000Z";

fn open() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    for schema in [SCHEMA_SQL, REMEMBER_SCHEMA_SQL, REMEMBER_ATTR_SCHEMA_SQL] {
        db.execute_batch(schema).unwrap();
    }
    db
}

fn note(
    db: &Connection,
    id: &str,
    scope: &str,
    title: &str,
    content: &str,
    timestamp: &str,
    archived: bool,
) {
    let source = format!("source-{id}");
    db.execute(
        "INSERT INTO source (id, kind, title, content, fingerprint, created_at)
         VALUES (?1, 'markdown', ?2, ?3, ?4, ?5)",
        params![source, title, content, format!("fp-{id}"), timestamp],
    )
    .unwrap();
    db.execute(
        "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor)
         VALUES (?1, ?2, ?3, 'note', 0, ?4, ?3, ?5, ?6, 'synthetic')",
        params![id, scope, content, archived, timestamp, source],
    ).unwrap();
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

#[test]
fn older_named_note_survives_broad_cap_and_fits_a_small_context() {
    let db = open();
    let canonical = format!(
        "# Copper Heron — Workshop Guide\n\n{}",
        "The original guide. ".repeat(1600)
    );
    note(
        &db,
        "guide",
        SCOPE,
        "Copper Heron — Workshop Guide",
        &canonical,
        OLD,
        false,
    );
    for i in 0..MAX_CANDIDATES + 12 {
        note(
            &db,
            &format!("mention-{i:03}"),
            SCOPE,
            "Meeting notes",
            "A short Copper Heron mention.",
            NEW,
            false,
        );
    }
    let body = read(
        &db,
        search_memory_notes(
            SCOPE,
            &["%copper%".into(), "%heron%".into()],
            MAX_CANDIDATES,
        ),
    );
    assert_eq!(body.len(), MAX_CANDIDATES);
    assert!(body.iter().all(|item| item.id != "guide"));
    let titles = read(&db, search_note_titles(SCOPE, "copper heron", None));
    assert_eq!(titles.len(), 1);
    assert_eq!(
        read(
            &db,
            search_note_titles(SCOPE, "Copper Heron: Workshop Guide", None)
        )[0]
        .id,
        "guide"
    );

    assert_eq!(titles[0].content, canonical);
    assert_eq!(titles[0].source_id.as_deref(), Some("source-guide"));
    let ranked =
        rank_recall_with_named(body.clone(), titles.clone(), NamedRecallMatch::Title, TITLE);
    assert_eq!(ranked[0].candidate.id, "guide");
    assert_eq!(ranked[0].named_match, Some(NamedRecallMatch::Title));
    assert_eq!(ranked.len(), MAX_CANDIDATES + 1);
    let pack = assemble_context_with_named(body, titles, NamedRecallMatch::Title, TITLE, 1, 256);
    assert_eq!(pack.items[0].candidate.id, "guide");
    assert!(pack.estimated_tokens <= 256 && pack.truncated);
}

#[test]
fn title_lane_preserves_scope_archive_date_and_literal_separators() {
    let db = open();
    for (id, scope, title, date, archived) in [
        ("old", SCOPE, TITLE, OLD, false),
        ("new", SCOPE, TITLE, NEW, false),
        ("subtitle", SCOPE, "Copper Heron: Supplement", NEW, false),
        ("prefix-only", SCOPE, "Copper Herons", NEW, false),
        ("other-project", "outside", TITLE, NEW, false),
        ("archive", SCOPE, TITLE, NEW, true),
        ("literal", SCOPE, "Copper % Heron", NEW, false),
    ] {
        note(
            &db,
            id,
            scope,
            title,
            "The body does not supply the title.",
            date,
            archived,
        );
    }
    let ids = |query, window| {
        read(&db, search_note_titles(SCOPE, query, window))
            .into_iter()
            .map(|x| x.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("cOpPeR HERON", None), ["new", "old", "subtitle"]);
    assert_eq!(ids("Copper % Heron", None), ["literal"]);
    assert!(ids("There is no such title", None).is_empty());
    let window = RecordedWindow {
        after: Some(AFTER.into()),
        before: None,
    };
    assert_eq!(ids(TITLE, Some(&window)), ["new", "subtitle"]);

    let titles = read(&db, search_note_titles(SCOPE, TITLE, None));
    let duplicate = titles[0].clone();
    let ranked = rank_recall_with_named([duplicate], titles, NamedRecallMatch::Title, TITLE);
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0].candidate.id, "new");
}

#[test]
fn title_lane_has_its_own_small_cap_and_no_topical_reordering_without_hits() {
    let db = open();
    for i in 0..MAX_TITLE_CANDIDATES + 3 {
        note(
            &db,
            &format!("v{i:02}"),
            SCOPE,
            TITLE,
            "Copper Heron guide.",
            NEW,
            false,
        );
    }
    assert_eq!(
        read(&db, search_note_titles(SCOPE, TITLE, None)).len(),
        MAX_TITLE_CANDIDATES
    );
    let body = read(
        &db,
        search_memory_notes(SCOPE, &["%heron%".into()], MAX_CANDIDATES),
    );
    let ranked = rank_recall_with_named(body.clone(), vec![], NamedRecallMatch::Title, "heron");
    assert_eq!(ranked, lantern_mcp_core::rank_recall(body, "heron"));
}

#[test]
fn exact_source_respects_scope_archive_and_window_without_body_overlap() {
    let db = open();
    note(
        &db,
        "guide",
        SCOPE,
        "Copper Heron",
        "Annual ledger entry.",
        OLD,
        false,
    );
    note(
        &db,
        "archive",
        SCOPE,
        "Archived",
        "No longer active.",
        NEW,
        true,
    );
    note(
        &db,
        "distractor",
        SCOPE,
        "An incidental mention",
        "source-guide",
        NEW,
        false,
    );
    let rows = |scope, id, window| read(&db, note_by_source_id(scope, id, window));
    assert!(rows("outside", "source-guide", None).is_empty());
    assert!(rows(SCOPE, "source-archive", None).is_empty());
    assert!(rows(SCOPE, "source-unknown", None).is_empty());
    let window = RecordedWindow {
        after: Some(AFTER.into()),
        before: None,
    };
    assert!(rows(SCOPE, "source-guide", Some(&window)).is_empty());
    let found = rows(SCOPE, "source-guide", None);
    let rank = rank_recall_with_named([], found, NamedRecallMatch::SourceId, "source-guide");
    assert_eq!(rank.len(), 1);
    assert_eq!(rank[0].candidate.id, "guide");
    assert_eq!(rank[0].named_match, Some(NamedRecallMatch::SourceId));
    assert_eq!(rank[0].score, 0);
}
