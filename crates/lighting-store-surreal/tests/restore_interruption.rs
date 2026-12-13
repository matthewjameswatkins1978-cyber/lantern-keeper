//! Restore-interruption drill: kill a restore mid-flight, then prove it resumes.
//!
//! The writer drill (`abrupt_termination.rs`) measures what survives a process death
//! during ordinary writes. This one covers the other half of a recovery story: a
//! restore that is killed part-way. Until now that was "proven by construction" —
//! the export is hash-checked and the result is verified — which is not the same as
//! observing it.
//!
//! The drill:
//!
//! 1. build a 600-record logical export of `trace` rows (the cheapest real family);
//! 2. a child process restores it into an empty store;
//! 3. the parent kills the child with `TerminateProcess` while it is still writing;
//! 4. the parent reopens the store, asserts it holds **some but not all** records
//!    (otherwise the kill missed and the run proves nothing);
//! 5. the parent re-runs the same restore and asserts it completes, verifies, and
//!    creates exactly the records that were missing.
//!
//! Step 4 is the load-bearing one. A drill that kills too late finds a complete store
//! and would otherwise look like a pass.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use lighting_store_surreal::{
    LogicalRecord, StoreConfig, SurrealEpistemicRepository, SurrealStore,
    schema::NATIVE_SCHEMA_VERSION, write_logical_export,
};
use serde_json::json;
use uuid::Uuid;

const CHILD_MARKER: &str = "LK_RESTORE_CHILD";
const EXPORT_MARKER: &str = "LK_RESTORE_EXPORT";
const STORE_MARKER: &str = "LK_RESTORE_STORE";
// Raised from 600 after a hosted fast-runner completed all 600 inside kill_after() and the drill
// failed with "this run proves nothing about interruption". That failure was correct: a drill that
// only sometimes lands mid-restore is a check that sometimes proves nothing. 2000 records at the
// measured ~2 ms/record means the kill lands mid-restore even on the fastest runner we have seen.
/// Default record count. Debug runs 2000; release needs more headroom because the same work
/// completes far faster there (observed: a release run finished all 2000 inside 4 s, which makes the
/// drill prove nothing). Environment override: LK_RESTORE_DRILL_RECORDS.
fn total_records() -> usize {
    std::env::var("LK_RESTORE_DRILL_RECORDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) {
            2_000
        } else {
            20_000
        })
}
/// Long enough that a debug-build restore of 600 trace rows is still running; the
/// assertion in step 4 fails loudly if it is not.
/// Known edge, documented rather than hidden: if the kill lands before the child has initialised the
/// store, the parent's later schema read fails with a manifest error ("Expected int, got none")
/// instead of the drill's own "left nothing behind" message. Observed at 800 ms on this host. The
/// guard still refuses to pass - it just refuses less legibly - and the fix is a pre-check, not a
/// looser bound.
////// Delay before the child is killed. Debug 4 s; release 2 s because the same work is faster there.
/// Environment override: LK_RESTORE_DRILL_KILL_MS.
fn kill_after() -> Duration {
    let millis = std::env::var("LK_RESTORE_DRILL_KILL_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) { 4_000 } else { 2_000 });
    Duration::from_millis(millis)
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-restore-drill-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "restore_drill".to_owned();
    config.database = "interruption".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_migrated(path: &Path) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path.to_path_buf())).await?;
    store.initialise_schema().await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

/// A logical export of `trace` rows, written through the same writer a real export
/// uses so the restore path sees a genuine artifact.
async fn build_export(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut records = Vec::with_capacity(total_records());
    for index in 0..total_records() {
        records.push(LogicalRecord {
            table: "trace".to_owned(),
            record: json!({
                "id": format!("trace:restore_drill_{index}"),
                "payload": format!("{{\"step\":{index},\"outcome\":\"drill\"}}"),
                "created_at": "2026-12-12T00:00:00Z",
            }),
        });
    }
    write_logical_export(
        directory,
        &records,
        Some(NATIVE_SCHEMA_VERSION),
        "restore interruption drill",
        Some("restore-drill"),
    )
    .await?;
    Ok(())
}

async fn trace_count(path: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path.to_path_buf())).await?;
    let export_dir = scratch("count-export");
    let summary = store.export_to(&export_dir).await?;
    let count = summary
        .record_counts
        .get("trace")
        .copied()
        .unwrap_or_default();
    let _ = std::fs::remove_dir_all(export_dir);
    let _ = store.shutdown().await;
    Ok(count)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_restore_resumes_and_never_loses_an_exported_record()
-> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("export");
    let store_path = scratch("store");

    // The child re-enters this binary and performs the restore that gets killed.
    if std::env::var(CHILD_MARKER).is_ok() {
        let export_dir = PathBuf::from(std::env::var(EXPORT_MARKER)?);
        let store_path = PathBuf::from(std::env::var(STORE_MARKER)?);
        let store = open_migrated(&store_path).await?;
        // Restore until killed. Any summary it would have produced is irrelevant.
        store.restore_from(&export_dir).await?;
        return Ok(());
    }

    build_export(&export_dir).await?;

    let mut child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "an_interrupted_restore_resumes_and_never_loses_an_exported_record",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_MARKER, "1")
        .env(EXPORT_MARKER, &export_dir)
        .env(STORE_MARKER, &store_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    std::thread::sleep(kill_after());

    // Abrupt: the restore has no chance to finish, flush or tidy up.
    child.kill()?;
    let _ = child.wait();

    let partial = trace_count(&store_path).await?;
    eprintln!(
        "drill: interrupted restore left {partial} of {} trace records",
        total_records()
    );
    assert!(
        partial > 0,
        "the interrupted restore left nothing behind, so it never got as far as writing; \
         raise LK_RESTORE_DRILL_KILL_MS"
    );
    assert!(
        partial < total_records(),
        "the restore completed all {} records before it was killed, so this run \
         proves nothing about interruption; raise LK_RESTORE_DRILL_RECORDS or lower LK_RESTORE_DRILL_KILL_MS",
        total_records()
    );

    // Resume: the same export, the same target, a second attempt.
    let store = open_migrated(&store_path).await?;
    let resumed = store.restore_from(&export_dir).await?;
    eprintln!(
        "drill: resumed restore created {} skipped {} verified {}",
        resumed.created, resumed.skipped, resumed.verified
    );
    assert!(resumed.verified, "the resumed restore must verify");
    assert_eq!(
        resumed.skipped, partial,
        "records from the interrupted attempt must be skipped, not recreated"
    );
    assert_eq!(
        resumed.created,
        total_records() - partial,
        "the resumed restore must create exactly the records that were missing"
    );
    // FOURTH RESUMATION ARM (LK-R3-M task 2): interruption composed into the comparison.
    //
    // Counts alone do not establish that an interrupted-and-resumed restore produces the same
    // memory as an uninterrupted one - a store can hold the right number of records with different
    // content. This compares the snapshot content hash of the resumed store against a clean restore
    // of the same export.
    let resumed_export = scratch("resumed-export");
    let resumed_summary = store.export_to(&resumed_export).await?;
    let _ = store.shutdown().await;

    let clean_store_path = scratch("clean-store");
    let clean_store = open_migrated(&clean_store_path).await?;
    clean_store.restore_from(&export_dir).await?;
    let clean_export = scratch("clean-export");
    let clean_summary = clean_store.export_to(&clean_export).await?;
    let _ = clean_store.shutdown().await;

    eprintln!(
        "drill: interrupted+resumed export_hash={} clean export_hash={}",
        &resumed_summary.export_hash[..12.min(resumed_summary.export_hash.len())],
        &clean_summary.export_hash[..12.min(clean_summary.export_hash.len())]
    );
    assert_eq!(
        resumed_summary.export_hash, clean_summary.export_hash,
        "an interrupted-and-resumed restore must produce the same content as a clean restore"
    );
    assert_eq!(resumed_summary.record_counts, clean_summary.record_counts);
    let _ = std::fs::remove_dir_all(resumed_export);
    let _ = std::fs::remove_dir_all(clean_export);
    let _ = std::fs::remove_dir_all(clean_store_path);

    // Count only after the writing handle is closed: SurrealKV takes an exclusive
    // lock on its directory, so a second handle while one is open is a lock error,
    // not a data problem.
    assert_eq!(trace_count(&store_path).await?, total_records());
    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    Ok(())
}

/// Guard against the export builder drifting away from what a restore accepts.
#[tokio::test]
async fn the_drill_export_is_acceptable_to_restore() -> Result<(), Box<dyn std::error::Error>> {
    let export_dir = scratch("shape-export");
    let store_path = scratch("shape-store");
    build_export(&export_dir).await?;

    let store = open_migrated(&store_path).await?;
    let summary = store.restore_from(&export_dir).await?;
    assert!(summary.verified);
    assert_eq!(summary.created, total_records());

    let _ = store.shutdown().await;
    let _ = std::fs::remove_dir_all(export_dir);
    let _ = std::fs::remove_dir_all(store_path);
    Ok(())
}
