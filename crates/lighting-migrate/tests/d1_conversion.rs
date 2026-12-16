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
    parse_d1_export, semantic_canonical_hash, write_logical_export,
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

#[test]
fn hosted_notes_preserve_exact_scope_and_replay_without_inventing_holders() {
    let scope = lighting_core::Scope::from([("project".to_owned(), "fictional".to_owned())]);
    let scope_hash = lighting_core::scope_hash(&scope);
    let principal = "fixture-agent";
    let caller_key = "note-1";
    let key = lighting_store_d1::idempotency_composite_key(principal, &scope_hash, caller_key);
    let body = "A fictional note: O'Brien\r\n雪";
    let content_hash = lantern_mcp_core::sha256_hex(body);
    let source_id = &content_hash[..32];
    let envelope = lighting_store_d1::WRITE_ENVELOPE_VERSION;
    let payload_hash = lantern_mcp_core::remember_payload_hash(envelope, &key, &content_hash);
    let memory_id = lantern_mcp_core::deterministic_id("memory", &key, &payload_hash);
    let receipt_id = lantern_mcp_core::deterministic_id("receipt", &key, &payload_hash);
    let at = "2026-12-14T00:00:00.000000000Z";
    let result = serde_json::json!({
        "receipt_id": receipt_id, "source_id": source_id, "memory_id": memory_id,
        "envelope_version": envelope, "accepted_at": at, "scope_hash": scope_hash, "replayed": false,
    }).to_string();
    let sql_body = body.replace('\'', "''");
    let source_and_notes = format!(
        "INSERT INTO source (id,kind,title,content,fingerprint,created_at) VALUES ('{source_id}','note','fixture','{sql_body}','{content_hash}','{at}');
        INSERT INTO memory_item (id,scope_hash,content,kind,salience,archived,payload,created_at,source_id,actor) VALUES
        ('{memory_id}','{scope_hash}','{sql_body}','note',0,0,'{sql_body}','{at}','{source_id}','{principal}'),
        ('seed-fixture','{scope_hash}','{sql_body}','note',0,0,'{sql_body}','{at}','{source_id}','import:hosted-seed-sql-v1');"
    );
    let replay_sql = format!(
        "INSERT INTO remember_idempotency (key,principal,scope_hash,idempotency_key,payload_hash,result_json,created_at)
         VALUES ('{key}','{principal}','{scope_hash}','{caller_key}','{payload_hash}','{result}','{at}');"
    );
    let source_alias_sql = format!(
        "INSERT INTO source_alias (scope_hash,alias_norm,source_id,created_at) VALUES ('{scope_hash}','fictional alias','{source_id}','{at}');"
    );
    let input = format!("{source_and_notes}\n{replay_sql}\n{source_alias_sql}");
    let outcome = convert_d1_export(&parse_d1_export(&input).unwrap());
    assert!(outcome.is_complete(), "{:?}", outcome.report);
    for (record_id, actor) in [
        (format!("hosted_note:{memory_id}"), principal),
        (
            "hosted_note:`seed-fixture`".to_owned(),
            "import:hosted-seed-sql-v1",
        ),
    ] {
        let note = outcome
            .records
            .iter()
            .find(|r| r.record["id"] == record_id)
            .unwrap();
        assert_eq!(note.record["content"], body);
        assert_eq!(note.record["payload"], body);
        assert_eq!(note.record["scope_hash"], scope_hash);
        assert_eq!(note.record["source_id"], source_id);
        assert_eq!(note.record["actor"], actor);
        assert!(note.record.get("holder_actor_id").is_none());
    }
    let replay = outcome
        .records
        .iter()
        .find(|r| r.table == "hosted_remember_replay")
        .unwrap();
    assert_eq!(replay.record["key"], key);
    assert_eq!(replay.record["payload_hash"], payload_hash);
    assert_eq!(replay.record["result_json"], result);

    let bad_replay = replay_sql.replace(&payload_hash, &"0".repeat(64));
    let refused =
        convert_d1_export(&parse_d1_export(&format!("{source_and_notes}\n{bad_replay}")).unwrap());
    assert!(!refused.is_complete());
    assert_eq!(family(&refused, "remember_idempotency").rows_archived, 1);
    assert!(
        refused
            .records
            .iter()
            .all(|r| r.table != "hosted_remember_replay")
    );

    let bogus_scope = input.replace(&scope_hash, "unbound");
    let refused = convert_d1_export(&parse_d1_export(&bogus_scope).unwrap());
    assert_eq!(
        family(&refused, "memory_item").refused["noncanonical_hosted_scope_hash"],
        2
    );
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

    // belief_revision is archived rather than asserted as native history: BeliefRevision
    // requires trace_id and transition_type that the hosted row does not carry, and
    // synthesising either would fabricate provenance.
    let revisions = family(&outcome, "belief_revision");
    assert_eq!(revisions.rows_converted, 0);
    assert!(
        matches!(revisions.disposition, Disposition::Archived { .. }),
        "belief_revision must be archived, got {:?}",
        revisions.disposition
    );

    assert_eq!(revisions.rows_archived, 2);
    let legacy_receipt = family(&outcome, "mutation_receipt");
    assert!(matches!(
        legacy_receipt.disposition,
        Disposition::Archived { .. }
    ));
    assert_eq!(legacy_receipt.rows_archived, 1);
    let unprovable_replay = family(&outcome, "remember_idempotency");
    assert_eq!(unprovable_replay.rows_archived, 1);
    assert_eq!(
        unprovable_replay.refused["noncanonical_hosted_scope_hash"],
        1
    );
    let access_idem = family(&outcome, "access_idempotency");
    assert!(
        matches!(access_idem.disposition, Disposition::Incompatible { .. }),
        "access_idempotency must be declared incompatible, got {:?}",
        access_idem.disposition
    );
    assert_eq!(access_idem.rows_read, 1);
    assert_eq!(access_idem.rows_converted, 0);

    let alias_entry = family(&outcome, "source_alias");
    assert_eq!(
        alias_entry.disposition,
        Disposition::Converted {
            native_table: "hosted_source_alias".to_owned()
        }
    );
    assert_eq!(alias_entry.rows_read, 1);
    assert_eq!(alias_entry.rows_converted, 0);
    assert_eq!(alias_entry.rows_archived, 1);
    assert_eq!(alias_entry.refused["noncanonical_hosted_scope_hash"], 1);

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
            + revisions.rows_archived
            + legacy_receipt.rows_archived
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
    // LK-CUTOVER-MIGRATION-DELTA-001 preservation rule: a refused claim/belief row
    // is also carried verbatim as hosted_history evidence - counted archived and
    // refused, never dropped, never converted.
    assert_eq!(entry.rows_archived, 1);
    assert!(outcome.records.iter().any(|r| r.table == "hosted_history"
        && r.record["family"] == "epistemic_claim"
        && r.record["source_row"]["id"] == "claim_x"));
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

#[tokio::test]
async fn native_unmapped_claim_packed_graph_relation_and_active_belief_convert_verbatim()
-> Result<(), Box<dyn std::error::Error>> {
    let claim_payload = serde_json::json!({
        "id": "claim-native-unmapped-1",
        "episode_id": null,
        "source_id": "src-1",
        "evidence_span": null,
        "subject_key": "legacy:note.md",
        "predicate_key": null,
        "predicate_candidate": "rule",
        "predicate_status": "unmapped",
        "value": "Never store secrets.",
        "scope": {},
        "scope_hash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "polarity": true,
        "originator_actor_id": "basic-memory",
        "speaker_actor_id": "basic-memory",
        "transmitter_actor_id": "basic-memory",
        "holder_actor_id": "legacy:shared",
        "stance": "unobserved",
        "framing_path": [],
        "confidence": 0.35,
        "known_at": "2026-11-26T21:56:43.647894700Z",
        "valid_from": null,
        "valid_to": null,
        "extractor": "basic-memory-import",
        "extractor_version": "1",
        "created_at": "2026-11-26T21:56:43.647894700Z",
        "dedupe_key": "legacy:note.md||e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855|Never store secrets."
    })
    .to_string()
    .replace('\'', "''");

    let relation_payload = serde_json::json!({
        "id": "rel-native-packed-1",
        "in_id": "src-1",
        "out_id": "basic-memory:Target",
        "relation_type": "replaces",
        "origin": "basic-memory-cloud",
        "confidence": 1.0,
        "resolved": false,
        "created_at": "2026-11-26T21:54:41.496553600Z",
        "dedupe_key": "src-1|replaces|basic-memory:Target"
    })
    .to_string()
    .replace('\'', "''");

    let bad_claim_payload = serde_json::json!({
        "id": "claim-bad-status",
        "episode_id": null,
        "source_id": null,
        "evidence_span": null,
        "subject_key": "subj-a",
        "predicate_key": null,
        "predicate_candidate": "rule",
        "predicate_status": "unmapped",
        "value": "val",
        "scope": {},
        "scope_hash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "polarity": true,
        "originator_actor_id": "basic-memory",
        "speaker_actor_id": "basic-memory",
        "transmitter_actor_id": null,
        "holder_actor_id": null,
        "stance": "unobserved",
        "framing_path": [],
        "confidence": 0.5,
        "known_at": "2026-11-26T21:56:43Z",
        "valid_from": null,
        "valid_to": null,
        "extractor": "basic-memory-import",
        "extractor_version": "1",
        "created_at": "2026-11-26T21:56:43Z",
        "dedupe_key": "d-bad"
    })
    .to_string()
    .replace('\'', "''");

    let active_belief_payload = serde_json::json!({
        "id": "belief-native-active-1",
        "holder_key": "matthew",
        "subject_key": "workshop.topic",
        "predicate_key": "preference",
        "current_value": "uses earth",
        "scope": {"project": "workshop"},
        "scope_hash": "6e472aac89ab96515920db03a1991f6bcd5f7051d41c25ae9fb1e619d0c538e2",
        "state": "active",
        "confidence": 0.9,
        "trust_class": "migrated_canonical",
        "known_from": "2026-11-25T00:00:00Z",
        "known_to": null,
        "valid_from": null,
        "valid_to": null,
        "stale": false,
        "stale_since": null,
        "stale_reason": null,
        "dependency_generation": 0,
        "created_at": "2026-11-25T00:00:00Z",
        "updated_at": "2026-11-25T00:00:00Z"
    })
    .to_string()
    .replace('\'', "''");

    let sql = format!(
        "INSERT INTO epistemic_claim (id,scope_hash,subject_key,predicate_key,predicate_candidate,predicate_status,value,polarity,speaker_actor_id,holder_actor_id,dedupe_key,episode_id,source_id,payload,known_at,created_at) VALUES \
         ('claim-native-unmapped-1','e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855','legacy:note.md',NULL,'rule','unmapped','Never store secrets.',1,'basic-memory','legacy:shared','d1',NULL,'src-1','{claim_payload}','2026-11-26T21:56:43.647894700Z','2026-11-26T21:56:43.647894700Z'),\
         ('rel-native-packed-1','e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855','src-1','replaces',NULL,'resolved','basic-memory:Target',1,NULL,NULL,'rel-k',NULL,NULL,'{relation_payload}','2026-11-26T21:54:41.496553600Z','2026-11-26T21:54:41.496553600Z'),\
         ('claim-bad-status','e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855','subj-a',NULL,'rule','resolved','val',1,'basic-memory',NULL,'d-bad',NULL,NULL,'{bad_claim_payload}','2026-11-26T21:56:43Z','2026-11-26T21:56:43Z');\n\
         INSERT INTO belief (id,scope_hash,scope,holder_key,subject_key,predicate_key,current_value,state,stale,stale_since,stale_reason,dependency_generation,updated_at,payload) VALUES \
         ('belief-native-active-1','6e472aac89ab96515920db03a1991f6bcd5f7051d41c25ae9fb1e619d0c538e2','{{\"project\":\"workshop\"}}','matthew','workshop.topic','preference','uses earth','Active',0,NULL,NULL,0,'2026-11-25T00:00:00Z','{active_belief_payload}');"
    );

    let export = lighting_migrate::parse_d1_export(&sql)?;
    let outcome = lighting_migrate::convert_d1_export(&export);

    let claims = family(&outcome, "epistemic_claim");
    assert_eq!(claims.rows_read, 3);
    assert_eq!(claims.rows_converted, 2, "{claims:?}");
    assert_eq!(claims.refused.get("status_key_disagreement"), Some(&1));
    assert_eq!(claims.warnings.get("routed_to_memory_relation"), Some(&1));

    let beliefs = family(&outcome, "belief");
    assert_eq!(beliefs.rows_read, 1);
    assert_eq!(beliefs.rows_converted, 1, "{beliefs:?}");

    assert!(outcome.records.iter().any(|r| r.table == "epistemic_claim"
        && r.record["id"] == "epistemic_claim:`claim-native-unmapped-1`"));
    assert!(outcome.records.iter().any(|r| r.table == "memory_relation"
        && r.record["id"] == "memory_relation:`rel-native-packed-1`"));
    assert!(
        outcome
            .records
            .iter()
            .any(|r| r.table == "belief" && r.record["id"] == "belief:`belief-native-active-1`")
    );

    // Restore into SurrealDB to prove native readability of both Claim and GraphRelation.
    let dir = std::env::temp_dir().join(format!(
        "lk-mig-claim-rel-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let export_dir = dir.join("export");
    lighting_migrate::write_logical_export(&sql, &export_dir, None).await?;
    let mut cfg = lighting_store_surreal::StoreConfig::from_env();
    cfg.storage = "embedded-surrealkv".to_owned();
    cfg.auth_level = "root".to_owned();
    cfg.path = dir.join("kv");
    cfg.namespace = "test_mig".to_owned();
    cfg.database = "test_mig".to_owned();
    let store = lighting_store_surreal::SurrealStore::connect(&cfg).await?;
    store.initialise_schema().await?;
    let summary = store.restore_from(&export_dir).await?;
    // 3 native records + the status-disagreeing claim preserved verbatim as
    // hosted_history (migration-delta preservation rule; still counted refused).
    assert_eq!(summary.created, 4);
    assert!(summary.verified);

    let repo = lighting_store_surreal::SurrealEpistemicRepository::new(store.clone());
    let relations = lighting_core::EpistemicRepository::list_relations(&repo).await?;
    assert_eq!(relations.len(), 1);
    assert_eq!(relations[0].id.as_str(), "rel-native-packed-1");
    assert_eq!(relations[0].relation_type, "replaces");
    store.shutdown().await?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn wrangler_replace_literals_and_trigger_body_parse_losslessly() {
    // Actual Wrangler shapes, synthetic content only: replace(...,'\n',char(10))
    // nested with char(13), a doubled quote and Unicode inside the literal, raw
    // CRLF inside a plain literal, and a CREATE TRIGGER whose body contains ';'
    // inside both a statement and a string literal.
    let sql = "CREATE TRIGGER belief_cas_expected AFTER UPDATE ON belief BEGIN SELECT RAISE(ABORT, 'revision;conflict'); END;\r\n\
INSERT INTO source (id,kind,title,content,fingerprint,created_at) VALUES \
('s-replace','note','t; x', replace(replace('a\\nb\\r\\nO''Brien \u{96ea}','\\n',char(10)),'\\r',char(13)),'fp1','2026-12-16 03:04:05'),\
('s-raw','note','raw','x\r\ny','fp2','2026-12-16T03:04:05Z');\r\n";
    let export = parse_d1_export(sql).expect("wrangler-shaped export parses");
    assert_eq!(
        export.ignored_statements, 1,
        "trigger consumed as one statement"
    );
    let rows = export.rows("source");
    assert_eq!(rows.len(), 2);
    let content = match &rows[0].values["content"] {
        lighting_migrate::D1Value::Text(value) => value.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    assert_eq!(content, "a\nb\r\nO'Brien \u{96ea}");
    let raw = match &rows[1].values["content"] {
        lighting_migrate::D1Value::Text(value) => value.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    assert_eq!(
        raw, "x\r\ny",
        "raw CRLF inside a literal is preserved byte-exactly"
    );
}

#[test]
fn capitalised_and_synonym_vocabularies_convert_and_unknown_trust_stays_unknown() {
    let esc = |value: &serde_json::Value| value.to_string().replace('\'', "''");
    let belief1_payload = esc(&serde_json::json!({
        "scope": {"project": "workshop"}, "confidence": 0.9, "trust_class": "migrated_canonical"
    }));
    let belief2_payload = esc(&serde_json::json!({
        "scope": {"project": "workshop"}, "confidence": "high", "trust_class": "hosted-legacy"
    }));
    let claim_payload = |status_note: &str| {
        esc(&serde_json::json!({
            "subject": "subj", "scope": {}, "confidence": 0.5,
            "originator_actor_id": "speaker1", "note": status_note
        }))
    };
    let sql = format!(
        "INSERT INTO belief (id,scope_hash,scope,holder_key,subject_key,predicate_key,current_value,state,stale,stale_since,stale_reason,dependency_generation,updated_at,payload) VALUES \
         ('b-cap','h','{{\"project\":\"workshop\"}}','matthew','workshop.topic','preference','uses earth','Active',0,NULL,NULL,0,'2026-12-16 03:04:05','{belief1_payload}'),\
         ('b-unknown-trust','h','{{\"project\":\"workshop\"}}','matthew','workshop.other','preference','uses moons','sound',0,NULL,NULL,0,'2026-12-16T04:05:06+00:00','{belief2_payload}');\n\
         INSERT INTO epistemic_claim (id,subject_key,predicate_key,predicate_candidate,predicate_status,value,polarity,speaker_actor_id,dedupe_key,known_at,created_at,payload) VALUES \
         ('c-resolved','subj','prefers',NULL,'Resolved','tea',1,'speaker1','dk-resolved','2026-12-16 03:04:05','2026-12-16 03:04:05','{p1}'),\
         ('c-unmapped','subj',NULL,'rule','Unmapped','coffee',1,'speaker1','dk-unmapped','2026-12-16T03:04:05Z','2026-12-16T03:04:05Z','{p2}'),\
         ('c-candidate','subj',NULL,'rule','Candidate','water',1,'speaker1','dk-candidate','2026-12-16T03:04:05+00:00','2026-12-16T03:04:05+00:00','{p3}');",
        p1 = claim_payload("resolved"),
        p2 = claim_payload("unmapped"),
        p3 = claim_payload("candidate"),
    );
    let export = parse_d1_export(&sql).expect("synthetic export parses");
    let outcome = convert_d1_export(&export);

    let beliefs = family(&outcome, "belief");
    assert_eq!(beliefs.rows_converted, 2, "{beliefs:?}");
    assert_eq!(beliefs.refused.values().sum::<usize>(), 0, "{beliefs:?}");
    let decoded = |id: &str| -> Value {
        let record = outcome
            .records
            .iter()
            .find(|r| r.table == "belief" && r.record["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("belief {id} converted"));
        serde_json::from_str(record.record["payload"].as_str().expect("payload string"))
            .expect("converted belief payload decodes")
    };
    assert_eq!(decoded("belief:`b-cap`")["state"], "active");
    let unknown = decoded("belief:`b-unknown-trust`");
    assert_eq!(
        unknown["trust_class"], "unknown",
        "unknown trust is never upgraded"
    );
    assert_eq!(unknown["confidence"], 0.5);

    let claims = family(&outcome, "epistemic_claim");
    assert_eq!(claims.rows_converted, 3, "{claims:?}");
    assert_eq!(claims.refused.values().sum::<usize>(), 0, "{claims:?}");
    let claim_status = |id: &str| -> String {
        let record = outcome
            .records
            .iter()
            .find(|r| r.table == "epistemic_claim" && r.record["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("claim {id} converted"));
        let payload: Value =
            serde_json::from_str(record.record["payload"].as_str().expect("payload string"))
                .unwrap();
        payload["predicate_status"]
            .as_str()
            .expect("status")
            .to_owned()
    };
    assert_eq!(claim_status("epistemic_claim:`c-resolved`"), "resolved");
    assert_eq!(claim_status("epistemic_claim:`c-unmapped`"), "unmapped");
    assert_eq!(claim_status("epistemic_claim:`c-candidate`"), "candidate");
}

#[test]
fn unconvertible_belief_is_preserved_verbatim_not_dropped() {
    // Scope values the native string->string Scope cannot carry: the row must
    // survive whole as hosted evidence, counted, never silently dropped.
    let payload = serde_json::json!({
        "scope": {"project": 123}, "confidence": 0.5, "trust_class": "migrated_canonical"
    })
    .to_string()
    .replace('\'', "''");
    let sql = format!(
        "INSERT INTO belief (id,scope_hash,scope,holder_key,subject_key,predicate_key,current_value,state,stale,dependency_generation,updated_at,payload) VALUES \
         ('b-scope','h','{{\"project\":123}}','matthew','workshop.topic','preference','uses earth','sound',0,0,'2026-12-16T03:04:05Z','{payload}');"
    );
    let export = parse_d1_export(&sql).expect("synthetic export parses");
    let outcome = convert_d1_export(&export);
    let beliefs = family(&outcome, "belief");
    assert_eq!(beliefs.rows_read, 1);
    assert_eq!(beliefs.rows_converted, 0, "{beliefs:?}");
    assert_eq!(beliefs.rows_archived, 1, "preserved verbatim: {beliefs:?}");
    assert_eq!(
        beliefs.refused.get("belief_scope_unrepresentable"),
        Some(&1),
        "{beliefs:?}"
    );
    assert!(outcome.records.iter().any(|r| r.table == "hosted_history"
        && r.record["family"] == "belief"
        && r.record["source_row"]["id"] == "b-scope"
        && r.record["source_row"]["current_value"] == "uses earth"));
}

#[test]
fn semantic_canonical_hash_ignores_order_and_utc_encoding_not_material_differences() {
    let record = |table: &str, value: Value| lighting_store_surreal::LogicalRecord {
        table: table.to_owned(),
        record: value,
    };
    let a = vec![
        record(
            "belief",
            serde_json::json!({
                "id": "b1",
                "updated_at": "2026-12-16T03:04:05+00:00",
                "payload": "{\"known_at\":\"2026-12-16T03:04:05.000+00:00\",\"x\":1}",
                "confidence": 1.0
            }),
        ),
        record(
            "source",
            serde_json::json!({"id": "s1", "created_at": "2026-12-16 03:04:05"}),
        ),
    ];
    // Same instants in Z form, payload keys reordered, space-form timestamp in
    // SQLite form, integer 1 for 1.0, and record order permuted.
    let b = vec![
        record(
            "source",
            serde_json::json!({"id": "s1", "created_at": "2026-12-16T03:04:05Z"}),
        ),
        record(
            "belief",
            serde_json::json!({
                "confidence": 1,
                "payload": "{\"x\":1,\"known_at\":\"2026-12-16T03:04:05Z\"}",
                "updated_at": "2026-12-16T03:04:05Z",
                "id": "b1"
            }),
        ),
    ];
    assert_eq!(semantic_canonical_hash(&a), semantic_canonical_hash(&b));

    let mut material = a.clone();
    material[0].record["confidence"] = serde_json::json!(0.5);
    assert_ne!(
        semantic_canonical_hash(&a),
        semantic_canonical_hash(&material)
    );

    let mut instant = a.clone();
    instant[0].record["updated_at"] = serde_json::json!("2026-12-16T03:04:06+00:00");
    assert_ne!(
        semantic_canonical_hash(&a),
        semantic_canonical_hash(&instant)
    );

    let mut missing = a.clone();
    missing[0]
        .record
        .as_object_mut()
        .expect("object")
        .remove("confidence");
    assert_ne!(
        semantic_canonical_hash(&a),
        semantic_canonical_hash(&missing)
    );
}

#[test]
fn ddl_comments_with_apostrophes_and_semicolons_do_not_swallow_inserts() {
    // Regression (Mimo rerun at b4ce2c4): an apostrophe inside a -- comment in
    // real DDL opened a fake string in consume_statement and swallowed every
    // following access_* INSERT (4065 rows read instead of 4088).
    let sql = "-- request's unique receipt; seeded prose\n\
CREATE TABLE access_principal (id TEXT);\n\
/* don't; break */\n\
CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT RAISE(ABORT, 'x;y'); END;\n\
INSERT INTO access_principal (id) VALUES ('p1'), ('p2');\n";
    let export = parse_d1_export(sql).expect("comment-bearing DDL parses");
    assert_eq!(export.ignored_statements, 2, "table + trigger consumed");
    assert_eq!(export.row_count("access_principal"), 2);
}

#[test]
fn hosted_claim_payload_hardening_keeps_native_decodeability() {
    // Non-number confidence, unknown stance and a non-string scope entry must
    // not sink the row to payload_not_native_*: confidence falls back to the
    // documented 0.5, stance to unobserved, scope keeps its string entries
    // (the same entries scope_hash is computed from).
    let payload = serde_json::json!({
        "subject": "subj", "scope": {"project": "workshop", "rank": 3},
        "confidence": "high", "stance": "bogus", "originator_actor_id": "speaker1"
    })
    .to_string()
    .replace('\'', "''");
    let sql = format!(
        "INSERT INTO epistemic_claim (id,subject_key,predicate_key,predicate_candidate,predicate_status,value,polarity,speaker_actor_id,dedupe_key,known_at,created_at,payload) VALUES \
         ('c-hardened','subj',NULL,'rule','proposed','tea',1,'speaker1','dk-hardened','2026-12-16 03:04:05','2026-12-16 03:04:05','{payload}');"
    );
    let export = parse_d1_export(&sql).expect("synthetic export parses");
    let outcome = convert_d1_export(&export);
    let claims = family(&outcome, "epistemic_claim");
    assert_eq!(claims.rows_converted, 1, "{claims:?}");
    let record = outcome
        .records
        .iter()
        .find(|r| r.table == "epistemic_claim")
        .expect("claim converted");
    let decoded: Value =
        serde_json::from_str(record.record["payload"].as_str().expect("payload string")).unwrap();
    assert_eq!(decoded["confidence"], 0.5);
    assert_eq!(decoded["stance"], "unobserved");
    assert_eq!(decoded["scope"], serde_json::json!({"project": "workshop"}));
}
