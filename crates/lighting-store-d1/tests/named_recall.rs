//! Production-shaped synthetic fixtures: exact older title, many newer mentions.
use lantern_mcp_core::{
    NamedRecallMatch, RecallCandidate, assemble_context_with_named, rank_recall_with_named,
};
use lighting_store_d1::{
    MAX_CANDIDATES, MAX_TITLE_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL, REMEMBER_SCHEMA_SQL,
    RecordedWindow, SCHEMA_SQL, SOURCE_ALIAS_SCHEMA_SQL, SqlStatement, SqlValue, normalize_alias,
    note_by_source_id, register_source_alias, search_memory_notes, search_note_aliases,
    search_note_titles,
};
use rusqlite::{Connection, params, params_from_iter, types::Value};
use std::time::Instant;

const SCOPE: &str = "workshop";
const TITLE: &str = "Copper Heron";
const OLD: &str = "2026-10-01T00:00:00.000000000Z";
const NEW: &str = "2026-11-01T00:00:00.000000000Z";
const AFTER: &str = "2026-10-31T00:00:00.000000000Z";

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

fn run(db: &Connection, statement: SqlStatement) {
    let bindings = statement.params.into_iter().map(|value| match value {
        SqlValue::Text(x) => Value::Text(x),
        SqlValue::Integer(x) => Value::Integer(x),
        SqlValue::Real(x) => Value::Real(x),
        SqlValue::Null => Value::Null,
    });
    db.execute(&statement.sql, params_from_iter(bindings))
        .unwrap();
}

fn alias(db: &Connection, scope: &str, name: &str, source_id: &str) {
    run(db, register_source_alias(scope, name, source_id, NEW));
}

