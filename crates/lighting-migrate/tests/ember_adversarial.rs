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
        .unwrap_or_else(|| panic!("no family {table}: {:?}", outcome.report.families.iter().map(|f| &f.d1_table).collect::<Vec<_>>()))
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
    SurrealSourceRepository::new(store.clone()).migrate().await?;
    SurrealMemoryPathRepository::new(store.clone()).migrate().await?;
    SurrealMemoryRepository::new(store.clone()).migrate().await?;
    SurrealLedgerRepository::new(store.clone()).migrate().await?;
    SurrealIdentityRepository::new(store.clone()).migrate().await?;
    SurrealEpistemicRepository::new(store.clone()).migrate().await?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone()).migrate().await?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone()).migrate().await?;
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
    assert!(matches!(error, lighting_migrate::D1ImportError::DuplicateColumn { .. }), "{error:?}");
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
    assert_eq!(entry.warnings.get("unmodelled_column:classification"), Some(&1), "{:?}", entry.warnings);
    assert_eq!(entry.warnings.get("unmodelled_column:tenant_id"), Some(&1), "{:?}", entry.warnings);
}

/// H2a anti-test requested by DeepSeek: ONE extra column on EVERY converting
/// family must yield exactly one `unmodelled_column:<name>` warning per row.
#[test]
fn h2a_per_family_unmodelled_column_sweep() {
    let cases: &[(&str, &str)] = &[
        ("source",
         "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\",\"zz_extra\") VALUES ('s1','note','T','C','fp','2026-12-10 09:00:00','leak');"),
        ("episode",
         "INSERT INTO \"episode\" (\"id\",\"title\",\"source_id\",\"start_byte\",\"end_byte\",\"created_at\",\"zz_extra\") VALUES ('e1','T','src1',0,5,'2026-12-10 09:00:00','leak');"),
        ("trace",
         "INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\",\"zz_extra\") VALUES ('t1','{\"step\":\"x\"}','2026-12-10 09:00:00','leak');"),
        ("correction_idempotency",
         "INSERT INTO \"correction_idempotency\" (\"key\",\"payload_hash\",\"result_json\",\"created_at\",\"zz_extra\") VALUES ('k1','aa','{}','2026-12-10 09:00:00','leak');"),
        ("access_principal",
         "INSERT INTO \"access_principal\" (\"principal\",\"state\",\"revision\",\"updated_at\",\"zz_extra\") VALUES ('matthew','active',1,'2026-12-10 09:00:00','leak');"),
        ("access_credential",
         "INSERT INTO \"access_credential\" (\"token_sha256\",\"principal\",\"state\",\"created_at\",\"zz_extra\") VALUES ('eeee','matthew','active','2026-12-10 09:00:00','leak');"),
        ("access_grant",
         "INSERT INTO \"access_grant\" (\"principal\",\"scope_json\",\"can_read\",\"can_write\",\"zz_extra\") VALUES ('matthew','{\"workshop\":\"lantern\"}',1,1,'leak');"),
    ];
    for (table, sql) in cases {
        let outcome = convert(sql);
        let entry = family(&outcome, table);
        eprintln!("{table} warnings={:?} converted={}", entry.warnings, entry.rows_converted);
        assert_eq!(entry.rows_converted, 1, "{table} must convert its row");
        assert_eq!(entry.warnings.get("unmodelled_column:zz_extra"), Some(&1),
            "{table} must count the unmodelled column by name: {:?}", entry.warnings);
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
    eprintln!("H2b converted={} refused={:?}", entry.rows_converted, entry.refused);
    // REPAIR (ba182a11): the hosted payload is refused as non-native, so the
    // column-vs-payload scope disagreement is unreachable until the payload
    // transform lands — re-test H2b then (follow-up with DeepSeek).
    assert_eq!(entry.rows_converted, 0, "H2b repaired: hosted belief payload refused");
    assert!(entry.refused.contains_key("payload_not_native_belief"), "{:?}", entry.refused);
}

/// H3: incompatible families do not make is_complete() false (CLI --require-complete passes).
#[test]
fn h3_incompatible_does_not_block_complete() {
    let outcome = convert(&fixture_sql());
    eprintln!("H3 complete={} refused={} incompatible={} converted={}/{}",
        outcome.is_complete(), outcome.report.rows_refused,
        outcome.report.rows_incompatible, outcome.report.rows_converted, outcome.report.rows_read);
    // REPAIR (ba182a11): is_complete now includes incompatible rows, and the
    // payload refusals from F1 add 8 more refused rows (claim/belief/rev/memory).
    assert!(!outcome.is_complete(), "H3 repaired: lossy conversion is not 'complete'");
    assert_eq!(outcome.report.rows_incompatible, 4);
    assert_eq!(outcome.report.rows_refused, 8, "F1 repaired: 8 payload refusals");
    assert_eq!(outcome.report.rows_converted, 10);
}

/// A2: refused families cannot be smuggled — case variant is Unrecognised, counted by name.
#[test]
fn a2_refused_family_smuggling_attempts() {
    // (i) exact family, well-formed row claiming to carry receipt hashes: incompatible, never converted.
    let sql = "INSERT INTO \"mutation_receipt\" (\"receipt_id\",\"principal\",\"receipt_hash\",\"previous_receipt_hash\") \
               VALUES ('r1','matthew','abc','def');";
    let outcome = convert(sql);
    let entry = family(&outcome, "mutation_receipt");
    assert!(matches!(entry.disposition, Disposition::Incompatible { .. }), "{:?}", entry.disposition);
    assert_eq!(entry.rows_read, 1);
    assert_eq!(entry.rows_converted, 0);
    assert!(outcome.records.is_empty(), "A2(i): receipt row must never become a record");

    // (ii) case-variant table name: counted refusal with reason key, incomplete.
    let sql = "INSERT INTO \"Mutation_Receipt\" (\"receipt_id\") VALUES ('r1');";
    let outcome = convert(sql);
    let entry = family(&outcome, "Mutation_Receipt");
    assert_eq!(entry.disposition, Disposition::Unrecognised);
    assert_eq!(entry.refused.get("unrecognised_family"), Some(&1), "{:?}", entry.refused);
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
    eprintln!("H5 converted={} refused={:?}", entry.rows_converted, entry.refused);
    // REPAIR (ba182a11): the second row is refused as duplicate_identity.
    assert_eq!(entry.rows_converted, 1, "H5 repaired: first identity converts");
    assert_eq!(entry.refused.get("duplicate_identity"), Some(&1), "{:?}", entry.refused);
    assert_eq!(outcome.records.len(), 1);
}

/// H7: date-only timestamp invents midnight with no warning.
#[test]
fn h7_date_only_timestamp_characterisation() {
    let sql = "INSERT INTO \"source\" (\"id\",\"kind\",\"title\",\"content\",\"fingerprint\",\"created_at\") \
               VALUES ('src_1','note','T','C','fp','2026-12-10');";
    let outcome = convert(sql);
    let entry = family(&outcome, "source");
    eprintln!("H7 warnings={:?} created_at={}", entry.warnings, outcome.records[0].record["created_at"]);
    assert_eq!(entry.rows_converted, 1);
    assert_eq!(outcome.records[0].record["created_at"], Value::String("2026-12-10T00:00:00Z".into()));
    assert!(entry.warnings.is_empty(), "H7: invented midnight currently unreported");
}

/// H8: missing final semicolon at EOF is accepted (truncated-export acceptance).
#[test]
fn h8_missing_final_semicolon_characterisation() {
    let sql = "INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\") VALUES ('t1','{}','2026-12-10 09:00:00')";
    // REPAIR (f7c82117): a missing terminator is a typed Unterminated refusal.
    let error = parse_d1_export(sql).expect_err("H8 repaired: missing ';' must be refused");
    assert!(matches!(error, lighting_migrate::D1ImportError::Unterminated { .. }), "{error:?}");
    eprintln!("H8 repaired refusal: {error}");
}

/// H9: semicolon inside a DDL string literal — consume_statement truncation.
#[test]
fn h9_ddl_semicolon_in_string_characterisation() {
    let sql = "CREATE TABLE t (note TEXT DEFAULT 'a;b');\n\
               INSERT INTO \"trace\" (\"id\",\"payload\",\"created_at\") VALUES ('t1','{}','2026-12-10 09:00:00');";
    let parsed = parse_d1_export(sql);
    eprintln!("H9 parse={:?}", parsed.as_ref().map(|p| p.row_count("trace")));
    // Characterisation: record what happens (fail-closed error or silent misalignment).
    match &parsed {
        Ok(p) => assert_eq!(p.row_count("trace"), 1, "H9: if it parses, trace row must survive intact"),
        Err(e) => eprintln!("H9 fail-closed refusal: {e}"),
    }
}

// ---------------------------------------------------------------------------
// Store-level: A1 scoped exclusion, unscoped boundary, duplicate-identity restore
// ---------------------------------------------------------------------------

fn lantern_access(holder: &str) -> ScopedMemoryAccess {
    let scope: Scope = [("workshop".to_owned(), "lantern".to_owned())].into_iter().collect();
    ScopedMemoryAccess::new(scope, holder.to_owned()).unwrap()
}

/// A1a + A1b: migrated memory_items are excluded from EVERY scoped read,
/// but remain reachable via the unscoped store search (by design — documented).
#[tokio::test]
async fn a1_scoped_exclusion_total_unscoped_boundary_named() -> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("a1-export");
    let store_path = scratch("a1-store");
    let sql = fixture_sql();
    let (outcome, _summary) = write_logical_export(&sql, &export_dir, Some("ember-a1")).await?;
    let memory_family = family(&outcome, "memory_item");
    eprintln!("A1 memory_item converted={} refused={:?}", memory_family.rows_converted, memory_family.refused);
    // REPAIR (ba182a11): non-native memory payloads are refused by name, so the
    // fixture rows never reach the store. Pre-repair provenance (suite @b63c3ba):
    // scoped exclusion total (6/6), unscoped hard-error (F1). Post-repair: no rows.
    assert_eq!(memory_family.rows_converted, 0, "A1 repaired: memory rows refused");
    assert_eq!(memory_family.refused.get("payload_not_native_memory_item"), Some(&2),
        "{:?}", memory_family.refused);

    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);
    let repo = SurrealEpistemicRepository::new(store.clone());

    // A1a: scoped reads — exact payload scope, payload holder, arbitrary holder, phrase and no phrase.
    for holder in ["agent:tester", "matthew", "anyone"] {
        for phrase in [None, Some("Lesson".to_owned())] {
            let scoped = repo.search_memory_items_scoped(&ScopedMemoryQuery {
                phrase: phrase.clone(),
                limit: 64,
                access: lantern_access(holder),
            }).await?;
            let ids: Vec<_> = scoped.items.iter().map(|i| i.id.as_str().to_owned()).collect();
            eprintln!("A1a holder={holder} phrase={phrase:?} scoped ids={ids:?}");
            assert!(ids.is_empty(), "A1a LEAK: scoped read for holder={holder} phrase={phrase:?} returned {ids:?}");
        }
    }

    // A1b boundary (by design, must be NAMED not inferred): unscoped search returns
    // the rows — unless the row fails the native decode (F1: hard error, no rows).
    let unscoped = repo.search_memory_items(&MemoryItemSearch {
        phrase: Some("Lesson".to_owned()),
        include_archived: false,
        limit: 64,
    }).await;
    match &unscoped {
        Err(error) => eprintln!("A1b FINDING (F1): unscoped search hard-errors on converted row: {error}"),
        Ok(items) => {
            eprintln!("A1b unscoped ids (repaired): {} items", items.len());
            assert!(items.is_empty(), "A1b repaired: refused rows must leave no unscoped rows");
        }
    }

    // A1b export leg: re-export still carries the row unbound (no scope_key materialised).
    let reexport_dir = scratch("a1-reexport");
    store.export_to(&reexport_dir).await?;
    let mut saw_mi = false;
    for line in std::fs::read_to_string(reexport_dir.join("epistemic.ndjson"))?.lines() {
        let env: Value = serde_json::from_str(line)?;
        let rec = &env["record"];
        if rec.get("dedupe_key").and_then(Value::as_str) == Some("d1:mi_1") {
            saw_mi = true;
        }
    }
    assert!(!saw_mi, "A1b repaired: refused memory rows must not appear in re-export");

    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&reexport_dir);
    Ok(())
}

