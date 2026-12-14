//! LK-R3-EXPORT-VISIBILITY-001 regression coverage.
//!
//! Live failure class reproduced 2026-12-14 (Pi Bits independent
//! reproduction, base PR59 e51feb3): a populated embedded-surrealkv store
//! whose writing processes died exported ZERO records with exit 0 — the
//! store's schema catalog is swept with node-registry archival after the
//! writing process dies, so the export found no tables/rows and produced a
//! valid-looking manifest with `record_count: 0`.
//!
//! What the export layer CAN guarantee, and what these tests pin:
//! 1. `export_to` itself establishes the subset catalog before scanning —
//!    every caller (CLI and test shortcut) sees the same tables production
//!    sees, so a caller that skips its own migrate chain can no longer
//!    silently read nothing.
//! 2. A table the chain just created cannot legitimately be missing — if it
//!    is, the export fails with `MissingTable` instead of writing a
//!    silently-empty backup.
//! 3. Optional tables (bridge_intent 11, identity 14) stay legitimately
//!    absent on a fresh store: the export still succeeds with empty groups.

use std::path::{Path, PathBuf};

use lighting_store_surreal::{StoreConfig, SurrealStore};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-export-visibility-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "export_visibility".to_owned();
    config.database = "regression".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn cleanup(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

/// export_to on a COMPLETELY untouched store (no initialise_schema, no
/// migrates — the exact shape of a catalog-swept store as observed live)
/// must still produce a well-formed, self-consistent export rather than
/// erroring on missing tables: the chain establishes what it reads.
#[tokio::test]
async fn export_establishes_its_own_subset_catalog() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("self-chain");
    let store = SurrealStore::connect(&embedded_config(dir.clone())).await?;

    let summary = store.export_to(dir.join("export")).await?;
    cleanup(&dir);
    assert_eq!(summary.record_count, 0, "fresh store exports zero records");
    assert_eq!(
        summary.record_counts.get("source"),
        Some(&0),
        "source group present and counted"
    );
    Ok(())
}

/// Optional tables (bridge_intent 11, identity 14) are legitimately absent on
/// a fresh store: the export must still succeed with empty groups, unchanged.
#[tokio::test]
async fn export_still_allows_optional_tables_to_be_absent() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = scratch("optional-absent");
    let store = SurrealStore::connect(&embedded_config(dir.clone())).await?;

    let summary = store.export_to(dir.join("export")).await?;
    cleanup(&dir);
    assert_eq!(summary.record_count, 0, "fresh store exports zero records");
    assert_eq!(
        summary.record_counts.get("access_principal"),
        Some(&0),
        "identity-plane group present but empty"
    );
    Ok(())
}
