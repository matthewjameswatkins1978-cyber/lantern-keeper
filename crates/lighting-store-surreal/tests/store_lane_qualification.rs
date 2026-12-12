//! D2 qualification: one representative workload, two storage lanes.
//!
//! Embedded SurrealKV and a standalone SurrealDB server are driven through the
//! same repository traits, the same record shape and the same access pattern, so
//! the numbers answer a deployment question ("is a server worth operating?")
//! instead of benchmarking the engine in the abstract.
//!
//! The embedded lane always runs. The remote lane runs only when a pinned
//! SurrealDB server answers; when it cannot be reached the lane is reported as
//! SKIPPED with the endpoint named, never silently treated as passed.
//!
//! Run with output:
//!
//! ```text
//! cargo test -p lighting-store-surreal --test store_lane_qualification -- --nocapture
//! LIGHTING_SURREAL_ENDPOINT=ws://127.0.0.1:8010 ... -- --nocapture --ignored
//! ```

use std::{path::PathBuf, time::Instant};

use chrono::Utc;
use lighting_core::{Memory, MemoryKind, MemoryRepository, MemorySearchQuery, NewMemory};
use lighting_store_surreal::{
    StoreConfig, SurrealLedgerRepository, SurrealMemoryPathRepository, SurrealMemoryRepository,
    SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

/// Records written and read back by one lane run.
const RECORDS: usize = 200;
/// Phrase searches issued against the same data.
const SEARCHES: usize = 50;

#[derive(Debug, Clone)]
struct Measurement {
    phase: &'static str,
    operations: usize,
    total_ms: f64,
}

impl Measurement {
    fn per_operation_ms(&self) -> f64 {
        if self.operations == 0 {
            return self.total_ms;
        }
        self.total_ms / self.operations as f64
    }
}

fn scratch_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-qualification-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "qualification".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn remote_config(database: &str) -> StoreConfig {
    dotenvy::dotenv().ok();
    let mut config = StoreConfig::from_env();
    config.storage = "remote-surreal".to_owned();
    config.namespace = "qualification".to_owned();
    config.database = database.to_owned();
    if config.username.is_empty() {
        config.username = "root".to_owned();
        config.password = "root".to_owned();
    }
    config
}

fn workload_memory(index: usize) -> Memory {
    let now = Utc::now();
    // Deliberately repetitive vocabulary: it is what a real corpus looks like
    // and it is what makes full-text and scan behaviour visible.
    let content = format!(
        "quarterly report {index}: mitigation plan for the retrieval pipeline, \
         indexed by bucket {}",
        index % 20
    );
    Memory::new(NewMemory {
        content,
        kind: MemoryKind::Fact,
        project_id: None,
        confidence: 0.9,
        importance: 0.5,
        recorded_at: now,
        known_at: now,
        observed_at: None,
        valid_from: now,
        valid_until: None,
        derived_from: vec![format!("source:qualification-{index}")],
        updates: Vec::new(),
        extends: Vec::new(),
        supersedes: Vec::new(),
        contradicts: Vec::new(),
        supports: Vec::new(),
        agent: "qualification".to_owned(),
    })
    .expect("qualification memory is valid")
}

async fn migrate(store: &SurrealStore) -> Result<(), Box<dyn std::error::Error>> {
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

/// Drive one lane and return its measurements in a stable order.
async fn run_lane(
    label: &str,
    config: StoreConfig,
    restore_config: StoreConfig,
) -> Result<Vec<Measurement>, Box<dyn std::error::Error>> {
    let mut measurements = Vec::new();

    let started = Instant::now();
    let store = SurrealStore::connect(&config).await?;
    measurements.push(Measurement {
        phase: "connect+open",
        operations: 1,
        total_ms: elapsed_ms(started),
    });

    let started = Instant::now();
    migrate(&store).await?;
    measurements.push(Measurement {
        phase: "schema+migrate",
        operations: 1,
        total_ms: elapsed_ms(started),
    });

    let repo = SurrealMemoryRepository::new(store.clone());

    let started = Instant::now();
    let mut ids = Vec::with_capacity(RECORDS);
    for index in 0..RECORDS {
        ids.push(repo.store(workload_memory(index)).await?.id);
    }
    measurements.push(Measurement {
        phase: "write",
        operations: RECORDS,
        total_ms: elapsed_ms(started),
    });

    let started = Instant::now();
    for id in &ids {
        if repo.get(id).await?.is_none() {
            return Err(format!("{label}: written memory {id:?} was not readable").into());
        }
    }
    measurements.push(Measurement {
        phase: "point read",
        operations: RECORDS,
        total_ms: elapsed_ms(started),
    });

    let started = Instant::now();
    let mut rows = 0usize;
    for index in 0..SEARCHES {
        let found = repo
            .search(&MemorySearchQuery {
                phrase: Some("mitigation".to_owned()),
                limit: Some(10 + (index % 20)),
                ..MemorySearchQuery::default()
            })
            .await?;
        rows += found.len();
    }
    measurements.push(Measurement {
        phase: "phrase search",
        operations: SEARCHES,
        total_ms: elapsed_ms(started),
    });
    eprintln!("{label}: phrase search returned {rows} rows over {SEARCHES} queries");

    // Backup cost, then restore into a second, empty store of the same lane:
    // the recovery path is part of what a deployment has to afford.
    let export_dir = scratch_path(&format!("{label}-export"));
    let started = Instant::now();
    let exported = store.export_to(&export_dir).await?;
    measurements.push(Measurement {
        phase: "export",
        operations: exported.record_count,
        total_ms: elapsed_ms(started),
    });

    let started = Instant::now();
    let restore_store = SurrealStore::connect(&restore_config).await?;
    migrate(&restore_store).await?;
    let restored = restore_store.restore_from(&export_dir).await?;
    measurements.push(Measurement {
        phase: "restore",
        operations: restored.record_count,
        total_ms: elapsed_ms(started),
    });
    if !restored.verified {
        return Err(format!("{label}: restore did not verify every exported record").into());
    }

    eprintln!("{label}: {} records exported", exported.record_count);
    eprintln!(
        "{label}: restore created {} skipped {} verified {}",
        restored.created, restored.skipped, restored.verified
    );

    let _ = std::fs::remove_dir_all(&export_dir);
    Ok(measurements)
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn report(lane: &str, measurements: &[Measurement]) {
    eprintln!("--- {lane} ---");
    for measurement in measurements {
        eprintln!(
            "{lane}\t{}\t{}\tops\t{:.1}\tms\t{:.3}\tms/op",
            measurement.phase,
            measurement.operations,
            measurement.total_ms,
            measurement.per_operation_ms()
        );
    }
}

#[tokio::test]
async fn embedded_lane_qualification_workload() -> Result<(), Box<dyn std::error::Error>> {
    let path = scratch_path("embedded");
    let restore_path = scratch_path("embedded-restore");
    let measurements = run_lane(
        "embedded",
        embedded_config(path.clone(), "workload"),
        embedded_config(restore_path.clone(), "workload"),
    )
    .await?;
    report("embedded", &measurements);

    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(restore_path);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a pinned SurrealDB server; run explicitly with --ignored"]
async fn remote_lane_qualification_workload() -> Result<(), Box<dyn std::error::Error>> {
    let database = format!("qualification_{}", Uuid::new_v4().simple());
    let restore_database = format!("{database}_restore");
    let config = remote_config(&database);
    let endpoint = config.endpoint.clone();

    // Probe before claiming anything: an unreachable server means SKIPPED, not
    // a silent pass and not a fabricated measurement.
    match SurrealStore::connect(&config).await {
        Ok(store) => {
            let _ = store.shutdown().await;
        }
        Err(error) => {
            eprintln!("remote lane SKIPPED: no server at {endpoint} ({error})");
            return Ok(());
        }
    }

    let measurements = run_lane(
        "remote",
        remote_config(&database),
        remote_config(&restore_database),
    )
    .await?;
    report("remote", &measurements);
    Ok(())
}
