//! Production-shaped synthetic fixtures: exact older title, many newer mentions.
use lantern_mcp_core::{
    NamedRecallMatch, RecallCandidate, assemble_context_with_named, rank_recall_with_named,
};
use lighting_store_d1::{
    MAX_ALIAS_CHARS, MAX_CANDIDATES, MAX_TITLE_CANDIDATES, REMEMBER_ATTR_SCHEMA_SQL,
    REMEMBER_SCHEMA_SQL, RecordedWindow, SCHEMA_SQL, SOURCE_ALIAS_SCHEMA_SQL, SqlStatement,
    SqlValue, normalize_alias, note_by_source_id, register_source_alias, search_memory_notes,
    search_note_aliases, search_note_titles,
};
use rusqlite::{Connection, params, params_from_iter, types::Value};
use std::sync::atomic::{AtomicUsize, Ordering};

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

static VM_STEPS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn count_vm_steps(_: *mut std::ffi::c_void) -> std::ffi::c_int {
    VM_STEPS.fetch_add(1, Ordering::Relaxed);
    0
}

/// Execute a statement counting SQLite VM instructions (progress handler
/// with n=1 fires once per instruction). Only this test's connection
/// registers a handler; other tests never increment the counter.
fn vm_steps(db: &Connection, statement: SqlStatement) -> (Vec<RecallCandidate>, usize) {
    VM_STEPS.store(0, Ordering::Relaxed);
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(
            db.handle(),
            1,
            Some(count_vm_steps),
            std::ptr::null_mut(),
        );
    }
    let rows = read(db, statement);
    let steps = VM_STEPS.load(Ordering::Relaxed);
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(db.handle(), 0, None, std::ptr::null_mut());
    }
    (rows, steps)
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
fn alias_lookup_is_alias_first_and_vm_steps_do_not_scale_with_corpus() {
    fn corpus(fillers: usize) -> Connection {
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
        for i in 0..fillers {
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
        db
    }

    let large = corpus(2000);
    let statement = search_note_aliases(SCOPE, "copper heron doctrine", None);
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
    let mut plan = large
        .prepare(&format!("EXPLAIN QUERY PLAN {}", statement.sql))
        .unwrap();
    let details = plan
        .query_map(params_from_iter(bindings), |row| row.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    eprintln!("alias query plan: {details:?}");
    assert!(
        details[0].contains("SEARCH a USING") && details[0].contains("source_alias"),
        "alias table must be the outer loop, got {details:?}"
    );
    assert!(
        details
            .iter()
            .any(|d| d.contains("SEARCH m USING INDEX memory_item_source_scope")),
        "note lookup must use the scoped source index, got {details:?}"
    );
    assert!(
        !details.iter().any(|d| d.starts_with("SCAN")),
        "alias lookup must not scan any table, got {details:?}"
    );

    // VM-step scaling (sqlite3_progress_handler, 1 step per instruction):
    // hit and miss alike must stay point-lookup cheap as the corpus grows
    // 8x. Bounds are deliberately loose (4x + slack); the printed counts
    // are the evidence, not a wallclock threshold.
    let small = corpus(250);
    let (small_hit, small_hit_steps) = vm_steps(
        &small,
        search_note_aliases(SCOPE, "copper heron doctrine", None),
    );
    let (small_miss, small_miss_steps) = vm_steps(
        &small,
        search_note_aliases(SCOPE, "no such alias here", None),
    );
    let (large_hit, large_hit_steps) = vm_steps(
        &large,
        search_note_aliases(SCOPE, "copper heron doctrine", None),
    );
    let (large_miss, large_miss_steps) = vm_steps(
        &large,
        search_note_aliases(SCOPE, "no such alias here", None),
    );
    eprintln!(
        "alias VM steps hit: 250-row corpus={small_hit_steps}, 2000-row corpus={large_hit_steps}; \
         miss: 250={small_miss_steps}, 2000={large_miss_steps}"
    );
    assert_eq!(small_hit.len(), 1);
    assert_eq!(large_hit.len(), 1);
    assert_eq!(large_hit[0].id, "guide");
    assert!(small_miss.is_empty() && large_miss.is_empty());
    assert!(
        large_hit_steps < small_hit_steps * 4 + 64,
        "hit steps scaled with corpus: {small_hit_steps} -> {large_hit_steps}"
    );
    assert!(
        large_miss_steps < small_miss_steps * 4 + 64,
        "miss steps scaled with corpus: {small_miss_steps} -> {large_miss_steps}"
    );
}

#[test]
fn register_alias_enforces_scoped_active_target_and_length_cap() {
    let db = open();
    note(&db, "guide", SCOPE, "Guide", "Body.", OLD, false);
    note(&db, "arch", SCOPE, "Archived", "Body.", OLD, true);
    // Wrong-scope pairing, missing source, and archived target all insert
    // nothing — the statement enforces the pairing, not callers' promises.
    alias(&db, "outside", "Workshop Doctrine", "source-guide");
    alias(&db, SCOPE, "Ghost Doctrine", "source-ghost");
    alias(&db, SCOPE, "Archived Doctrine", "source-arch");
    let count: i64 = db
        .query_row("SELECT count(*) FROM source_alias", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    assert!(alias_ids(&db, "outside", "Workshop Doctrine", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "Workshop Doctrine", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "Ghost Doctrine", None).is_empty());
    assert!(alias_ids(&db, SCOPE, "Archived Doctrine", None).is_empty());

    // Length cap is shared by registration and lookup (MAX_ALIAS_CHARS).
    let exact = "x".repeat(MAX_ALIAS_CHARS);
    alias(&db, SCOPE, &exact, "source-guide");
    assert_eq!(alias_ids(&db, SCOPE, &exact, None), ["guide"]);
    let over = "y".repeat(MAX_ALIAS_CHARS + 1);
    alias(&db, SCOPE, &over, "source-guide");
    assert!(alias_ids(&db, SCOPE, &over, None).is_empty());
    let count: i64 = db
        .query_row("SELECT count(*) FROM source_alias", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn alias_lifecycle_archive_delete_rebuild_misses_instead_of_wrong_hits() {
    let db = open();
    note(&db, "guide", SCOPE, "Guide", "Body.", OLD, false);
    alias(&db, SCOPE, "Workshop Doctrine", "source-guide");
    assert_eq!(alias_ids(&db, SCOPE, "Workshop Doctrine", None), ["guide"]);

    db.execute("UPDATE memory_item SET archived = 1 WHERE id = 'guide'", [])
        .unwrap();
    assert!(alias_ids(&db, SCOPE, "Workshop Doctrine", None).is_empty());
    db.execute("UPDATE memory_item SET archived = 0 WHERE id = 'guide'", [])
        .unwrap();
    assert_eq!(alias_ids(&db, SCOPE, "Workshop Doctrine", None), ["guide"]);

    // Deleting the target note makes the alias miss; rebuilding the same
    // title under a new source must not inherit the old alias silently.
    db.execute("DELETE FROM memory_item WHERE id = 'guide'", [])
        .unwrap();
    assert!(alias_ids(&db, SCOPE, "Workshop Doctrine", None).is_empty());
    note(&db, "guide2", SCOPE, "Guide", "Rebuilt body.", NEW, false);
    assert!(alias_ids(&db, SCOPE, "Workshop Doctrine", None).is_empty());
    alias(&db, SCOPE, "Workshop Doctrine", "source-guide2");
    assert_eq!(alias_ids(&db, SCOPE, "Workshop Doctrine", None), ["guide2"]);

    // Removal is a plain miss afterwards.
    db.execute(
        "DELETE FROM source_alias WHERE alias_norm = 'workshop doctrine'",
        [],
    )
    .unwrap();
    assert!(alias_ids(&db, SCOPE, "Workshop Doctrine", None).is_empty());
}

#[test]
fn alias_collision_beyond_cap_is_bounded_and_preview_aware() {
    let db = open();
    note(&db, "first", SCOPE, "Version", &"a".repeat(320), NEW, false);
    alias(&db, SCOPE, "Workshop Doctrine", "source-first");
    for i in 0..MAX_TITLE_CANDIDATES + 1 {
        let id = format!("v{i:02}");
        note(&db, &id, SCOPE, "Version", "Another version.", OLD, false);
        alias(&db, SCOPE, "Workshop Doctrine", &format!("source-{id}"));
    }
    let found = read(&db, search_note_aliases(SCOPE, "workshop doctrine", None));
    assert_eq!(found.len(), MAX_TITLE_CANDIDATES);
    let pack = assemble_context_with_named(
        vec![],
        found,
        NamedRecallMatch::Alias,
        "workshop doctrine",
        2,
        128,
    );
    assert_eq!(pack.items.len(), 2);
    assert!(pack.estimated_tokens <= 128);
    let first = pack.items[0].preview();
    // First item's 320 chars fit the preview byte limit whole; the second
    // is handle-only (empty preview) exactly as the budget runs out.
    assert_eq!(first.text.len(), 320);
    assert!(!first.truncated);
    let second = pack.items[1].preview();
    assert!(second.text.is_empty() && second.truncated);
    assert_eq!(
        pack.items[1].candidate.source_id.as_deref(),
        Some("source-v00")
    );
}

#[test]
fn alias_statements_error_visibly_on_pre_0005_schema() {
    // Old schema (0001-0003 only): using the alias lane must error loudly,
    // never silently register or resolve. The worker additionally maps
    // this to an explicit missing-schema message before failing search.
    let db = Connection::open_in_memory().unwrap();
    for schema in [SCHEMA_SQL, REMEMBER_SCHEMA_SQL, REMEMBER_ATTR_SCHEMA_SQL] {
        db.execute_batch(schema).unwrap();
    }
    note(&db, "guide", SCOPE, "Guide", "Body.", OLD, false);
    let registration = register_source_alias(SCOPE, "Workshop Doctrine", "source-guide", NEW);
    let bound = registration
        .params
        .iter()
        .map(|value| match value {
            SqlValue::Text(x) => Value::Text(x.clone()),
            SqlValue::Integer(x) => Value::Integer(*x),
            SqlValue::Real(x) => Value::Real(*x),
            SqlValue::Null => Value::Null,
        })
        .collect::<Vec<_>>();
    assert!(
        db.execute(&registration.sql, params_from_iter(bound))
            .is_err()
    );
    let search = search_note_aliases(SCOPE, "Workshop Doctrine", None);
    assert!(db.prepare(&search.sql).is_err());

    // Migrated but empty is a plain miss, distinct from the error above.
    let migrated = open();
    assert!(alias_ids(&migrated, SCOPE, "Workshop Doctrine", None).is_empty());
}

#[test]
fn source_bytes_is_scope_confined_for_section_and_get_source_reads() {
    // EW5 lantern_get_section and lantern_get_source both resolve bytes
    // through this one statement; a source owned by another scope must be
    // invisible (zero rows), never served cross-scope.
    let db = open();
    note(&db, "guide", SCOPE, "Guide", "Exact body.", OLD, false);
    let count = |scope: &str| {
        let statement = lighting_store_d1::source_bytes("source-guide", scope);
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
        let mut prepared = db.prepare(&statement.sql).unwrap();
        let mut rows = prepared.query(params_from_iter(bindings)).unwrap();
        let mut found = 0usize;
        while rows.next().unwrap().is_some() {
            found += 1;
        }
        found
    };
    assert_eq!(count(SCOPE), 1);
    assert_eq!(count("outside"), 0);
    assert_eq!(count(""), 0);
}
