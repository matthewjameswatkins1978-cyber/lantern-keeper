//! LK-R3-SCHEMA-GATE: monotone schema-bootstrap stamping and future-store
//! refusal, as agreed with the integration owner before any fix was written.
//!
//! The four tests, named for what each proves:
//! - (a) the full chain records the native maximum (the monotone property);
//! - (b) the CLI subset path records the PARTIAL MAXIMUM its own migrations
//!   applied — 12 here, because epistemic's label is the highest that path
//!   applies — not 10 (the last writer's number) and never 14 (identity never
//!   ran on that path). The number is the reason, not an arbitrary choice;
//! - (c) an existing native store is never regressed by a later,
//!   earlier-numbered path (the gate's original regression);
//! - (d) a store AHEAD of this build is refused with NOTHING MUTATED — the
//!   DDL is asserted absent, not merely an error returned, and the assertion
//!   is on state (table absent, version unchanged), not on error wording,
//!   because a multi-statement cascade can mask a THROW's message.

use std::path::PathBuf;

use lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION;
use lighting_store_surreal::{
    StoreConfig, SurrealAuthorityRepository, SurrealBoundedRepository,
    SurrealBridgeIntentRepository, SurrealEpistemicRepository, SurrealIdentityRepository,
    SurrealLedgerRepository, SurrealMemoryPathRepository, SurrealMemoryRepository,
    SurrealReceiptRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-r3d-schema-gate-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

async fn open_store(label: &str) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let path = scratch(label);
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "r3d_schema_gate".to_owned();
    config.database = "gate".to_owned();
    config.username.clear();
    config.password.clear();
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    Ok(store)
}

/// The subset of migrations the CLI `export`/`restore` paths run, in their
/// call order (apps/lighting/src/main.rs export_data/restore_data).
async fn run_cli_subset(store: &SurrealStore) -> Result<(), Box<dyn std::error::Error>> {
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
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(())
}

/// Every migration the application runs, in serve()'s call order — ending with
/// identity, whose label is this build's native version.
async fn run_full_chain(store: &SurrealStore) -> Result<(), Box<dyn std::error::Error>> {
    run_cli_subset(store).await?;
    SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(())
}

async fn stored_version(store: &SurrealStore) -> Option<i64> {
    store
        .schema_version()
        .await
        .expect("schema version must be readable after initialise_schema")
}

/// (a) The full chain records the maximum it applied: this build's native
/// version. This is the monotone property itself — every migrate stamps its
/// own label after its own DDL, and the record is the max, not the last write.
#[tokio::test]
async fn full_migrate_chain_records_the_native_maximum() -> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("full-chain").await?;
    run_full_chain(&store).await?;
    assert_eq!(
        stored_version(&store).await,
        Some(NATIVE_SCHEMA_VERSION),
        "the full chain must record this build's native version"
    );
    Ok(())
}

/// (b) The CLI subset path records the PARTIAL MAXIMUM its migrations
/// applied — 12, because epistemic's label is the highest that path applies.
/// Not 10 (the last writer's number, the pre-fix regression) and never 14
/// (identity never runs on that path — claiming it would be the false
/// promotion the gate forbids). The value is the reason the test exists.
#[tokio::test]
async fn cli_subset_path_records_partial_max_12_not_last_writer_10()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("cli-subset").await?;
    run_cli_subset(&store).await?;
    assert_eq!(
        stored_version(&store).await,
        Some(12),
        "the CLI path applies epistemic's label 12 and must record that partial \
         maximum, not the last writer's 10 and not the native 14"
    );
    Ok(())
}

/// (c) An existing native store is never regressed by a later path that
/// stamps earlier-numbered labels — the gate's original regression (a full
/// store declaring 10 after an ordinary export), now asserted on the store.
#[tokio::test]
async fn existing_native_store_is_not_regressed_by_the_cli_subset_path()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("no-regress").await?;
    run_full_chain(&store).await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));

    run_cli_subset(&store).await?;
    assert_eq!(
        stored_version(&store).await,
        Some(NATIVE_SCHEMA_VERSION),
        "an earlier-numbered path must never lower a native store's record"
    );
    Ok(())
}