fn alias_ids(
    db: &Connection,
    scope: &str,
    name: &str,
    window: Option<&RecordedWindow>,
) -> Vec<String> {
    read(db, search_note_aliases(scope, name, window))
        .into_iter()
        .map(|x| x.id)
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

#[test]
fn title_and_id_keep_the_source_with_a_fitting_ascii_or_utf8_preview_at_128() {
    let db = open();
    for (id, title, content) in [
        ("ascii", "Copper Heron", "a".repeat(900)),
        ("utf8", "Letter Changes", "龍".repeat(900)),
    ] {
        note(&db, id, SCOPE, title, &content, OLD, false);
        let source = format!("source-{id}");
        let by_title = search_note_titles(SCOPE, title, None);
        let by_id = note_by_source_id(SCOPE, &source, None);
        for (statement, matched_by) in [
            (by_title, NamedRecallMatch::Title),
            (by_id, NamedRecallMatch::SourceId),
        ] {
            let pack = assemble_context_with_named(
                vec![],
                read(&db, statement),
                matched_by,
                title,
                1,
                128,
            );
            assert_eq!(pack.items.len(), 1);
            let item = &pack.items[0];
            assert_eq!(item.candidate.source_id.as_deref(), Some(source.as_str()));
            // The Worker serializes this same method, not a fresh default preview.
            let preview = item.preview();
            assert_eq!(preview.text.len(), if id == "ascii" { 416 } else { 414 });
            assert_eq!(preview.total_chars, 900);
            assert!(preview.truncated && content.starts_with(&preview.text));
            assert_eq!(pack.estimated_tokens, preview.text.len() / 4 + 24);
            assert!(pack.estimated_tokens <= 128);
        }
    }
}

#[test]
fn a_second_named_result_can_fit_as_handle_only_in_the_remaining_budget() {
    let db = open();
    note(&db, "first", SCOPE, TITLE, &"a".repeat(320), NEW, false);
    note(
        &db,
        "second",
        SCOPE,
        TITLE,
        "Another exact version.",
        OLD,
        false,
    );
    let titles = read(&db, search_note_titles(SCOPE, TITLE, None));
    let pack = assemble_context_with_named(vec![], titles, NamedRecallMatch::Title, TITLE, 2, 128);
    assert_eq!(pack.items.len(), 2);
    assert_eq!(pack.estimated_tokens, 128);
    assert_eq!(
        pack.items[1].candidate.source_id.as_deref(),
        Some("source-second")
    );
    let preview = pack.items[1].preview();
    assert!(preview.text.is_empty() && preview.truncated);
}

#[test]
fn imported_markdown_paths_match_basename_without_matching_directories() {
    let db = open();
    for (id, scope, title, date, archived) in [
        (
            "guide",
            SCOPE,
            "basic-memory/doctrine/Copper Heron — Workshop Guide.md",
            OLD,
            false,
        ),
        (
            "other",
            SCOPE,
            "basic-memory/doctrine/Copper Heron — Supplement.md",
            NEW,
            false,
        ),
        (
            "directory",
            SCOPE,
            "basic-memory/Copper Heron: Directory/Unrelated.md",
            NEW,
            false,
        ),
        (
            "outside",
            "outside",
            "basic-memory/Copper Heron — Workshop Guide.md",
            NEW,
            false,
        ),
        (
            "archived",
            SCOPE,
            "basic-memory/Copper Heron — Workshop Guide.md",
            NEW,
            true,
        ),
    ] {
        note(
            &db,
            id,
            scope,
            title,
            "Body unrelated to the title.",
            date,
            archived,
        );
    }
    let full = read(
        &db,
        search_note_titles(SCOPE, "Copper Heron: Workshop Guide", None),
    );
    assert_eq!(full.len(), 1);
    assert_eq!(full[0].id, "guide");
    assert_eq!(full[0].content, "Body unrelated to the title.");
    let short = read(&db, search_note_titles(SCOPE, "Copper Heron", None));
    assert_eq!(
        short.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        ["other", "guide"]
    );
    let window = RecordedWindow {
        after: Some(AFTER.into()),
        before: None,
    };
    assert!(
        read(
            &db,
            search_note_titles(SCOPE, "Copper Heron: Workshop Guide", Some(&window))
        )
        .is_empty()
    );
}

#[test]
fn explicit_alias_finds_older_canonical_behind_broad_cap_without_body_overlap() {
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
            "A short note that never carries either alias.",
            NEW,
            false,
        );
    }
    // Two explicit names for the same source: English and Welsh.
    alias(&db, SCOPE, "Copper Heron Doctrine", "source-guide");
    alias(&db, SCOPE, "Doctrinaeth yr Eryr Copr", "source-guide");
    alias(&db, SCOPE, "Copper Heron Doctrine", "source-guide"); // idempotent

    for cue in ["copper heron doctrine", "DOCTRINAETH  YR ERYR COPR"] {
        let found = read(&db, search_note_aliases(SCOPE, cue, None));
        assert_eq!(found.len(), 1, "cue {cue}");
        assert_eq!(found[0].id, "guide");
        assert_eq!(found[0].content, canonical);
        assert_eq!(found[0].source_id.as_deref(), Some("source-guide"));
        let ranked = rank_recall_with_named(vec![], found.clone(), NamedRecallMatch::Alias, cue);
        assert_eq!(ranked[0].named_match, Some(NamedRecallMatch::Alias));
        let pack = assemble_context_with_named(vec![], found, NamedRecallMatch::Alias, cue, 1, 128);
        assert_eq!(pack.items.len(), 1);
        // The pack itself is not cut (one named item fits whole); the
        // item's own preview is what the 128-token budget truncates.
        assert!(pack.estimated_tokens <= 128 && !pack.truncated);
        let preview = pack.items[0].preview();
        assert!(preview.truncated && canonical.starts_with(&preview.text));
        assert_eq!(
            pack.items[0].candidate.source_id.as_deref(),
            Some("source-guide")
        );
    }
    // A near-miss is a different key: aliases are exact, never fuzzy.
    assert!(alias_ids(&db, SCOPE, "Copper Heron Doctrin", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "Heron Copper Doctrine", None).is_empty());
}

