//! LK-EMBER-001 Mission A — independent adversarial qualification of the D1
//! migration converter (DeepSeek lk/deepseek-infra-001 @ 2d5c06d9).
//!
//! These tests CHARACTERISE current behaviour rather than asserting wishful
//! behaviour: where a hypothesis is wrong the test fails and the failure
//! message is the finding. Labelled H*/A* to match the report to DeepSeek.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lighting_core::{
    EpistemicRepository, MemoryItemSearch, Scope, ScopedMemoryAccess, ScopedMemoryQuery,
};
use lighting_migrate::{Disposition, convert_d1_export, parse_d1_export, write_logical_export};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use serde_json::Value;
use uuid::Uuid;

const FIXTURE: &str = "tests/fixtures/d1-export-synthetic.sql";

fn convert(sql: &str) -> lighting_migrate::ConversionOutcome {
    let parsed = parse_d1_export(sql).expect("parse");
    convert_d1_export(&parsed)
}

fn family<'a>(
    outcome: &'a lighting_migrate::ConversionOutcome,
    table: &str,
) -> &'a lighting_migrate::FamilyReport {
    outcome
        .report
        .families
        .iter()
        .find(|f| f.d1_table == table)
        .unwrap_or_else(|| {
            panic!(
                "no family {table}: {:?}",
                outcome
                    .report
                    .families
                    .iter()
                    .map(|f| &f.d1_table)
                    .collect::<Vec<_>>()
            )
        })
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lantern-ember-{label}-{}", Uuid::new_v4().simple()))
}

async fn open_store(path: PathBuf) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "migration".to_owned();
    config.database = "ember-qual".to_owned();
    config.username.clear();
    config.password.clear();
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

fn fixture_sql() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)).unwrap()
}

// ---------------------------------------------------------------------------
// Converter-level characterisations
// ---------------------------------------------------------------------------

/// H1: a duplicated column name in the INSERT list — BTreeMap overwrite.
#[test]
fn h1_duplicate_column_characterisation() {
    let sql = "INSERT INTO \"source\" (\"id\",\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\") \
               VALUES ('src_first','src_second','note','T','C','fp','2026-12-10 09:00:00');";
    // REPAIR (f7c82117): duplicate columns are refused with a typed error.
    let error = parse_d1_export(sql).expect_err("H1 repaired: duplicate column must be refused");
    assert!(
        matches!(
            error,
            lighting_migrate::D1ImportError::DuplicateColumn { .. }
        ),
        "{error:?}"
    );
    eprintln!("H1 repaired refusal: {error}");
}

/// H2a: an unmodelled extra column is ignored without any warning.
#[test]
fn h2a_unknown_extra_column_characterisation() {
    let sql = "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\",\"classification\",\"tenant_id\") \
               VALUES ('src_1','note','T','C','fp','2026-12-10 09:00:00','secret','tenant-other');";
    let outcome = convert(sql);
    let entry = family(&outcome, "source");
    eprintln!("H2a warnings={:?}", entry.warnings);
    assert_eq!(entry.rows_converted, 1);
    // REPAIR (eefabe6b): unmodelled hosted columns are counted by name.
    assert_eq!(
        entry.warnings.get("unmodelled_column:classification"),
        Some(&1),
        "{:?}",
        entry.warnings
    );
    assert_eq!(
        entry.warnings.get("unmodelled_column:tenant_id"),
        Some(&1),
        "{:?}",
        entry.warnings
    );
}

