//! Mission 1 evidence: the D1 → native converter.
//!
//! The tests are written around the claim a reviewer actually cares about: *no
//! record is silently discarded, and a converted record still means the same thing
//! after a restore*. Counts alone would not show that, so the round-trip test
//! compares every converted field against what the store gives back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lighting_core::identity::{Access, Caller, IdentityError, authorize};
use lighting_migrate::{
    D1ImportError, Disposition, convert_d1_export, convert_d1_file_to_logical_export,
    parse_d1_export, write_logical_export,
};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
    diff_snapshots,
};
use serde_json::Value;
use uuid::Uuid;

const FIXTURE: &str = "tests/fixtures/d1-export-synthetic.sql";

fn fixture() -> PathBuf {
    // CARGO_MANIFEST_DIR keeps this independent of the working directory.
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-migrate-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "migration".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(path: PathBuf) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path, "converted")).await?;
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

fn family<'a>(
    outcome: &'a lighting_migrate::ConversionOutcome,
    d1_table: &str,
) -> &'a lighting_migrate::FamilyReport {
    outcome
        .report
        .families
        .iter()
        .find(|family| family.d1_table == d1_table)
        .unwrap_or_else(|| panic!("no report entry for {d1_table}"))
}

fn flushes(report: &lighting_migrate::ConversionReport) {
    for family in &report.families {
        eprintln!(
            "{:<24} read {:>3} converted {:>3} refused {:>3} warnings {:?}",
            family.d1_table,
            family.rows_read,
            family.rows_converted,
            family.refused.values().sum::<usize>(),
            family.warnings
        );
    }
}

#[tokio::test]
async fn every_family_is_either_converted_or_named() -> Result<(), Box<dyn std::error::Error>> {
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let parsed = parse_d1_export(&sql)?;
    let outcome = convert_d1_export(&parsed);
    flushes(&outcome.report);

    // Eleven families convert, with every row accounted for.
    for (d1_table, native_table, rows) in [
        ("source", "source", 2),
        ("episode", "episode", 2),
        ("trace", "trace", 1),
        ("correction_idempotency", "correction_idempotency", 2),
        ("access_principal", "access_principal", 1),
        ("access_credential", "access_credential", 1),
        ("access_grant", "access_grant", 1),
    ] {
        let entry = family(&outcome, d1_table);
        assert_eq!(
            entry.disposition,
            Disposition::Converted {
                native_table: native_table.to_owned()
            },
            "{d1_table} must convert into {native_table}"
        );
        assert_eq!(entry.rows_read, rows, "{d1_table} rows read");
        assert_eq!(entry.rows_converted, rows, "{d1_table} rows converted");
        assert!(
            entry.refused.is_empty(),
            "{d1_table} must not refuse a well-formed row: {:?}",
            entry.refused
        );
    }

    // Payload-bearing families whose hosted payload is not native-shaped are refused by
    // name rather than written and then poisoning native reads (Ember F1, found
    // independently against the converter: a converted row hard-errors its whole family).
    // Claims now convert: transform_claim rebuilds the payload under Mimo's decisions and
    // require_decodes validates it against lighting_core::Claim, so a row that survives to
    // here is a row the store can actually decode.
    let claims = family(&outcome, "epistemic_claim");
    assert_eq!(
        claims.rows_converted, claims.rows_read,
        "every well-formed claim row must convert, got refusals {:?}",
        claims.refused
    );

    for (d1_table, reason) in [
        ("belief", "payload_not_native_belief"),
        ("belief_revision", "payload_not_native_belief_revision"),
        ("memory_item", "payload_not_native_memory_item"),
    ] {
        let entry = family(&outcome, d1_table);
        assert_eq!(entry.rows_converted, 0, "{d1_table} must not convert");
        assert_eq!(
            entry.refused.get(reason),
            Some(&entry.rows_read),
            "{d1_table} must refuse every row by name, got {:?}",
            entry.refused
        );
    }

    // Four families have no native home and are named, with counts.
    for (d1_table, rows) in [
        ("remember_idempotency", 1),
        ("mutation_receipt", 1),
        ("access_idempotency", 1),
        ("source_alias", 1),
    ] {
        let entry = family(&outcome, d1_table);
        assert!(
            matches!(entry.disposition, Disposition::Incompatible { .. }),
            "{d1_table} must be declared incompatible, got {:?}",
            entry.disposition
        );
        assert_eq!(entry.rows_read, rows);
        assert_eq!(entry.rows_converted, 0);
    }

    assert!(matches!(
        family(&outcome, "schema_meta").disposition,
        Disposition::Informational { .. }
    ));

    // Accounting must add up: nothing vanished between read and report.
    assert_eq!(outcome.report.rows_read, 23);
    assert_eq!(
        outcome.report.rows_read,
        outcome.report.rows_converted
            + outcome.report.rows_refused
            + outcome.report.rows_incompatible
            + family(&outcome, "schema_meta").rows_read
    );

    // Known fidelity limits are stated, not hidden.
    assert!(
        family(&outcome, "correction_idempotency")
            .warnings
            .contains_key("record_id_derived"),
        "a composite idempotency key is not restore-safe and must be reported as derived"
    );
    // memory_item and belief_revision no longer convert at all (payload guard), so their
    // fidelity warnings are unreachable; the refusal assertions above cover them.
    assert!(
        family(&outcome, "episode")
            .warnings
            .contains_key("dangling_source_reference"),
        "an episode whose source is absent must be reported"
    );
    Ok(())
}