/// (d) A store AHEAD of this build is refused with NOTHING MUTATED: the
/// guard runs before any DDL, the source table is asserted ABSENT afterwards,
/// and the recorded version is asserted unchanged. Assertions are on state,
/// not error wording — a multi-statement cascade can mask the guard's THROW
/// message, and the state is what "nothing mutated" means.
#[tokio::test]
async fn future_version_store_is_refused_with_nothing_mutated()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("future-store").await?;

    // Put the store ahead of this build WITHOUT applying any migration DDL:
    // only the bootstrap record exists, claiming a version this build does not
    // know.
    store
        .query(
            "UPSERT __lighting_schema:bootstrap CONTENT {
                project: 'Lantern Keeper',
                service: 'Lighting',
                schema_version: 99,
                updated_at: time::now()
            }",
        )
        .await?;
    assert_eq!(stored_version(&store).await, Some(99));

    let error = SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("migrating a future-version store must be refused");
    let _ = error; // the refusal itself, not its wording, is the contract

    // Nothing mutated: the version is untouched (the guard stamped nothing),
    // and the migration's DDL never ran — the source table does not exist.
    assert_eq!(
        stored_version(&store).await,
        Some(99),
        "a refused migration must not stamp"
    );
    let mut info = SurrealSourceRepository::new(store.clone())
        .raw_query("INFO FOR DB")
        .await?;
    let tables = info
        .take(0)
        .map(|values: Vec<serde_json::Value>| values)
        .unwrap_or_default();
    let source_defined = tables.first().and_then(|db| {
        db.get("tables")
            .and_then(|tables| tables.as_object())
            .map(|tables| tables.contains_key("source"))
    });
    assert_eq!(
        source_defined,
        Some(false),
        "the migration's DDL must not have run on a refused store (INFO FOR DB lists no source table)"
    );

    // The additive-DDL repositories are gated by the same guard: their
    // CREATE TABLE IF NOT EXISTS must not run on a refused store either.
    SurrealBoundedRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("bounded migrate on a future-version store must be refused");
    lighting_store_surreal::knockknock_store::SurrealJoinRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("join migrate on a future-version store must be refused");
    let mut info = SurrealSourceRepository::new(store.clone())
        .raw_query("INFO FOR DB")
        .await?;
    let tables = info
        .take(0)
        .map(|values: Vec<serde_json::Value>| values)
        .unwrap_or_default();
    let additive_absent = tables.first().and_then(|db| {
        db.get("tables")
            .and_then(|tables| tables.as_object())
            .map(|tables| {
                !tables.contains_key("bounded_receipt") && !tables.contains_key("join_request")
            })
    });
    assert_eq!(
        additive_absent,
        Some(true),
        "neither bounded_receipt nor join_request may exist after a refused migrate"
    );
    Ok(())
}

/// (e) `initialise_schema` is non-destructive: re-running it on a store that
/// already carries a marker must preserve the marker AND the bootstrap
/// metadata (project/service/version). This is the BOOTSTRAP_QUERY erase
/// hole Lucy found — CONTENT replaced the record wholesale and dropped the
/// marker before any monotone stamp could protect it.
#[tokio::test]
async fn re_initialisation_preserves_marker_and_bootstrap_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("preserve").await?;
    run_full_chain(&store).await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));

    store.initialise_schema().await?;
    assert_eq!(
        stored_version(&store).await,
        Some(NATIVE_SCHEMA_VERSION),
        "re-initialisation must not erase the marker"
    );

    let mut response = store
        .query("SELECT project, service, version FROM __lighting_schema:bootstrap")
        .await?;
    let rows = response
        .take(0)
        .map(|values: Vec<serde_json::Value>| values)
        .unwrap_or_default();
    let row = rows.first().expect("bootstrap record must exist");
    assert_eq!(
        row.get("project").and_then(|value| value.as_str()),
        Some("Lantern Keeper"),
        "bootstrap project metadata must survive re-initialisation"
    );
    assert_eq!(
        row.get("service").and_then(|value| value.as_str()),
        Some("Lighting")
    );
    assert_eq!(
        row.get("version"),
        Some(&serde_json::json!(1)),
        "bootstrap version metadata must survive re-initialisation"
    );
    Ok(())
}