/// H2a anti-test requested by DeepSeek: ONE extra column on EVERY converting
/// family must yield exactly one `unmodelled_column:<name>` warning per row.
#[test]
fn h2a_per_family_unmodelled_column_sweep() {
    let cases: &[(&str, &str)] = &[
        (
            "source",
            "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\",\"zz_extra\") VALUES ('s1','note','T','C','fp','2026-12-10 09:00:00','leak');",
        ),
        (
            "episode",
            "INSERT INTO \"episode\" (\"id\",\"title\",\"source_id\",\"start_byte\",\"end_byte\",\"created_at\",\"zz_extra\") VALUES ('e1','T','src1',0,5,'2026-12-10 09:00:00','leak');",
        ),
        (
            "trace",
            "INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\",\"zz_extra\") VALUES ('t1','{\"step\":\"x\"}','2026-12-10 09:00:00','leak');",
        ),
        (
            "correction_idempotency",
            "INSERT INTO \"correction_idempotency\" (\"key\",\"payload_hash\",\"result_json\",\"created_at\",\"zz_extra\") VALUES ('k1','aa','{}','2026-12-10 09:00:00','leak');",
        ),
        (
            "access_principal",
            "INSERT INTO \"access_principal\" (\"principal\",\"state\",\"revision\",\"updated_at\",\"zz_extra\") VALUES ('matthew','active',1,'2026-12-10 09:00:00','leak');",
        ),
        (
            "access_credential",
            "INSERT INTO \"access_credential\" (\"token_sha256\",\"principal\",\"state\",\"created_at\",\"zz_extra\") VALUES ('eeee','matthew','active','2026-12-10 09:00:00','leak');",
        ),
        (
            "access_grant",
            "INSERT INTO \"access_grant\" (\"principal\",\"scope_json\",\"can_read\",\"can_write\",\"zz_extra\") VALUES ('matthew','{\"workshop\":\"lantern\"}',1,1,'leak');",
        ),
    ];
    for (table, sql) in cases {
        let outcome = convert(sql);
        let entry = family(&outcome, table);
        eprintln!(
            "{table} warnings={:?} converted={}",
            entry.warnings, entry.rows_converted
        );
        assert_eq!(entry.rows_converted, 1, "{table} must convert its row");
        assert_eq!(
            entry.warnings.get("unmodelled_column:zz_extra"),
            Some(&1),
            "{table} must count the unmodelled column by name: {:?}",
            entry.warnings
        );
    }
}

/// H2b: belief `scope` COLUMN disagrees with payload.scope — which wins, is it flagged?
#[test]
fn h2b_belief_column_scope_vs_payload_scope() {
    let sql = "INSERT INTO \"belief\" (\"id\",\"scope\",\"state\",\"stale\",\"updated_at\",\"payload\") VALUES \
               ('belief_1','{\"workshop\":\"other-tenant\"}','sound',0,'2026-12-10 09:00:03',\
               '{\"subject\":\"u\",\"predicate\":\"p\",\"value\":\"v\",\"state\":\"sound\",\"scope\":{\"workshop\":\"lantern\"}}');";
    let outcome = convert(sql);
    let entry = family(&outcome, "belief");
    eprintln!(
        "H2b converted={} refused={:?}",
        entry.rows_converted, entry.refused
    );
    // REPAIR (b10f6fe): belief scope disagreement between the hosted column and
    // payload.scope refuses by name — the agreed H2b contract.
    assert_eq!(
        entry.rows_converted, 0,
        "H2b: disagreeing belief must not convert"
    );
    assert_eq!(
        entry.refused.get("scope_disagreement"),
        Some(&1),
        "{:?}",
        entry.refused
    );
}

/// H3: incompatible families do not make is_complete() false (CLI --require-complete passes).
#[test]
fn h3_incompatible_does_not_block_complete() {
    let outcome = convert(&fixture_sql());
    eprintln!(
        "H3 complete={} refused={} incompatible={} converted={}/{}",
        outcome.is_complete(),
        outcome.report.rows_refused,
        outcome.report.rows_incompatible,
        outcome.report.rows_converted,
        outcome.report.rows_read
    );
    // History is archived. The synthetic legacy replay and alias lack canonical scope proof,
    // and the synthetic access replay still blocks full conversion.
    assert!(
        !outcome.is_complete(),
        "incompatible/refused families must block --require-complete"
    );
    assert_eq!(
        outcome.report.rows_incompatible, 1,
        "{:?}",
        outcome.report.families
    );
    assert_eq!(outcome.report.rows_refused, 2);
    assert_eq!(outcome.report.rows_archived, 6);
    assert_eq!(outcome.report.rows_converted, 16);
}

