//! Interruption drill: what survives when the process dies with the store open?
//!
//! The point of this test is to replace an assumption with a measurement. A
//! completed restore proves an export restores; it says nothing about what happens
//! when the writer is killed mid-flight. Here a child process writes records,
//! reports each acknowledged write, and is then terminated abruptly (`kill`, which
//! on Windows is `TerminateProcess` — no graceful shutdown, no flush). The parent
//! reopens the same directory and counts.
//!
//! The assertion is deliberately conservative: every write the child reported as
//! **acknowledged** must still be present. Anything beyond that is a bonus, not a
//! claim, because a write in flight at the moment of death has no guarantee and we
//! will not pretend it does.
//!
//! Run the whole drill as a normal test:
//!
//! ```text
//! cargo test -p lighting-store-surreal --test abrupt_termination -- --nocapture
//! ```
//!
//! This host needs `RUST_MIN_STACK` for the store test binaries; see
//! `docs/lk-ew6-scoped-soft-memory-implementation.md`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use chrono::Utc;
use lighting_core::{Memory, MemoryKind, MemoryRepository, NewMemory};
use lighting_store_surreal::{StoreConfig, SurrealMemoryRepository, SurrealStore};
use uuid::Uuid;

const CHILD_MARKER: &str = "LK_DRILL_CHILD";
const PATH_MARKER: &str = "LK_DRILL_PATH";
const ACK_MARKER: &str = "LK_DRILL_ACK_FILE";
const TARGET_WRITES: usize = 400;
/// Writes the child must acknowledge before it is killed. Enough to be a real
/// sample, few enough that the kill still lands mid-stream.
const ACK_BEFORE_KILL: usize = 20;

fn ack_count(ack_file: &Path) -> usize {
    std::fs::read_to_string(ack_file)
        .map(|contents| {
            contents
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        })
        .unwrap_or(0)
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lantern-drill-{label}-{}", Uuid::new_v4().simple()))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "drill".to_owned();
    config.database = "interruption".to_owned();
    config.username.clear();
    config.password.clear();
    config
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
        derived_from: vec!["source:drill".to_owned()],
        updates: Vec::new(),
        extends: Vec::new(),
        supersedes: Vec::new(),
        contradicts: Vec::new(),
        supports: Vec::new(),
        agent: "drill".to_owned(),
    })
    .expect("drill memory is valid")
}

async fn count_memories(path: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path.to_path_buf())).await?;
    let export_dir = scratch("reopen-export");
    let summary = store.export_to(&export_dir).await?;
    let counted = summary
        .record_counts
        .get("memory")
        .copied()
        .unwrap_or_default();
    let _ = std::fs::remove_dir_all(export_dir);
    let _ = store.shutdown().await;
    Ok(counted)
}

/// Child behaviour: write until killed, reporting each acknowledged write.
async fn run_child(path: &Path, ack_file: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path.to_path_buf())).await?;
    store.initialise_schema().await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    let repository = SurrealMemoryRepository::new(store.clone());
    for index in 0..TARGET_WRITES {
        repository
            .store(memory(&format!("abrupt termination record {index}")))
            .await?;
        // The acknowledgement is what the parent is allowed to hold us to.
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(ack_file)?;
        writeln!(file, "{index}")?;
        file.flush()?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abrupt_termination_keeps_every_acknowledged_write()
-> Result<(), Box<dyn std::error::Error>> {
    // The child re-enters this same binary and takes the write path.
    if std::env::var(CHILD_MARKER).is_ok() {
        let path = PathBuf::from(std::env::var(PATH_MARKER)?);
        let ack_file = PathBuf::from(std::env::var(ACK_MARKER)?);
        run_child(&path, &ack_file).await?;
        return Ok(());
    }

    let path = scratch("store");
    let ack_file = scratch("acks");
    let child_name = "abrupt_termination_keeps_every_acknowledged_write";

    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", child_name, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, "1")
        .env(PATH_MARKER, &path)
        .env(ACK_MARKER, &ack_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    // Wait until the child has demonstrably started writing, then kill it. A fixed
    // sleep would race store open + migration, which is most of the child's start-up
    // and would let the drill pass or fail for the wrong reason.
    let wait_deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        if ack_count(&ack_file) >= ACK_BEFORE_KILL {
            break;
        }
        assert!(
            std::time::Instant::now() < wait_deadline,
            "the child never acknowledged a write, so the drill cannot prove anything about \
             interruption"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // Abrupt: TerminateProcess on Windows, SIGKILL elsewhere. No flush, no
    // shutdown hook, no chance for the store to tidy up.
    child.kill()?;
    let _ = child.wait();

    let acknowledged = ack_count(&ack_file);
    let killed_mid_write = acknowledged < TARGET_WRITES;
    eprintln!(
        "drill: child acknowledged {acknowledged} writes before termination (target {TARGET_WRITES})"
    );
    assert!(
        killed_mid_write,
        "the child finished all {TARGET_WRITES} writes before it was killed, so this run proves \
         nothing about interruption; raise TARGET_WRITES or lower KILL_AFTER"
    );
    assert!(
        acknowledged > 0,
        "no write was acknowledged before the kill, so the drill proves nothing"
    );

    // Reopen the same directory in this fresh process. This is the whole question:
    // does the store come back, and does it still hold what it said it held?
    let after = count_memories(&path).await?;
    eprintln!("drill: reopened store holds {after} memories, {acknowledged} acknowledged");
    assert!(
        after >= acknowledged,
        "store reopened with {after} memories but {acknowledged} writes had been acknowledged \
         before termination - acknowledged durable writes were lost"
    );

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(ack_file);
    Ok(())
}