/// (d2) The future-version guard runs BEFORE the bootstrap write: a store
/// ahead of this build is refused by `initialise_schema` with the marker AND
/// the metadata byte-unchanged. If BOOTSTRAP had run, project would read
/// "Lantern Keeper" instead of the planted value — that assertion is what
/// proves "no metadata change", not merely "an error was returned".
#[tokio::test]
async fn initialise_schema_refuses_a_future_store_without_touching_it()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("future-init").await?;
    store
        .query(
            "UPSERT __lighting_schema:bootstrap CONTENT {
                project: 'Future Co',
                service: 'FutureSvc',
                version: 7,
                schema_version: 99,
                updated_at: time::now()
            }",
        )
        .await?;
    assert_eq!(stored_version(&store).await, Some(99));

    store
        .initialise_schema()
        .await
        .expect_err("initialise_schema must refuse a future-version store");

    assert_eq!(
        stored_version(&store).await,
        Some(99),
        "a refused initialise must not restamp the marker"
    );
    let mut response = store
        .query("SELECT project, version FROM __lighting_schema:bootstrap")
        .await?;
    let rows = response
        .take(0)
        .map(|values: Vec<serde_json::Value>| values)
        .unwrap_or_default();
    let row = rows.first().expect("bootstrap record must still exist");
    assert_eq!(
        row.get("project").and_then(|value| value.as_str()),
        Some("Future Co"),
        "bootstrap metadata must be untouched by a refused initialise"
    );
    assert_eq!(row.get("version"), Some(&serde_json::json!(7)));
    Ok(())
}

/// (f) A migration whose DDL the server REJECTS must not advance the marker:
/// the statement-level check runs between the DDL and the stamp, so an `Ok`
/// transport carrying a rejected statement fails the migration first. The
/// fixture forces rejection with a UNIQUE index over colliding fingerprints.
#[tokio::test]
async fn failed_migration_ddl_cannot_advance_the_marker() -> Result<(), Box<dyn std::error::Error>>
{
    let store = open_store("failed-ddl").await?;
    assert_eq!(stored_version(&store).await, None, "no marker yet");

    store
        .query(
            "DEFINE TABLE IF NOT EXISTS source SCHEMAFULL;
            DEFINE FIELD IF NOT EXISTS kind ON source TYPE string;
            DEFINE FIELD IF NOT EXISTS title ON source TYPE string;
            DEFINE FIELD IF NOT EXISTS content ON source TYPE string;
            DEFINE FIELD IF NOT EXISTS fingerprint ON source TYPE string;
            DEFINE FIELD IF NOT EXISTS created_at ON source TYPE datetime;
            CREATE source:dupone CONTENT { kind: 'markdown', title: 'alpha', content: 'alpha', fingerprint: 'same-fingerprint', created_at: time::now() };
            CREATE source:duptwo CONTENT { kind: 'markdown', title: 'beta', content: 'beta', fingerprint: 'same-fingerprint', created_at: time::now() };",
        )
        .await?;

    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("a UNIQUE index over colliding fingerprints must be rejected by the server");

    assert_eq!(
        stored_version(&store).await,
        None,
        "a failed migration must not advance the marker"
    );
    Ok(())
}