/// A2: refused families cannot be smuggled — case variant is Unrecognised, counted by name.
#[test]
fn a2_refused_family_smuggling_attempts() {
    // (i) exact family, well-formed row claiming to carry receipt hashes: incompatible, never converted.
    let sql = "INSERT INTO \"mutation_receipt\" (\"receipt_id\",\"principal\",\"receipt_hash\",\"previous_receipt_hash\") \
               VALUES ('r1','matthew','abc','def');";
    let outcome = convert(sql);
    let entry = family(&outcome, "mutation_receipt");
    assert!(
        matches!(entry.disposition, Disposition::Archived { .. }),
        "{:?}",
        entry.disposition
    );
    assert_eq!(entry.rows_read, 1);
    assert_eq!(entry.rows_converted, 0);
    assert_eq!(entry.refused["unrecognised_history_layout"], 1);
    assert!(
        outcome.records.is_empty(),
        "A2(i): receipt row must never become a record"
    );

    // (ii) case-variant table name: counted refusal with reason key, incomplete.
    let sql = "INSERT INTO \"Mutation_Receipt\" (\"receipt_id\") VALUES ('r1');";
    let outcome = convert(sql);
    let entry = family(&outcome, "Mutation_Receipt");
    assert_eq!(entry.disposition, Disposition::Unrecognised);
    assert_eq!(
        entry.refused.get("unrecognised_family"),
        Some(&1),
        "{:?}",
        entry.refused
    );
    assert!(!outcome.is_complete());

    // (iii) remember_idempotency smuggled under correction_idempotency's table name
    // with correction-shaped columns: converts as correction (identity derived from `key`).
    // This is indistinguishable at the SQL level; documented as residual risk, not a converter bug.
    let sql = "INSERT INTO \"correction_idempotency\" (\"key\",\"payload_hash\",\"result_json\",\"created_at\") \
               VALUES ('k1','aaaa','{}','2026-12-10 09:00:00');";
    let outcome = convert(sql);
    assert_eq!(family(&outcome, "correction_idempotency").rows_converted, 1);
}

/// H5 (converter level): duplicate record ids in one family both "convert".
#[test]
fn h5_duplicate_ids_both_convert() {
    let sql = "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\") VALUES \
               ('src_dup','note','First','C1','fp1','2026-12-10 09:00:00'),\
               ('src_dup','note','Second','C2','fp2','2026-12-10 09:01:00');";
    let outcome = convert(sql);
    let entry = family(&outcome, "source");
    eprintln!(
        "H5 converted={} refused={:?}",
        entry.rows_converted, entry.refused
    );
    // REPAIR (ba182a11): the second row is refused as duplicate_identity.
    assert_eq!(
        entry.rows_converted, 1,
        "H5 repaired: first identity converts"
    );
    assert_eq!(
        entry.refused.get("duplicate_identity"),
        Some(&1),
        "{:?}",
        entry.refused
    );
    assert_eq!(outcome.records.len(), 1);
}

/// H7: date-only timestamp invents midnight with no warning.
#[test]
fn h7_date_only_timestamp_characterisation() {
    let sql = "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\") \
               VALUES ('src_1','note','T','C','fp','2026-12-10');";
    let outcome = convert(sql);
    let entry = family(&outcome, "source");
    eprintln!(
        "H7 converted={} refused={:?}",
        entry.rows_converted, entry.refused
    );
    // H7 REPAIR VERIFIED (359e034): date-only timestamps refuse by name
    // instead of inventing 00:00:00Z — "midnight is a quiet lie".
    assert_eq!(
        entry.rows_converted, 0,
        "H7 repaired: date-only must not convert"
    );
    assert_eq!(
        entry.refused.get("timestamp_unparseable_created_at"),
        Some(&1),
        "{:?}",
        entry.refused
    );
}