/// Every converted field must survive a restore. Derived fields the store adds are
/// allowed; a converted field that changes or disappears is not.
#[tokio::test]
async fn converted_records_survive_restore_with_semantic_parity()
-> Result<(), Box<dyn std::error::Error>> {
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let export_dir = scratch("export");
    let store_path = scratch("store");
    let reexport_dir = scratch("reexport");

    let (outcome, summary) = write_logical_export(&sql, &export_dir, Some("mission-1")).await?;
    eprintln!(
        "converted {} of {} rows ({} incompatible, {} refused); export hash {}",
        outcome.report.rows_converted,
        outcome.report.rows_read,
        outcome.report.rows_incompatible,
        outcome.report.rows_refused,
        summary.export_hash
    );
    let manifest: Value =
        serde_json::from_str(&tokio::fs::read_to_string(export_dir.join("manifest.json")).await?)?;
    assert_eq!(
        manifest["fenced"].as_bool(),
        Some(true),
        "a conversion is fenced evidence"
    );

    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified, "restore must verify every record id");
    assert_eq!(restored.created, summary.record_count);

    let reexported = store.export_to(&reexport_dir).await?;
    let after = read_records(&reexport_dir).await?;

    let mut compared = 0usize;
    for record in &outcome.records {
        let key = record_key(&record.record);
        let found = after
            .get(&(record.table.clone(), key.clone()))
            .unwrap_or_else(|| panic!("{}:{} disappeared across the restore", record.table, key));
        for (field, expected) in record.record.as_object().unwrap() {
            let actual = found
                .get(field)
                .unwrap_or_else(|| panic!("{}:{} lost field {field}", record.table, key));
            assert!(
                equivalent(field, expected, actual),
                "{}:{} field {field} changed: converted {expected} -> restored {actual}",
                record.table,
                key
            );
            compared += 1;
        }
    }
    eprintln!(
        "compared {compared} converted fields across {} records",
        outcome.records.len()
    );

    // Semantic comparison of the two snapshots must be empty for the converted
    // families: the store added derived fields, but nothing the conversion wrote
    // differs.
    let changes = diff_snapshots(&export_dir, &reexport_dir).await?;
    let changed_records: usize = changes.changed.values().map(Vec::len).sum();
    assert_eq!(
        changed_records, 0,
        "no converted record may change identity or content across a restore: {:?}",
        changes.changed
    );
    assert!(changes.added.is_empty() || changes.added.keys().all(|table| !is_converted(table)));
    assert!(reexported.record_count >= summary.record_count);

    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    let _ = std::fs::remove_dir_all(reexport_dir);
    Ok(())
}

