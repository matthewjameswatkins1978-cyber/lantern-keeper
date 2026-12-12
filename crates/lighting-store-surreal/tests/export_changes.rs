//! Change tracking over export snapshots: describe a snapshot, then report what
//! differs between two of them.
//!
//! These are the two functions Mimo's targeted-invalidation work would depend on,
//! so the tests prove the properties that matter to a consumer: an identical pair
//! reports nothing, each kind of change is named by table and record id, a bounded
//! report says so instead of looking complete, and a corrupt snapshot is refused
//! rather than half-answered.

use std::path::{Path, PathBuf};

use chrono::Utc;
use lighting_core::{Memory, MemoryKind, MemoryRepository, NewMemory};
use lighting_store_surreal::{
    CHANGE_REPORT_LIMIT, ChangeSet, StoreConfig, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
    describe_snapshot, diff_snapshots, record_in_snapshot,
};
use uuid::Uuid;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-changes-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "export_changes".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(path: PathBuf) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path, "changes")).await?;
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
    Ok(store)
}

fn memory(content: &str) -> Memory {
    let now = Utc::now();
    Memory::new(NewMemory {
        content: content.to_owned(),
        kind: MemoryKind::Fact,
        project_id: None,
        confidence: 0.9,
        importance: 0.5,
        recorded_at: now,
        known_at: now,
        observed_at: None,
        valid_from: now,
        valid_until: None,
        derived_from: vec!["source:change-test".to_owned()],
        updates: Vec::new(),
        extends: Vec::new(),
        supersedes: Vec::new(),
        contradicts: Vec::new(),
        supports: Vec::new(),
        agent: "change-test".to_owned(),
    })
    .expect("change-test memory is valid")
}

/// Read the single exported memory record id, e.g. `memory:abc`.
fn exported_memory_id(directory: &Path) -> String {
    let text = std::fs::read_to_string(directory.join("memories.ndjson"))
        .expect("memories.ndjson is readable");
    let line = text.lines().next().expect("one exported memory");
    let envelope: serde_json::Value = serde_json::from_str(line).expect("record line is JSON");
    envelope["record"]["id"]
        .as_str()
        .expect("record carries a text id")
        .to_owned()
}

/// The change report names a record as `table:key` with the key unquoted; an
/// exported Surreal id may wrap the key in backticks, so normalise before comparing.
fn report_id(raw: &str) -> String {
    raw.replace(char::from(96), "")
}

fn total_reported(changes: &ChangeSet) -> usize {
    let count = |map: &std::collections::BTreeMap<String, Vec<String>>| {
        map.values().map(std::vec::Vec::len).sum::<usize>()
    };
    count(&changes.added) + count(&changes.removed) + count(&changes.changed)
}

#[tokio::test]
async fn identical_snapshots_report_no_change() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_path("store");
    let first = test_path("snapshot-1");
    let second = test_path("snapshot-2");

    let store = open_store(path.clone()).await?;
    SurrealMemoryRepository::new(store.clone())
        .store(memory("unchanged memory"))
        .await?;
    let one = store.export_to(&first).await?;
    let two = store.export_to(&second).await?;
    assert_eq!(one.export_hash, two.export_hash);

    let changes = diff_snapshots(&first, &second).await?;
    assert_eq!(total_reported(&changes), 0);
    assert!(!changes.truncated);
    assert_eq!(changes.from, one.export_hash);
    assert_eq!(changes.to, two.export_hash);

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
    Ok(())
}