/// H8: missing final semicolon at EOF is accepted (truncated-export acceptance).
#[test]
fn h8_missing_final_semicolon_characterisation() {
    let sql = "INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\") VALUES ('t1','{}','2026-12-10 09:00:00')";
    // REPAIR (f7c82117): a missing terminator is a typed Unterminated refusal.
    let error = parse_d1_export(sql).expect_err("H8 repaired: missing ';' must be refused");
    assert!(
        matches!(error, lighting_migrate::D1ImportError::Unterminated { .. }),
        "{error:?}"
    );
    eprintln!("H8 repaired refusal: {error}");
}

/// H9: semicolon inside a DDL string literal — consume_statement truncation.
#[test]
fn h9_ddl_semicolon_in_string_characterisation() {
    let sql = "CREATE TABLE t (note TEXT DEFAULT 'a;b');\n\
               INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\") VALUES ('t1','{}','2026-12-10 09:00:00');";
    let parsed = parse_d1_export(sql);
    eprintln!(
        "H9 parse={:?}",
        parsed.as_ref().map(|p| p.row_count("trace"))
    );
    // Characterisation: record what happens (fail-closed error or silent misalignment).
    match &parsed {
        Ok(p) => assert_eq!(
            p.row_count("trace"),
            1,
            "H9: if it parses, trace row must survive intact"
        ),
        Err(e) => eprintln!("H9 fail-closed refusal: {e}"),
    }
}

// ---------------------------------------------------------------------------
// Store-level: A1 scoped exclusion, unscoped boundary, duplicate-identity restore
// ---------------------------------------------------------------------------

fn lantern_access(holder: &str) -> ScopedMemoryAccess {
    let scope: Scope = [("workshop".to_owned(), "lantern".to_owned())]
        .into_iter()
        .collect();
    ScopedMemoryAccess::new(scope, holder.to_owned()).unwrap()
}