#[tokio::test]
async fn replaying_the_conversion_is_idempotent() -> Result<(), Box<dyn std::error::Error>> {
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let export_dir = scratch("idempotent-export");
    let store_path = scratch("idempotent-store");

    let (_, summary) = write_logical_export(&sql, &export_dir, Some("mission-1")).await?;
    let store = open_store(store_path.clone()).await?;

    let first = store.restore_from(&export_dir).await?;
    assert_eq!(first.created, summary.record_count);
    assert_eq!(first.skipped, 0);

    let second = store.restore_from(&export_dir).await?;
    assert_eq!(second.created, 0, "a replayed import must create nothing");
    assert_eq!(second.skipped, summary.record_count);
    assert!(second.verified);

    // Converting the same input twice must produce the same bytes, which is what
    // makes the replay above safe rather than accidental.
    let again = scratch("idempotent-export-2");
    let (_, repeated) = write_logical_export(&sql, &again, Some("mission-1")).await?;
    assert_eq!(repeated.export_hash, summary.export_hash);

    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(again);
    let _ = std::fs::remove_dir_all(store_path);
    Ok(())
}

#[tokio::test]
async fn invalid_input_is_refused_with_a_line_number() {
    let broken = "INSERT INTO source VALUES ('no-column-list');";
    let error = parse_d1_export(broken).expect_err("positional INSERT must be refused");
    assert!(
        matches!(error, D1ImportError::InsertWithoutColumns { .. }),
        "unexpected error: {error}"
    );

    let unknown = "VACUUM;";
    let error = parse_d1_export(unknown).expect_err("an unmodelled statement must be refused");
    assert!(
        matches!(error, D1ImportError::UnsupportedStatement { line: 1, .. }),
        "unexpected error: {error}"
    );

    let truncated = "INSERT INTO source (id) VALUES ('a'";
    assert!(parse_d1_export(truncated).is_err());
}

#[tokio::test]
async fn schema_mismatch_refuses_the_record_and_names_the_column()
-> Result<(), Box<dyn std::error::Error>> {
    // The claim row loses its dedupe_key: the native schema requires one, so the
    // record must be refused by name rather than converted with a null.
    let sql = "INSERT INTO \"epistemic_claim\" (\"id\",\"payload\",\"created_at\") VALUES \
               ('claim_x','{\"scope\":{\"workshop\":\"lantern\"}}','2026-12-10 09:00:00');";
    let parsed = parse_d1_export(sql)?;
    let outcome = convert_d1_export(&parsed);
    let entry = family(&outcome, "epistemic_claim");
    assert_eq!(entry.rows_converted, 0);
    // With the payload transform in place, a claim row that lacks a field the native
    // struct requires is refused by the transform with the missing field named - it does
    // not fall through to a decode failure, which would tell an operator less.
    assert_eq!(
        entry.refused.get("missing_value"),
        Some(&1),
        "got {:?}",
        entry.refused
    );
    assert!(
        !outcome.is_complete(),
        "a refusal makes the conversion incomplete"
    );
    assert!(outcome.records.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_interrupted_write_is_refused_then_recoverable() -> Result<(), Box<dyn std::error::Error>>
{
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let export_dir = scratch("torn-export");
    let store_path = scratch("torn-store");

    let (_, summary) = write_logical_export(&sql, &export_dir, Some("mission-1")).await?;

    // Simulate a torn write: the manifest promises content the file no longer has.
    let epistemic = export_dir.join("epistemic.ndjson");
    let mut contents = tokio::fs::read_to_string(&epistemic).await?;
    contents.truncate(contents.len() / 2);
    tokio::fs::write(&epistemic, contents).await?;

    let store = open_store(store_path.clone()).await?;
    let error = store
        .restore_from(&export_dir)
        .await
        .expect_err("a torn export must be refused before any write");
    assert!(
        error.to_string().contains("hash mismatch"),
        "refusal must name the hash mismatch, got: {error}"
    );

    // Re-running the conversion repairs the directory and the restore completes.
    let (_, repaired) = write_logical_export(&sql, &export_dir, Some("mission-1")).await?;
    assert_eq!(repaired.export_hash, summary.export_hash);
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);
    assert_eq!(restored.created, summary.record_count);

    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    Ok(())
}

#[tokio::test]
async fn file_conversion_end_to_end_reports_and_writes() -> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("file-export");
    let (outcome, summary) =
        convert_d1_file_to_logical_export(fixture(), &export_dir, None).await?;
    assert!(outcome.report.rows_converted > 0);
    assert!(!summary.export_hash.is_empty());
    assert!(
        export_dir.join("manifest.json").exists(),
        "the converter must write a restorable manifest"
    );
    let _ = std::fs::remove_dir_all(export_dir);
    Ok(())
}

