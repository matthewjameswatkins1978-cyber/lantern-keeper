//! Recovery coverage for the engine-independent Lantern export.

use std::path::PathBuf;

use chrono::Utc;
use lighting_core::{
    CorrectionIdempotencyRecord, EpistemicRepository, Memory, MemoryKind, MemoryRepository,
    NewMemory,
};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealLedgerRepository, SurrealMemoryPathRepository,
    SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "export_restore".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn initialise_store(store: &SurrealStore) -> Result<(), Box<dyn std::error::Error>> {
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
    Ok(())
}

#[tokio::test]
async fn export_restore_replay_preserves_logical_count() -> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("export-source");
    let export_path = test_path("export");
    let restore_path = test_path("restore");

    let source_store =
        SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    initialise_store(&source_store).await?;
    let repository = SurrealMemoryRepository::new(source_store.clone());
    repository
        .store(Memory::new(NewMemory {
            content: "restore proof memory".to_owned(),
            kind: MemoryKind::Fact,
            project_id: None,
            confidence: 0.9,
            importance: 0.8,
            recorded_at: Utc::now(),
            known_at: Utc::now(),
            observed_at: None,
            valid_from: Utc::now(),
            valid_until: None,
            derived_from: vec!["source:restore-proof".to_owned()],
            updates: Vec::new(),
            extends: Vec::new(),
            supersedes: Vec::new(),
            contradicts: Vec::new(),
            supports: Vec::new(),
            agent: "restore-test".to_owned(),
        })?)
        .await?;
    let original = source_store.export_to(&export_path).await?;
    assert_eq!(original.record_count, 1);

    let restore_store =
        SurrealStore::connect(&embedded_config(restore_path.clone(), "restored")).await?;
    initialise_store(&restore_store).await?;
    restore_store.restore_from(&export_path).await?;
    restore_store.restore_from(&export_path).await?;
    let restored = restore_store
        .export_to(test_path("restored-export"))
        .await?;

    assert_eq!(restored.record_count, original.record_count);
    assert_eq!(restored.record_counts, original.record_counts);
    assert_eq!(restored.export_hash, original.export_hash);

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(export_path);
    let _ = std::fs::remove_dir_all(restore_path);
    let _ = std::fs::remove_dir_all(restored.directory);
    Ok(())
}

fn proof_memory(content: &str) -> Memory {
    let now = Utc::now();
    Memory::new(NewMemory {
        content: content.to_owned(),
        kind: MemoryKind::Fact,
        project_id: None,
        confidence: 0.9,
        importance: 0.8,
        recorded_at: now,
        known_at: now,
        observed_at: None,
        valid_from: now,
        valid_until: None,
        derived_from: vec!["source:restore-proof".to_owned()],
        updates: Vec::new(),
        extends: Vec::new(),
        supersedes: Vec::new(),
        contradicts: Vec::new(),
        supports: Vec::new(),
        agent: "restore-test".to_owned(),
    })
    .expect("proof memory is valid")
}

/// Durability state is part of the migration surface, not an implementation
/// detail. A restored store that loses `correction_idempotency` re-accepts a
/// replayed correction key and can double-apply it, so the surviving record is
/// asserted directly instead of inferred from a total record count.
#[tokio::test]
async fn restore_carries_correction_idempotency_state() -> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("export-idem-source");
    let export_path = test_path("export-idem");
    let restore_path = test_path("export-idem-restore");

    let source_store =
        SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    initialise_store(&source_store).await?;
    SurrealEpistemicRepository::new(source_store.clone())
        .store_correction_idempotency(CorrectionIdempotencyRecord {
            key: "correction-key-1".to_owned(),
            payload_hash: "a".repeat(64),
            result_json: "{\"accepted\":true}".to_owned(),
            created_at: Utc::now(),
        })
        .await?;

    let original = source_store.export_to(&export_path).await?;
    assert_eq!(
        original.record_counts.get("correction_idempotency"),
        Some(&1),
        "the export must carry correction idempotency state"
    );

    let restore_store =
        SurrealStore::connect(&embedded_config(restore_path.clone(), "restored")).await?;
    initialise_store(&restore_store).await?;
    let summary = restore_store.restore_from(&export_path).await?;
    assert!(
        summary.verified,
        "restore must verify every exported record id"
    );
    assert_eq!(summary.created, original.record_count);
    assert_eq!(summary.skipped, 0);

    let record = SurrealEpistemicRepository::new(restore_store.clone())
        .get_correction_idempotency("correction-key-1")
        .await?
        .expect("correction idempotency must survive a restore");
    assert_eq!(record.payload_hash, "a".repeat(64));
    assert_eq!(record.result_json, "{\"accepted\":true}");

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(export_path);
    let _ = std::fs::remove_dir_all(restore_path);
    Ok(())
}