/// A1a + A1b: migrated memory_items are excluded from EVERY scoped read,
/// but remain reachable via the unscoped store search (by design — documented).
#[tokio::test]
async fn a1_scoped_exclusion_total_unscoped_boundary_named()
-> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("a1-export");
    let store_path = scratch("a1-store");
    let sql = fixture_sql();
    let (outcome, _summary) = write_logical_export(&sql, &export_dir, Some("ember-a1")).await?;
    let memory_family = family(&outcome, "memory_item");
    eprintln!(
        "A1 memory_item converted={} refused={:?}",
        memory_family.rows_converted, memory_family.refused
    );
    // TRANSFORM HEAD (4d8a5678): memory rows convert again; payload.scope binds
    // scope_key; the hosted scope_hash column is ignored (comparison withdrawn
    // as invalid by DeepSeek) and must be reported as unmodelled, not silent.
    assert_eq!(
        memory_family.rows_converted, 2,
        "A1: both memory rows convert"
    );
    assert!(
        memory_family.refused.is_empty(),
        "{:?}",
        memory_family.refused
    );
    // Hosted columns the transform does NOT read stay reported (scope_hash,
    // kind come from the payload, not the columns); the holder gap — the
    // SECOND gate after F-A3 — must be counted per row.
    assert_eq!(
        memory_family.warnings.get("unmodelled_column:scope_hash"),
        Some(&2),
        "ignored hosted scope_hash must be reported: {:?}",
        memory_family.warnings
    );
    // F-A4b REPAIR VERIFIED: kind is consumed by the transform (required
    // column), so it must no longer be reported as unmodelled.
    assert!(
        !memory_family
            .warnings
            .contains_key("unmodelled_column:kind"),
        "F-A4b REGRESSION: kind is consumed — must not be reported: {:?}",
        memory_family.warnings
    );
    assert_eq!(
        memory_family
            .warnings
            .get("holder_absent_scoped_reads_excluded"),
        Some(&2),
        "holder gap must be counted per row: {:?}",
        memory_family.warnings
    );

    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);
    let repo = SurrealEpistemicRepository::new(store.clone());

    // A1a: scoped reads — exact payload scope, payload holder, arbitrary holder, phrase and no phrase.
    for holder in ["agent:tester", "matthew", "anyone"] {
        for phrase in [None, Some("Lesson".to_owned())] {
            let scoped = repo
                .search_memory_items_scoped(&ScopedMemoryQuery {
                    phrase: phrase.clone(),
                    limit: 64,
                    access: lantern_access(holder),
                })
                .await?;
            let ids: Vec<_> = scoped
                .items
                .iter()
                .map(|i| i.id.as_str().to_owned())
                .collect();
            eprintln!("A1a holder={holder} phrase={phrase:?} scoped ids={ids:?}");
            assert!(
                ids.is_empty(),
                "A1a LEAK: scoped read for holder={holder} phrase={phrase:?} returned {ids:?}"
            );
        }
    }

    // A1b boundary (by design, must be NAMED not inferred): unscoped search returns
    // the rows — unless the row fails the native decode (F1: hard error, no rows).
    let unscoped = repo
        .search_memory_items(&MemoryItemSearch {
            phrase: Some("Lesson".to_owned()),
            include_archived: false,
            limit: 64,
        })
        .await;
    match &unscoped {
        Err(error) => {
            eprintln!("A1b FINDING (F1): unscoped search hard-errors on converted row: {error}")
        }
        Ok(items) => {
            let ids: Vec<_> = items.iter().map(|i| i.id.as_str().to_owned()).collect();
            eprintln!("A1b unscoped ids (transform head): {ids:?}");
            // phrase filter is "Lesson": only mi_1 matches content — mi_2 stays
            // out on relevance, not on any scope rule (boundary documented).
            assert_eq!(
                ids,
                vec!["mi_1".to_owned()],
                "documented boundary: unscoped phrase search returns the matching migrated item"
            );
        }
    }

    // A1b export leg: re-export still carries the row unbound (no scope_key materialised).
    let reexport_dir = scratch("a1-reexport");
    store.export_to(&reexport_dir).await?;
    let mut migrated = Vec::new();
    for line in std::fs::read_to_string(reexport_dir.join("epistemic.ndjson"))?.lines() {
        let env: Value = serde_json::from_str(line)?;
        let rec = &env["record"];
        if rec
            .get("dedupe_key")
            .and_then(Value::as_str)
            .is_some_and(|key| key.starts_with("d1:"))
        {
            migrated.push((
                rec["dedupe_key"].as_str().unwrap_or_default().to_owned(),
                rec.get("scope_key").is_none(),
            ));
        }
    }
    assert_eq!(
        migrated.len(),
        2,
        "both migrated items survive the re-export: {migrated:?}"
    );
    // F-A3 REPAIR VERIFIED (731f415): payload scope now binds scope_key on the
    // projection column. The SECOND gate (holder) remains and is counted per
    // row by the converter; see f_a3_holder_bearing_item_scoped_visible.
    assert!(
        migrated.iter().all(|(_, unbound)| !*unbound),
        "F-A3 REGRESSION: payload scope must bind scope_key: {migrated:?}"
    );

    // The holder gate, proven from the store side: fixture items have no
    // holder, so every scoped read — exact scope, any holder — stays empty.
    for holder in ["agent:tester", "matthew", "anyone"] {
        for phrase in [None, Some("Lesson".to_owned())] {
            let scoped = repo
                .search_memory_items_scoped(&ScopedMemoryQuery {
                    phrase: phrase.clone(),
                    limit: 64,
                    access: lantern_access(holder),
                })
                .await?;
            assert!(
                scoped.items.is_empty(),
                "holder-less migrated items must stay out of scoped reads (holder={holder}): {:?}",
                scoped
                    .items
                    .iter()
                    .map(|i| i.id.as_str())
                    .collect::<Vec<_>>()
            );
        }
    }

    // DeepSeek's exact question: an item whose payload CARRIES a matching
    // holder must become scoped-visible now that scope_key binds.
    let held_sql = "INSERT INTO \"memory_item\" (\"id\",\"kind\",\"content\",\"salience\",\"archived\",\"created_at\",\"payload\") VALUES \
        ('mi_held','lesson','Held migrated lesson',0.9,0,'2026-12-10 09:05:00',\
        '{\"content\":\"Held migrated lesson\",\"kind\":\"lesson\",\"scope\":{\"workshop\":\"lantern\"},\"holder_actor_id\":\"agent:holder\"}');";
    let held_export = scratch("a1-held-export");
    let held_outcome = write_logical_export(held_sql, &held_export, Some("ember-a1-held")).await?;
    let held_family = family(&held_outcome.0, "memory_item");
    eprintln!(
        "held warnings={:?} refused={:?} converted={}",
        held_family.warnings, held_family.refused, held_family.rows_converted
    );
    assert!(
        !held_family
            .warnings
            .contains_key("holder_absent_scoped_reads_excluded"),
        "a holder-bearing row must not report the holder gap: {:?}",
        held_family.warnings
    );
    eprintln!("held converted record={:?}", held_outcome.0.records);
    let held_store = open_store(scratch("a1-held-store")).await?;
    held_store.restore_from(&held_export).await?;
    let held_reexport = scratch("a1-held-reexport");
    held_store.export_to(&held_reexport).await?;
    for line in std::fs::read_to_string(held_reexport.join("memories.ndjson"))
        .unwrap_or_default()
        .lines()
    {
        eprintln!("held re-export={line}");
    }
    let held_repo = SurrealEpistemicRepository::new(held_store.clone());
    let access = ScopedMemoryAccess::new(
        [("workshop".to_owned(), "lantern".to_owned())]
            .into_iter()
            .collect(),
        "agent:holder",
    )
    .unwrap();
    let visible = held_repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: None,
            limit: 8,
            access,
        })
        .await?;
    eprintln!(
        "holder-matched scoped ids={:?}",
        visible
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>()
    );
    // F-A4 REPAIR VERIFIED (3134ee9): the payload holder is projected into the
    // holder_actor_id COLUMN the scoped SQL filters on, so a payload-bearing,
    // correctly scoped item is reachable by its holder.
    assert_eq!(
        held_outcome.0.records[0].record.get("holder_actor_id"),
        Some(&serde_json::json!("agent:holder")),
        "F-A4 REGRESSION: payload holder must be projected into the column"
    );
    assert_eq!(
        visible.items.len(),
        1,
        "F-A4 REGRESSION: a migrated item with matching scope AND holder must be scoped-visible"
    );
    let wrong = ScopedMemoryAccess::new(
        [("workshop".to_owned(), "lantern".to_owned())]
            .into_iter()
            .collect(),
        "someone-else",
    )
    .unwrap();
    let invisible = held_repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: None,
            limit: 8,
            access: wrong,
        })
        .await?;
    assert!(invisible.items.is_empty(), "a non-holder must not see it");
    let _ = std::fs::remove_dir_all(&held_export);

    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&reexport_dir);
    Ok(())
}

