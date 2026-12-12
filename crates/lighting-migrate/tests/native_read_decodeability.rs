//! The test my parity test should have been: do NATIVE READ PATHS survive a conversion?
//!
//! The original parity test compared exported NDJSON artefacts to each other. A converted
//! row can round-trip through an export perfectly and still be undecodable by the store —
//! Ember proved that by running the reads: `search_memory_items` died with
//! `missing field id`, `list_claims` with the same, and a converted belief hard-errored
//! the scoped belief read for its whole scope.
//!
//! So this test restores a converted export and then *reads*, which is the layer that
//! actually decides whether migrating data was worth anything.
//!
//! Today the answer is: the payload-bearing families are refused at conversion, so the
//! store holds none of them and every read succeeds returning nothing. That is the
//! fail-closed outcome — refusing rows is honest, poisoning reads is not. When the
//! hosted→native payload transform lands, this test flips from "reads succeed and return
//! nothing" to "reads succeed and return the migrated records", and either way it fails
//! loudly if a read errors.

use std::path::{Path, PathBuf};

use lighting_core::{EpistemicRepository, MemoryItemSearch};
use lighting_core::{MemoryRepository, MemorySearchQuery};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

const FIXTURE: &str = "tests/fixtures/d1-export-synthetic.sql";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-decode-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "decodeability".to_owned();
    config.database = "converted".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(path: PathBuf) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path)).await?;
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
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

#[tokio::test]
async fn native_reads_survive_a_conversion() -> Result<(), Box<dyn std::error::Error>> {
    let sql = tokio::fs::read_to_string(fixture()).await?;
    let export_dir = scratch("export");
    let store_path = scratch("store");

    let (outcome, summary) =
        lighting_migrate::write_logical_export(&sql, &export_dir, Some("decodeability")).await?;
    eprintln!(
        "converted {} of {} rows; refused {}; incompatible {}",
        outcome.report.rows_converted,
        outcome.report.rows_read,
        outcome.report.rows_refused,
        outcome.report.rows_incompatible
    );

    let store = open_store(store_path.clone()).await?;
    let restored = store.restore_from(&export_dir).await?;
    assert!(restored.verified);

    let epistemic = SurrealEpistemicRepository::new(store.clone());

    // The exact reads Ember used to break the previous revision. Each must succeed; the
    // content may be empty while the payload families are refused, but an Err here means
    // a converted row poisoned the read path again.
    let claims = epistemic
        .list_claims(false)
        .await
        .map_err(|error| format!("list_claims must not fail after a restore: {error}"))?;
    let beliefs = epistemic
        .list_beliefs(true)
        .await
        .map_err(|error| format!("list_beliefs must not fail after a restore: {error}"))?;
    let items = epistemic
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: true,
            limit: 50,
        })
        .await
        .map_err(|error| format!("search_memory_items must not fail after a restore: {error}"))?;

    eprintln!(
        "native reads after restore: {} claims, {} beliefs, {} memory items",
        claims.len(),
        beliefs.len(),
        items.len()
    );

    // Claims convert now, so a native read must RETURN them — this is the flip from
    // "reads succeed and return nothing" to "reads succeed and return the migrated set"
    // that the whole transform was for.
    // Claims and beliefs convert now, so native reads must RETURN them — this is the flip
    // from "reads succeed and return nothing" to "reads succeed and return the migrated set"
    // that the transform exists for.
    assert!(
        !claims.is_empty(),
        "converted claims must be readable through list_claims, not merely present on disk"
    );
    assert!(
        !beliefs.is_empty(),
        "converted beliefs must be readable through list_beliefs, not merely present on disk"
    );
    // Memory items convert too, so the unscoped search that Ember proved was fatal must
    // now return them.
    assert!(
        !items.is_empty(),
        "converted memory items must be readable through search_memory_items"
    );
    // MemoryItem has no trust_class and no extractor, so the converter-derived dedupe_key is
    // the only honest provenance marker for this family. Assert it exists rather than leaving
    // the marker to be inferred from a code comment.
    for item in &items {
        assert!(
            item.dedupe_key.starts_with("d1:"),
            "a migrated memory item must be identifiable as migrated via its dedupe_key, got {:?}",
            item.dedupe_key
        );
    }

    // A converted family must still decode through its own read path, so this test also
    // proves the conversion is not vacuously empty everywhere.
    let idempotency = epistemic
        .get_correction_idempotency("matthew|sh_alpha|call-1")
        .await
        .map_err(|error| format!("correction idempotency must decode: {error}"))?;
    assert!(
        idempotency.is_some(),
        "a converted correction_idempotency row must be readable by its own path"
    );

    // And the Living Memory lane, which converts, must be readable too.
    let memories = SurrealMemoryRepository::new(store.clone())
        .search(&MemorySearchQuery {
            phrase: None,
            include_inactive: true,
            ..MemorySearchQuery::default()
        })
        .await
        .map_err(|error| format!("memory search must not fail after a restore: {error}"))?;
    eprintln!("memory lane reads {} records", memories.len());

    let _ = store.shutdown().await;
    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    let _ = summary;
    Ok(())
}