#[tokio::test]
async fn added_changed_and_removed_records_are_named() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_path("store");
    let first = test_path("snapshot-1");
    let second = test_path("snapshot-2");

    let store = open_store(path.clone()).await?;
    let repository = SurrealMemoryRepository::new(store.clone());
    repository.store(memory("memory that will change")).await?;
    let original_id = {
        store.export_to(&first).await?;
        exported_memory_id(&first)
    };

    // Mutate one record in place, remove it, and add a replacement: one of each
    // change kind, so a report cannot pass by naming only additions.
    store
        .query(format!(
            "UPDATE {original_id} SET content = 'memory that was corrected';"
        ))
        .await?;
    repository.store(memory("memory that stays")).await?;
    store.export_to(&second).await?;
    let changes = diff_snapshots(&first, &second).await?;

    assert_eq!(
        changes.changed.get("memory"),
        Some(&vec![report_id(&original_id)]),
        "an edited record must be reported as changed"
    );
    let added = changes.added.get("memory").cloned().unwrap_or_default();
    assert_eq!(added.len(), 1, "one new memory must be reported as added");
    assert!(!added.contains(&report_id(&original_id)));

    // Removal is a separate snapshot: the export is the only observation point,
    // so a deleted record disappears from the later snapshot entirely.
    let third = test_path("snapshot-3");
    store.query(format!("DELETE {original_id};")).await?;
    store.export_to(&third).await?;
    let removal = diff_snapshots(&second, &third).await?;
    assert_eq!(
        removal.removed.get("memory"),
        Some(&vec![report_id(&original_id)])
    );

    // A removed record's last known content stays readable from the snapshot it was
    // removed from, so an invalidation consumer needs no retained before-image in
    // the report itself.
    let key = report_id(&original_id)
        .strip_prefix("memory:")
        .expect("memory record id")
        .to_owned();
    let last_known = record_in_snapshot(&second, "memory", &key)
        .await?
        .expect("the removed record is still present in the earlier snapshot");
    assert!(
        last_known["content"]
            .as_str()
            .unwrap_or_default()
            .contains("corrected"),
        "the earlier snapshot must still carry the pre-removal payload"
    );

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
    let _ = std::fs::remove_dir_all(third);
    Ok(())
}

#[tokio::test]
async fn a_bounded_report_says_it_is_bounded() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_path("store");
    let empty = test_path("snapshot-empty");
    let loaded = test_path("snapshot-loaded");

    let store = open_store(path.clone()).await?;
    store.export_to(&empty).await?;
    let repository = SurrealMemoryRepository::new(store.clone());
    for index in 0..(CHANGE_REPORT_LIMIT + 5) {
        repository
            .store(memory(&format!("bulk memory {index}")))
            .await?;
    }
    store.export_to(&loaded).await?;

    let started = std::time::Instant::now();
    let changes = diff_snapshots(&empty, &loaded).await?;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;

    let added = changes.added.get("memory").expect("memory additions");
    assert_eq!(
        added.len(),
        CHANGE_REPORT_LIMIT,
        "a bounded list must stop at the limit"
    );
    assert!(
        changes.truncated,
        "a truncated report must say so instead of looking complete"
    );
    eprintln!(
        "diff of {} added records took {elapsed:.1} ms (report bounded at {CHANGE_REPORT_LIMIT})",
        CHANGE_REPORT_LIMIT + 5
    );

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(empty);
    let _ = std::fs::remove_dir_all(loaded);
    Ok(())
}

#[tokio::test]
async fn a_corrupt_snapshot_is_refused_not_half_answered() -> Result<(), Box<dyn std::error::Error>>
{
    let path = test_path("store");
    let first = test_path("snapshot-1");
    let tampered = test_path("snapshot-tampered");

    let store = open_store(path.clone()).await?;
    SurrealMemoryRepository::new(store.clone())
        .store(memory("memory to tamper with"))
        .await?;
    store.export_to(&first).await?;
    store.export_to(&tampered).await?;

    let memories_path = tampered.join("memories.ndjson");
    let text = std::fs::read_to_string(&memories_path)?;
    std::fs::write(&memories_path, text.replace("tamper", "tamper_"))?;

    let error = diff_snapshots(&first, &tampered)
        .await
        .expect_err("a snapshot whose bytes no longer match its manifest hash must be refused");
    assert!(
        error.to_string().contains("hash mismatch"),
        "refusal must name the hash mismatch, got: {error}"
    );

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(tampered);
    Ok(())
}

#[tokio::test]
async fn snapshot_descriptor_names_the_observation_point() -> Result<(), Box<dyn std::error::Error>>
{
    let path = test_path("store");
    let directory = test_path("snapshot");

    let store = open_store(path.clone()).await?;
    SurrealMemoryRepository::new(store.clone())
        .store(memory("described memory"))
        .await?;
    let exported = store.export_to(&directory).await?;

    let descriptor = describe_snapshot(&directory).await?;
    assert_eq!(descriptor.export_hash, exported.export_hash);
    assert_eq!(descriptor.records, exported.record_count);
    assert_eq!(
        descriptor.record_counts.get("memory"),
        Some(&1),
        "the descriptor must count the record families it covers"
    );
    assert!(
        !descriptor.fenced,
        "an unfenced export must not claim to be authoritative"
    );
    assert!(descriptor.schema_version.is_some());

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(directory);
    Ok(())
}