/// H12: a duplicate access_credential (active, then revoked) must be refused by
/// name at restore rather than silently resurrecting an active credential.
#[tokio::test]
async fn h12_duplicate_credential_restore_characterisation()
-> Result<(), Box<dyn std::error::Error>> {
    // H12 first because it is security-shaped: active credential row, then revoked
    // row for the SAME token. If first-wins, the credential stays ACTIVE after restore.
    let fp = "e".repeat(64);
    let sql = format!(
        "INSERT INTO \"access_credential\" (\"token_sha256\",\"principal\",\"state\",\"created_at\") VALUES \
         ('{fp}','matthew','active','2026-12-10 09:12:00'),\
         ('{fp}','matthew','revoked','2026-12-10 09:13:00');"
    );
    let outcome = convert(&sql);
    let entry = family(&outcome, "access_credential");
    eprintln!(
        "H12 converted={} refused={:?}",
        entry.rows_converted, entry.refused
    );
    // REPAIR (ba182a11): the duplicate is refused as duplicate_identity at
    // conversion, so restore never sees an anonymous transaction abort.
    // First-seen wins: the ACTIVE row survives. Genuine D1 exports cannot hold
    // duplicates (PRIMARY KEY); this is belt-and-braces for merged exports.
    assert_eq!(entry.rows_converted, 1, "H12 repaired: one row converts");
    assert_eq!(
        entry.refused.get("duplicate_identity"),
        Some(&1),
        "{:?}",
        entry.refused
    );

    let export_dir = scratch("h12-export");
    let store_path = scratch("h12-store");
    write_logical_export(&sql, &export_dir, Some("ember-h12")).await?;
    let store = open_store(store_path.clone()).await?;
    let restore = store.restore_from(&export_dir).await;
    match &restore {
        Ok(restored) => {
            let identity = SurrealIdentityRepository::new(store.clone());
            let credential = identity.credential(&fp).await?.expect("credential present");
            eprintln!(
                "H12 restore succeeded created={} skipped={} surviving state={:?} active={}",
                restored.created,
                restored.skipped,
                credential.state,
                credential.active()
            );
            assert!(restored.verified);
            assert_eq!(
                credential.state,
                lighting_core::identity::CredentialState::Active,
                "H12 repaired: active row survives; revoked duplicate refused at conversion"
            );
        }
        Err(error) => panic!("H12 repaired: restore must succeed with one row: {error}"),
    }

    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);

    let _: BTreeMap<String, String> = BTreeMap::new();
    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    Ok(())
}