// A migrated enrolment must be usable, not merely present: the credential, its
// principal and its grant all have to land in the tables the live authorization
// path reads, with the record ids the identity store derives.
#[tokio::test]
async fn migrated_enrolment_is_usable_after_restore() -> Result<(), Box<dyn std::error::Error>> {
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let export_dir = scratch("enrolment-export");
    let store_path = scratch("enrolment-store");

    write_logical_export(&sql, &export_dir, Some("mission-2")).await?;
    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(
        restored.verified,
        "the converted enrolment must restore cleanly"
    );

    let identity = SurrealIdentityRepository::new(store.clone());
    let fingerprint = "e".repeat(64);
    let credential = identity
        .credential(&fingerprint)
        .await?
        .expect("the migrated credential must be present");
    assert!(credential.active(), "a migrated credential stays active");
    assert_eq!(credential.principal.to_string(), "matthew");

    let migrated_scope: lighting_core::Scope = [("workshop".to_owned(), "lantern".to_owned())]
        .into_iter()
        .collect();
    let grants = identity.grants_for(&credential.principal).await?;
    assert_eq!(grants.len(), 1, "one migrated grant");
    assert_eq!(grants[0].scope, migrated_scope);
    assert!(grants[0].can_read && grants[0].can_write);

    // The migrated grant authorizes through the same path a live caller uses, and
    // refuses a scope it never granted.
    let caller = Caller {
        principal: credential.principal.clone(),
        credential: fingerprint.clone(),
    };
    authorize(&caller, &grants, &migrated_scope, Access::Write)?;
    let wrong: lighting_core::Scope = [("workshop".to_owned(), "other".to_owned())]
        .into_iter()
        .collect();
    let error = authorize(&caller, &grants, &wrong, Access::Read)
        .expect_err("a migrated grant must not widen to another scope");
    assert!(
        matches!(error, IdentityError::Forbidden { .. }),
        "expected Forbidden, got {error}"
    );

    // And the principal record itself came across, so authentication would resolve
    // rather than failing on a missing principal.
    let principal = identity
        .principal(&credential.principal)
        .await?
        .expect("the migrated principal must be present");
    assert!(principal.active());

    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    Ok(())
}

// --- helpers -------------------------------------------------------------

fn is_converted(table: &str) -> bool {
    matches!(
        table,
        "source"
            | "episode"
            | "epistemic_claim"
            | "belief"
            | "belief_revision"
            | "trace"
            | "memory_item"
            | "correction_idempotency"
    )
}

fn record_key(record: &Value) -> String {
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .expect("converted record carries an id");
    let (_, key) = id.split_once(':').expect("record id is table:key");
    key.trim_matches('`').to_owned()
}

async fn read_records(
    directory: &Path,
) -> Result<BTreeMap<(String, String), Value>, Box<dyn std::error::Error>> {
    let mut records = BTreeMap::new();
    for file in [
        "ledger.ndjson",
        "projects.ndjson",
        "relations.ndjson",
        "epistemic.ndjson",
        "memories.ndjson",
    ] {
        let path = directory.join(file);
        let Ok(text) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let envelope: Value = serde_json::from_str(line)?;
            let table = envelope["table"].as_str().unwrap_or_default().to_owned();
            let record = envelope["record"].clone();
            records.insert((table, record_key(&record)), record);
        }
    }
    Ok(records)
}

/// Datetime fields legitimately differ in textual form after a store round trip,
/// so compare them as instants. Everything else must be exactly equal.
fn equivalent(field: &str, expected: &Value, actual: &Value) -> bool {
    if field == "id" {
        // A record id may come back with its key quoted; the key, not the
        // quoting, is what must survive.
        let normalise = |value: &Value| value.as_str().unwrap_or_default().replace('`', "");
        return normalise(expected) == normalise(actual);
    }
    let datetime = matches!(
        field,
        "created_at" | "updated_at" | "known_at" | "recorded_at" | "observed_at"
    );
    if datetime && let (Some(expected), Some(actual)) = (expected.as_str(), actual.as_str()) {
        let reparse = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|value| value.to_utc())
        };
        if let (Some(expected), Some(actual)) = (reparse(expected), reparse(actual)) {
            return expected == actual;
        }
    }
    expected == actual
}