#[test]
fn alias_collision_returns_every_in_scope_match_and_never_leaks_scope() {
    let db = open();
    for (id, scope, title, date, archived) in [
        ("old", SCOPE, "First Version", OLD, false),
        ("new", SCOPE, "Second Version", NEW, false),
        ("outside", "outside", "Outside Version", NEW, false),
        ("archived", SCOPE, "Archived Version", NEW, true),
    ] {
        note(
            &db,
            id,
            scope,
            title,
            "Body carries no alias text.",
            date,
            archived,
        );
    }
    alias(&db, SCOPE, "Workshop Doctrine", "source-old");
    alias(&db, SCOPE, "Workshop Doctrine", "source-new");
    alias(&db, SCOPE, "Workshop Doctrine", "source-archived");
    alias(&db, "outside", "Workshop Doctrine", "source-outside");

    // Collision: both live in-scope matches survive, tagged Alias. Newest
    // first is display order only; neither is dropped or crowned canonical.
    let found = read(&db, search_note_aliases(SCOPE, "workshop doctrine", None));
    assert_eq!(
        found.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        ["new", "old"]
    );
    let ranked =
        rank_recall_with_named(vec![], found, NamedRecallMatch::Alias, "workshop doctrine");
    assert_eq!(ranked.len(), 2);
    assert!(
        ranked
            .iter()
            .all(|r| r.named_match == Some(NamedRecallMatch::Alias))
    );

    // Scope confinement both ways, wrong-scope and archive controls.
    assert_eq!(
        alias_ids(&db, "outside", "Workshop Doctrine", None),
        ["outside"]
    );
    assert!(alias_ids(&db, "nowhere", "Workshop Doctrine", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "No Such Alias", None).is_empty());
    let window = RecordedWindow {
        after: Some(AFTER.into()),
        before: None,
    };
    assert_eq!(
        alias_ids(&db, SCOPE, "Workshop Doctrine", Some(&window)),
        ["new"]
    );
}

#[test]
fn alias_normalization_is_unicode_lowercase_and_whitespace_only() {
    assert_eq!(
        normalize_alias("  Deddf   Hawliau Ŵales "),
        "deddf hawliau ŵales"
    );
    assert_eq!(normalize_alias("COPPER\tHERON"), "copper heron");
    assert_eq!(normalize_alias("   "), "");

    let db = open();
    note(
        &db,
        "act",
        SCOPE,
        "Deddf Hawliau Ŵales",
        "The Act text.",
        OLD,
        false,
    );
    alias(&db, SCOPE, "Deddf Hawliau Ŵales", "source-act");
    assert_eq!(alias_ids(&db, SCOPE, "deddf  hawliau ŵales", None), ["act"]);
    assert_eq!(alias_ids(&db, SCOPE, "DEDDF HAWLIAU ŴALES", None), ["act"]);
    // Accents are identity, not decoration: dropping ŵ is a different key.
    assert!(alias_ids(&db, SCOPE, "deddf hawliau wales", None).is_empty());
    // Empty alias registers nothing and resolves nothing.
    alias(&db, SCOPE, "   ", "source-act");
    assert!(alias_ids(&db, SCOPE, "", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "   ", None).is_empty());
}

#[test]
fn alias_lookup_is_an_indexed_point_read_not_a_corpus_scan() {
    let db = open();
    note(
        &db,
        "guide",
        SCOPE,
        "Copper Heron — Workshop Guide",
        "Body.",
        OLD,
        false,
    );
    alias(&db, SCOPE, "Copper Heron Doctrine", "source-guide");
    for i in 0..2000 {
        note(
            &db,
            &format!("filler-{i:04}"),
            SCOPE,
            "Filler title",
            "Filler body about many unrelated workshop matters.",
            NEW,
            false,
        );
        alias(
            &db,
            SCOPE,
            &format!("Filler Alias {i}"),
            &format!("source-filler-{i:04}"),
        );
    }
    let statement = search_note_aliases(SCOPE, "copper heron doctrine", None);
    let mut plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {}", statement.sql))
        .unwrap();
    let bindings = statement
        .params
        .iter()
        .map(|value| match value {
            SqlValue::Text(x) => Value::Text(x.clone()),
            SqlValue::Integer(x) => Value::Integer(*x),
            SqlValue::Real(x) => Value::Real(*x),
            SqlValue::Null => Value::Null,
        })
        .collect::<Vec<_>>();
    let details = plan
        .query_map(params_from_iter(bindings), |row| row.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    eprintln!("alias query plan: {details:?}");
    assert!(
        details
            .iter()
            .any(|d| d.contains("SEARCH a USING") && d.contains("source_alias")),
        "alias lookup must SEARCH via the alias index, got {details:?}"
    );
    assert!(
        !details.iter().any(|d| d.starts_with("SCAN")),
        "alias lookup must not scan any table, got {details:?}"
    );
    let started = Instant::now();
    let found = read(
        &db,
        search_note_aliases(SCOPE, "copper heron doctrine", None),
    );
    let elapsed = started.elapsed();
    eprintln!("alias lookup over 2000 notes + 2000 aliases: {elapsed:?}");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "guide");
    assert!(
        elapsed.as_millis() < 1000,
        "point lookup took {elapsed:?} over a 2000-note corpus"
    );
}