/// F1: converted rows must be readable through NATIVE read paths, not merely
/// present in an export. The store decodes `payload` as the full native struct,
/// so a hosted-payload shape difference poisons the read with a hard error.
#[tokio::test]
async fn f1_native_read_decodeability_matrix() -> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("f1-export");
    let store_path = scratch("f1-store");
    let sql = fixture_sql();
    let (outcome, _) = write_logical_export(&sql, &export_dir, Some("ember-f1")).await?;
    // TRANSFORM CONTRACT (4d8a5678): claims, beliefs and memory items convert
    // AND are readable natively; belief_revision is the declared incompatible gap.
    for table in ["epistemic_claim", "belief", "memory_item"] {
        let entry = family(&outcome, table);
        assert_eq!(
            entry.rows_converted, 2,
            "{table} converts both rows: {:?}",
            entry.refused
        );
        assert!(
            entry.refused.is_empty(),
            "{table} refused: {:?}",
            entry.refused
        );
    }
    assert!(
        matches!(
            family(&outcome, "belief_revision").disposition,
            lighting_migrate::Disposition::Archived { .. }
        ),
        "belief_revision stays distinct from native provenance"
    );
    eprintln!(
        "F1 belief family warnings (consumed_columns lag probe): {:?}",
        family(&outcome, "belief").warnings
    );

    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);
    let repo = SurrealEpistemicRepository::new(store.clone());

    // Claims readable, carrying DeepSeek's provenance marker.
    let claim = repo
        .get_claim(&lighting_core::ClaimId::new("claim_1".to_owned())?)
        .await?
        .expect("claim_1 must be readable after the transform");
    assert_eq!(claim.extractor, "d1-import", "claim provenance marker");

    // Beliefs readable: hosted `sound` -> native Active, hosted `stale` ->
    // Active + stale flag with provenance preserved, trust_class marked.
    let belief_1 = repo
        .get_belief(&lighting_core::BeliefId::new("belief_1".to_owned())?)
        .await?
        .expect("belief_1 must be readable");
    assert_eq!(
        format!("{:?}", belief_1.state),
        "Active",
        "hosted sound -> native active"
    );
    assert_eq!(format!("{:?}", belief_1.trust_class), "MigratedCanonical");
    let belief_2 = repo
        .get_belief(&lighting_core::BeliefId::new("belief_2".to_owned())?)
        .await?
        .expect("belief_2 must be readable");
    assert_eq!(
        format!("{:?}", belief_2.state),
        "Active",
        "hosted stale -> native active"
    );
    assert!(belief_2.stale, "hosted stale column -> native stale flag");
    assert!(belief_2.stale_since.is_some(), "stale_since preserved");
    assert_eq!(
        belief_2.stale_reason.as_deref(),
        Some("source corrected"),
        "stale_reason preserved verbatim"
    );

    // Scoped belief list in the belief's OWN scope: healthy (was a hard error
    // pre-transform) and now returns both converted rows.
    let lantern: Scope = [("workshop".to_owned(), "lantern".to_owned())]
        .into_iter()
        .collect();
    let beliefs = repo.list_beliefs_scoped(&lantern, true, 64).await?;
    assert_eq!(
        beliefs.len(),
        2,
        "scoped belief list returns both converted rows"
    );

    let claims = repo.list_claims(false).await?;
    assert_eq!(claims.len(), 2, "claim list returns both converted rows");

    // Memory items readable unscoped with the d1: provenance marker.
    let items = repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: false,
            limit: 64,
        })
        .await?;
    assert_eq!(
        items.len(),
        2,
        "unscoped search returns both migrated items"
    );
    assert!(
        items.iter().all(|item| item.dedupe_key.starts_with("d1:")),
        "memory provenance marker on every migrated item"
    );

    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    Ok(())
}