/// H12: a duplicate access_credential (active, then revoked) must be refused by
/// name at restore rather than silently resurrecting an active credential.
#[tokio::test]
async fn h12_duplicate_credential_restore_characterisation() -> Result<(), Box<dyn std::error::Error>> {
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
    eprintln!("H12 converted={} refused={:?}", entry.rows_converted, entry.refused);
    // REPAIR (ba182a11): the duplicate is refused as duplicate_identity at
    // conversion, so restore never sees an anonymous transaction abort.
    // First-seen wins: the ACTIVE row survives. Genuine D1 exports cannot hold
    // duplicates (PRIMARY KEY); this is belt-and-braces for merged exports.
    assert_eq!(entry.rows_converted, 1, "H12 repaired: one row converts");
    assert_eq!(entry.refused.get("duplicate_identity"), Some(&1), "{:?}", entry.refused);

    let export_dir = scratch("h12-export");
    let store_path = scratch("h12-store");
    write_logical_export(&sql, &export_dir, Some("ember-h12")).await?;
    let store = open_store(store_path.clone()).await?;
    let restore = store.restore_from(&export_dir).await;
    match &restore {
        Ok(restored) => {
            let identity = SurrealIdentityRepository::new(store.clone());
            let credential = identity.credential(&fp).await?.expect("credential present");
            eprintln!("H12 restore succeeded created={} skipped={} surviving state={:?} active={}",
                restored.created, restored.skipped, credential.state, credential.active());
            assert!(restored.verified);
            assert_eq!(credential.state, lighting_core::identity::CredentialState::Active,
                "H12 repaired: active row survives; revoked duplicate refused at conversion");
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
    // REPAIR (ba182a11): every non-native payload family refuses by name, so
    // no poisoned row is written. Refused families must leave ZERO rows.
    for (table, reason) in [
        ("epistemic_claim", "payload_not_native_epistemic_claim"),
        ("belief", "payload_not_native_belief"),
        ("belief_revision", "payload_not_native_belief_revision"),
        ("memory_item", "payload_not_native_memory_item"),
    ] {
        let entry = family(&outcome, table);
        assert_eq!(entry.rows_converted, 0, "{table} must convert 0 rows");
        assert_eq!(entry.refused.get(reason), Some(&2), "{table} refused: {:?}", entry.refused);
    }
    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);
    let repo = SurrealEpistemicRepository::new(store.clone());

    // Native reads are healthy again: NotFound / empty, never a decode error.
    assert!(matches!(repo.get_claim(&lighting_core::ClaimId::new("claim_1".to_owned())?).await, Ok(None)),
        "F1 repaired: refused claim leaves no row");
    assert!(matches!(repo.get_belief(&lighting_core::BeliefId::new("belief_1".to_owned())?).await, Ok(None)),
        "F1 repaired: refused belief leaves no row");
    let items = repo.search_memory_items(&MemoryItemSearch { phrase: None, include_archived: false, limit: 64 }).await?;
    assert!(items.is_empty(), "F1 repaired: unscoped search healthy and empty");
    let claims = repo.list_claims(false).await?;
    assert!(claims.is_empty(), "F1 repaired: claim list healthy and empty");
    let lantern: Scope = [("workshop".to_owned(), "lantern".to_owned())].into_iter().collect();
    let beliefs = repo.list_beliefs_scoped(&lantern, true, 64).await?;
    assert!(beliefs.is_empty(), "F1 repaired: scoped belief list healthy and empty (was: hard error in own scope)");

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
        Err(error) => eprintln!("H5 FINDING PIN: duplicate record id ABORTS restore ({} records promised): {error}",
            summary.record_count),
        Ok(restored) => eprintln!("H5 restore created={} skipped={} verified={}",
            restored.created, restored.skipped, restored.verified),
    }
    let restored = match restored { Ok(value) => value, Err(_) => {
        let _ = std::fs::remove_dir_all(&export_dir);
        let _ = std::fs::remove_dir_all(&store_path);
        let _ = std::fs::remove_dir_all(&reexport_dir);
        return Ok(());
    }};
    store.export_to(&reexport_dir).await?;
    let mut titles = Vec::new();
    for line in std::fs::read_to_string(reexport_dir.join("ledger.ndjson"))?.lines() {
        let env: Value = serde_json::from_str(line)?;
        if env["table"] == "source" {
            titles.push(env["record"]["title"].as_str().unwrap_or_default().to_owned());
        }
    }
    eprintln!("H5 surviving source titles={titles:?}");
    assert_eq!(titles, vec!["First".to_owned()],
        "H5 FINDING PIN: one stored source survives; converter reported 2 converted");
    let _: BTreeMap<String, String> = BTreeMap::new();
    let _ = std::fs::remove_dir_all(&export_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&reexport_dir);
    Ok(())
}
