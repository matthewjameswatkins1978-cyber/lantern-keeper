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
//! 1. build a multi-batch logical export of `trace` rows (the cheapest real family);
//! 2. a child process restores it into an empty store, signals stdout after its first
//!    committed transaction batch, and parks;
//! 3. the parent observes the committed-batch signal and abruptly kills the child
//!    (`TerminateProcess` / `SIGKILL`) before any further batch can run;
//! 4. the parent reopens the store, asserts it holds **some but not all** records
//!    and that the committed checkpoint survived termination;
//! 5. the parent re-runs the same restore and asserts it completes, verifies, skips
//!    the surviving records, creates exactly the missing records, and matches a clean
//!    restore's content hash and record counts.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use lighting_store_surreal::{
    LogicalRecord, RESTORE_BATCH_RECORDS, StoreConfig, SurrealEpistemicRepository, SurrealStore,
    schema::NATIVE_SCHEMA_VERSION, write_logical_export,
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::process::Command;
use uuid::Uuid;

const CHILD_MARKER: &str = "LK_RESTORE_CHILD";
const EXPORT_MARKER: &str = "LK_RESTORE_EXPORT";
const STORE_MARKER: &str = "LK_RESTORE_STORE";
const READY_SIGNAL_PREFIX: &str = "LK_RESTORE_BATCH_COMMITTED:";

/// Default record count: 6 restore batches (600 rows) so the first committed batch
/// leaves substantial remaining work across multiple resumed batches while keeping
/// both debug and release runs fast and deterministic.
/// Environment override: LK_RESTORE_DRILL_RECORDS (must exceed RESTORE_BATCH_RECORDS).
fn total_records() -> usize {
    let records = std::env::var("LK_RESTORE_DRILL_RECORDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(RESTORE_BATCH_RECORDS * 6);
    assert!(
        records > RESTORE_BATCH_RECORDS,
        "LK_RESTORE_DRILL_RECORDS ({records}) must exceed RESTORE_BATCH_RECORDS ({RESTORE_BATCH_RECORDS}) so the drill spans multiple batches"
    );
    records
}

/// Maximum time the parent waits for the child to open the store and commit its
/// first restore batch. Environment override: LK_RESTORE_DRILL_READY_TIMEOUT_MS.
fn ready_timeout() -> Duration {
    let millis = std::env::var("LK_RESTORE_DRILL_READY_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60_000);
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

    // The child re-enters this binary, commits the first restore batch, signals
    // the parent, and parks until the parent abruptly terminates it.
    if std::env::var(CHILD_MARKER).is_ok() {
        let export_dir = PathBuf::from(std::env::var(EXPORT_MARKER)?);
        let store_path = PathBuf::from(std::env::var(STORE_MARKER)?);
        let store = open_migrated(&store_path).await?;
        store
            .restore_from_with_observer(&export_dir, |progress| {
                if progress.total_created > 0 {
                    println!("\n{READY_SIGNAL_PREFIX}{}", progress.total_created);
                    let _ = std::io::stdout().flush();
                    loop {
                        std::thread::park();
                    }
                }
            })
            .await?;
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
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or("restore child stdout was not piped")?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or("restore child stderr was not piped")?;
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let timeout = ready_timeout();
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut observed_stdout = Vec::new();
    let committed_before_kill = match tokio::time::timeout(timeout, async {
        while let Some(line) = stdout_lines.next_line().await? {
            if let Some((_, raw_count)) = line.split_once(READY_SIGNAL_PREFIX) {
                let count = raw_count.trim().parse::<usize>().map_err(|error| {
                    format!("invalid committed batch count {raw_count:?}: {error}")
                })?;
                return Ok::<Option<usize>, Box<dyn std::error::Error>>(Some(count));
            }
            observed_stdout.push(line);
        }
        Ok(None)
    })
    .await
    {
        Ok(Ok(Some(count))) => count,
        Ok(Ok(None)) => {
            let status = child.wait().await?;
            let stderr_output = stderr_task.await.unwrap_or_default();
            return Err(format!(
                "restore child exited ({status}) before committing a batch.\nstdout:\n{}\nstderr:\n{stderr_output}",
                observed_stdout.join("\n")
            )
            .into());
        }
        Ok(Err(error)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let stderr_output = stderr_task.await.unwrap_or_default();
            return Err(format!(
                "failed reading restore child signal: {error}\nstdout:\n{}\nstderr:\n{stderr_output}",
                observed_stdout.join("\n")
            )
            .into());
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let stderr_output = stderr_task.await.unwrap_or_default();
            return Err(format!(
                "timed out after {timeout:?} waiting for restore child to commit its first batch.\nstdout:\n{}\nstderr:\n{stderr_output}",
                observed_stdout.join("\n")
            )
            .into());
        }
    };

    // Abrupt: the restore has no chance to finish, flush or tidy up.
    child.kill().await?;
    let _ = child.wait().await;
    let _ = stderr_task.await;

    let partial = trace_count(&store_path).await?;
    eprintln!(
        "drill: interrupted restore left {partial} of {} trace records (checkpoint signalled {committed_before_kill})",
        total_records()
    );
    assert!(
        partial > 0,
        "the interrupted restore left nothing behind after signalling {committed_before_kill} committed records"
    );
    assert_eq!(
        partial, committed_before_kill,
        "the committed checkpoint ({committed_before_kill} records) must survive abrupt termination intact"
    );
    assert!(
        partial < total_records(),
        "the restore completed all {} records before it was killed, so this run proves nothing about interruption",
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