/// H5 store leg alone: duplicate source id, different titles.
#[tokio::test]
async fn h5_duplicate_source_restore_characterisation() -> Result<(), Box<dyn std::error::Error>> {
    let sql = "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\") VALUES \
               ('src_dup','note','First','C1','fp1','2026-12-10 09:00:00'),\
               ('src_dup','note','Second','C2','fp2','2026-12-10 09:01:00');";
    let export_dir = scratch("h5-export");
    let store_path = scratch("h5-store");
    let reexport_dir = scratch("h5-reexport");
    let (_, summary) = write_logical_export(sql, &export_dir, Some("ember-h5")).await?;
    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await;
    match &restored {
        Err(error) => eprintln!(
            "H5 FINDING PIN: duplicate record id ABORTS restore ({} records promised): {error}",
            summary.record_count
        ),
        Ok(restored) => eprintln!(
            "H5 restore created={} skipped={} verified={}",
            restored.created, restored.skipped, restored.verified
        ),
    }
    let _restored = match restored {
        Ok(value) => value,
        Err(_) => {
            let _ = std::fs::remove_dir_all(&export_dir);
            let _ = std::fs::remove_dir_all(&store_path);
            let _ = std::fs::remove_dir_all(&reexport_dir);
            return Ok(());
        }
    };
    store.export_to(&reexport_dir).await?;
    let mut titles = Vec::new();
    for line in std::fs::read_to_string(reexport_dir.join("ledger.ndjson"))?.lines() {
        let env: Value = serde_json::from_str(line)?;
        if env["table"] == "source" {
            titles.push(
                env["record"]["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
    }
    eprintln!("H5 surviving source titles={titles:?}");
    assert_eq!(
        titles,
        vec!["First".to_owned()],
        "H5 FINDING PIN: one stored source survives; converter reported 2 converted"
    );
    let _: BTreeMap<String, String> = BTreeMap::new();
    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&reexport_dir);
    Ok(())
}