/// (g) REORDERED and REPEATED migration converge without downgrade AND never
/// label an incomplete schema complete: running identity first records the
/// highest applied label (14), but `canonical_schema_complete()` MUST remain
/// false until every canonical migration has actually run. Every later
/// lower-numbered stamp leaves the marker untouched, and once all canonical
/// migrations finish the schema becomes complete. Re-running bootstrap and
/// earlier migrations afterwards is a clean no-op.
#[tokio::test]
async fn reordered_and_repeated_migration_converge_without_downgrade()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("reordered").await?;

    // Identity (the native maximum) runs FIRST: on a fresh store its stamp
    // records the highest applied label, NOT proof of full canonical schema.
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));
    assert!(
        !store.canonical_schema_complete().await?,
        "direct high-version migration alone must NOT report canonical_schema_complete"
    );
    let missing = store.missing_canonical_tables().await?;
    assert!(
        missing.contains(&"source") && missing.contains(&"memory"),
        "missing canonical tables must name unmigrated core tables, got {missing:?}"
    );

    // Every later, lower-numbered stamp must leave the marker untouched, and
    // the schema stays incomplete until the last missing canonical migration runs.
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    assert_eq!(
        stored_version(&store).await,
        Some(NATIVE_SCHEMA_VERSION),
        "a lower-numbered stamp must not downgrade the marker (reordered run)"
    );
    assert!(
        !store.canonical_schema_complete().await?,
        "partially reordered store must still report incomplete"
    );
    SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    assert!(
        !store.canonical_schema_complete().await?,
        "store missing only `source` must still report incomplete"
    );
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    assert_eq!(
        stored_version(&store).await,
        Some(NATIVE_SCHEMA_VERSION),
        "the marker must hold the maximum through every lower stamp"
    );
    assert!(
        store.canonical_schema_complete().await?,
        "once every canonical migration has run (even out of order), canonical schema is complete"
    );

    // Repeated bootstrap + earlier migration + full chain over the reordered
    // store are clean no-ops — no error, marker unchanged, still complete.
    store.initialise_schema().await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    run_full_chain(&store).await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));
    assert!(store.canonical_schema_complete().await?);
    Ok(())
}

/// (h) The export manifest carries the store's marker version, from the same
/// monotone authority as the stamps (acceptance review: export manifest
/// version regression — previously CLI evidence only).
#[tokio::test]
async fn export_manifest_carries_the_store_marker_version() -> Result<(), Box<dyn std::error::Error>>
{
    let store = open_store("export-manifest").await?;
    run_full_chain(&store).await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));

    let out = scratch("export-manifest-out");
    let _ = std::fs::remove_dir_all(&out);
    store.export_to(&out).await?;
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("manifest.json"))?)?;
    assert_eq!(
        manifest
            .get("schema_version")
            .and_then(|value| value.as_i64()),
        Some(NATIVE_SCHEMA_VERSION),
        "the manifest must carry the store's marker version"
    );
    Ok(())
}

/// (i) Final acceptance delta: identity stamps 14, all canonical tables exist,
/// yet `SurrealSourceRepository::migrate()` fails because duplicate
/// fingerprints block `source_fingerprint` UNIQUE index creation. Table
/// existence alone MUST NOT cause `canonical_schema_complete()` to return true.
#[tokio::test]
async fn failed_unique_index_prevents_canonical_schema_complete()
-> Result<(), Box<dyn std::error::Error>> {
    let store = open_store("failed-index").await?;

    // 1. Identity runs first and stamps NATIVE_SCHEMA_VERSION (14).
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));

    // 2. All other canonical migrations succeed.
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;

    // 3. Pre-create `source` table with duplicate fingerprints so the
    //    `source_fingerprint` UNIQUE index creation MUST fail.
    store
        .query(
            "DEFINE TABLE IF NOT EXISTS source SCHEMAFULL;
             DEFINE FIELD IF NOT EXISTS fingerprint ON source TYPE string;
             CREATE source:dup_a CONTENT { fingerprint: 'dup-fp' };
             CREATE source:dup_b CONTENT { fingerprint: 'dup-fp' };",
        )
        .await?;

    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("source migrate must fail when duplicate fingerprints violate source_fingerprint UNIQUE");

    // All canonical tables exist AND schema_version is 14, yet the required
    // unique index is absent — canonical_schema_complete() MUST be false.
    assert_eq!(stored_version(&store).await, Some(NATIVE_SCHEMA_VERSION));
    assert!(
        store.missing_canonical_tables().await?.is_empty(),
        "all canonical tables exist in this failure scenario"
    );
    assert_eq!(
        store.missing_canonical_indexes().await?,
        vec![("source", "source_fingerprint")],
        "missing_canonical_indexes must pinpoint the failed UNIQUE index"
    );
    assert!(
        !store.canonical_schema_complete().await?,
        "missing required UNIQUE index must prevent canonical_schema_complete from returning true"
    );
    Ok(())
}