/// Restore is additive and resumable: replaying it, or catching a target up from
/// a later export, creates only the records the target does not already hold.
/// This is the mechanism an interrupted restore relies on to finish.
#[tokio::test]
async fn restore_creates_only_records_the_target_lacks() -> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("export-resume-source");
    let first_export = test_path("export-resume-1");
    let second_export = test_path("export-resume-2");
    let restore_path = test_path("export-resume-restore");

    let source_store =
        SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    initialise_store(&source_store).await?;
    let source_memories = SurrealMemoryRepository::new(source_store.clone());
    source_memories.store(proof_memory("first memory")).await?;
    let first = source_store.export_to(&first_export).await?;
    assert_eq!(first.record_count, 1);

    let restore_store =
        SurrealStore::connect(&embedded_config(restore_path.clone(), "restored")).await?;
    initialise_store(&restore_store).await?;
    let initial = restore_store.restore_from(&first_export).await?;
    assert_eq!(initial.created, first.record_count);
    assert_eq!(initial.skipped, 0);
    assert!(initial.verified);

    // A later export from the same source models a target that is only part-way
    // through: replay must not duplicate, and must fill the gap.
    source_memories.store(proof_memory("second memory")).await?;
    let second = source_store.export_to(&second_export).await?;
    assert_eq!(second.record_count, first.record_count + 1);

    let resume = restore_store.restore_from(&second_export).await?;
    assert_eq!(resume.created, 1, "only the new record may be created");
    assert_eq!(resume.skipped, first.record_count);
    assert!(resume.verified);

    let replay = restore_store.restore_from(&second_export).await?;
    assert_eq!(replay.created, 0);
    assert_eq!(replay.skipped, second.record_count);

    let verification = restore_store.verify_restored_from(&second_export).await?;
    assert_eq!(verification.expected, second.record_count);
    assert_eq!(verification.present, second.record_count);
    assert!(verification.verified);
    assert!(verification.missing.is_empty());

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(first_export);
    let _ = std::fs::remove_dir_all(second_export);
    let _ = std::fs::remove_dir_all(restore_path);
    Ok(())
}

/// "A backup file exists" is not evidence that a backup restores. Verification
/// must name what a target is missing, not merely report a plausible total.
#[tokio::test]
async fn verification_names_records_absent_from_an_unrestored_target()
-> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("export-detect-source");
    let export_path = test_path("export-detect");
    let empty_path = test_path("export-detect-empty");

    let source_store =
        SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    initialise_store(&source_store).await?;
    SurrealMemoryRepository::new(source_store.clone())
        .store(proof_memory("detectable memory"))
        .await?;
    let exported = source_store.export_to(&export_path).await?;
    assert_eq!(exported.record_count, 1);

    let empty_store = SurrealStore::connect(&embedded_config(empty_path.clone(), "empty")).await?;
    initialise_store(&empty_store).await?;
    let before = empty_store.verify_restored_from(&export_path).await?;
    assert!(!before.verified);
    assert_eq!(before.expected, 1);
    assert_eq!(before.present, 0);
    let absent = before
        .missing
        .get("memory")
        .expect("memory records must be reported absent");
    assert_eq!(absent.len(), 1);
    assert!(
        absent[0].starts_with("memory:"),
        "an absent record must be named by table and id, got {:?}",
        absent[0]
    );

    // The same store verifies only once the export is actually restored.
    let summary = empty_store.restore_from(&export_path).await?;
    assert!(summary.verified);
    let after = empty_store.verify_restored_from(&export_path).await?;
    assert!(after.verified);
    assert_eq!(after.present, after.expected);

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(export_path);
    let _ = std::fs::remove_dir_all(empty_path);
    Ok(())
}

/// A restore must refuse an export from a newer schema rather than restore part of
/// it. The manifest is the only place that version is recorded, so tampering with it
/// here is exactly the "older binary, newer data" case the check exists for.
#[tokio::test]
async fn a_newer_schema_version_is_refused_before_any_write()
-> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("export-schema-source");
    let export_path = test_path("export-schema");
    let restore_path = test_path("export-schema-restore");

    let source_store =
        SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    initialise_store(&source_store).await?;
    SurrealMemoryRepository::new(source_store.clone())
        .store(proof_memory("schema version guard"))
        .await?;
    let exported = source_store.export_to(&export_path).await?;
    assert_eq!(exported.record_count, 1);

    // Claim the export came from a future schema. The content hash is unchanged, so
    // only the version check can catch this.
    let manifest_path = export_path.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    manifest["schema_version"] = serde_json::json!(9999);
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;

    let restore_store =
        SurrealStore::connect(&embedded_config(restore_path.clone(), "restored")).await?;
    initialise_store(&restore_store).await?;

    let error = restore_store
        .restore_from(&export_path)
        .await
        .expect_err("a newer schema version must be refused");
    assert!(
        error.to_string().contains("newer than this build supports"),
        "refusal must name the version gap, got: {error}"
    );

    // Nothing was written: a refusal before the first record is the whole point.
    let after = restore_store
        .export_to(test_path("export-schema-after"))
        .await?;
    assert_eq!(
        after.record_count, 0,
        "a refused restore must not leave partial state"
    );

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(export_path);
    let _ = std::fs::remove_dir_all(restore_path);
    let _ = std::fs::remove_dir_all(after.directory);
    Ok(())
}
