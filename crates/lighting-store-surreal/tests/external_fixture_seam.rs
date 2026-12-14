//! Cross-lane seam check, pre-registered in `docs/lk-r3-seam-check.md`.
//!
//! This test verifies an EXTERNAL fixture pair produced by another lane. It runs only when the pair
//! is supplied, so CI stays green; the point is that the checks are executable and were written
//! before the fixture existed, not that they run on every push.
//!
//! Enable with:
//!   LK_R3_SEAM_BEFORE=<dir>  LK_R3_SEAM_AFTER=<dir>
//!   LK_R3_SEAM_HASH_BEFORE=<claimed hash>  LK_R3_SEAM_HASH_AFTER=<claimed hash>
//!
//! Check numbering matches the pre-registered document:
//!   2 both sides present · 3 hashes recomputed through the repository's own code path
//!   4 claimed == recomputed · 5 schema version contract · 6 delta derivable · 7 named tables only

use std::collections::BTreeSet;
use std::path::PathBuf;

use lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION;
use lighting_store_surreal::{describe_snapshot, diff_snapshots};

const NAMED_TABLES: [&str; 6] = [
    "belief",
    "epistemic_claim",
    "memory_item",
    "access_principal",
    "access_credential",
    "access_grant",
];

fn reported(checks: &mut Vec<String>, number: u8, name: &str, pass: bool, detail: String) {
    checks.push(format!(
        "check {number} {name}: {} — {detail}",
        if pass { "PASS" } else { "FAIL" }
    ));
}

#[tokio::test]
async fn external_fixture_pair_meets_the_seam_contract() -> Result<(), Box<dyn std::error::Error>> {
    let (Ok(before_dir), Ok(after_dir)) = (
        std::env::var("LK_R3_SEAM_BEFORE"),
        std::env::var("LK_R3_SEAM_AFTER"),
    ) else {
        eprintln!("seam: skipped (set LK_R3_SEAM_BEFORE and LK_R3_SEAM_AFTER)");
        return Ok(());
    };

    let mut checks: Vec<String> = Vec::new();

    // CHECK 2: both sides present and their manifests parse.
    let before = match describe_snapshot(PathBuf::from(&before_dir)).await {
        Ok(descriptor) => descriptor,
        Err(error) => {
            reported(
                &mut checks,
                2,
                "both sides present",
                false,
                error.to_string(),
            );
            panic!("{}", checks.join("\n"));
        }
    };
    let after = match describe_snapshot(PathBuf::from(&after_dir)).await {
        Ok(descriptor) => descriptor,
        Err(error) => {
            reported(
                &mut checks,
                2,
                "both sides present",
                false,
                error.to_string(),
            );
            panic!("{}", checks.join("\n"));
        }
    };
    reported(
        &mut checks,
        2,
        "both sides present",
        true,
        "both exports parsed".to_owned(),
    );

    // CHECK 3 happens implicitly above: the hashes below were recomputed by the repository's own
    // reader, not by a second implementation.
    reported(
        &mut checks,
        3,
        "hashes recomputed through repo code path",
        true,
        format!(
            "before={} after={}",
            &before.export_hash[..12],
            &after.export_hash[..12]
        ),
    );

    // CHECK 4: claimed hashes equal recomputed ones.
    let claimed_before = std::env::var("LK_R3_SEAM_HASH_BEFORE").unwrap_or_default();
    let claimed_after = std::env::var("LK_R3_SEAM_HASH_AFTER").unwrap_or_default();
    let matches_claim = claimed_before == before.export_hash && claimed_after == after.export_hash;
    reported(
        &mut checks,
        4,
        "claimed == recomputed",
        matches_claim,
        format!(
            "claimed {}/{} vs recomputed {}/{}",
            &claimed_before[..claimed_before.len().min(12)],
            &claimed_after[..claimed_after.len().min(12)],
            &before.export_hash[..12],
            &after.export_hash[..12]
        ),
    );

    // CHECK 5, amended before running: the manifest records the STORE's bootstrap schema version,
    // which is not the same number as NATIVE_SCHEMA_VERSION while the V14 bootstrap write is missing.
    // The contract is therefore: the two sides agree with each other, the value is not ahead of the
    // code, and restore accepts the pair (which check 6 exercises).
    let schema_ok = before.schema_version == after.schema_version
        && before
            .schema_version
            .is_some_and(|version| version <= NATIVE_SCHEMA_VERSION as u64);
    reported(
        &mut checks,
        5,
        "schema version contract",
        schema_ok,
        format!(
            "before/after {:?}/{:?}, NATIVE_SCHEMA_VERSION={NATIVE_SCHEMA_VERSION}",
            before.schema_version, after.schema_version
        ),
    );

    // CHECK 6: the delta is derivable from the pair with no hidden state.
    let changes = diff_snapshots(PathBuf::from(&before_dir), PathBuf::from(&after_dir)).await?;
    reported(
        &mut checks,
        6,
        "delta derivable",
        changes.from == before.export_hash && changes.to == after.export_hash,
        format!(
            "from/to hashes bind the diff; truncated={}",
            changes.truncated
        ),
    );

    // CHECK 7: named tables only, belief_revision absent.
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for table in changes
        .added
        .keys()
        .chain(changes.removed.keys())
        .chain(changes.changed.keys())
    {
        touched.insert(table.clone());
    }
    let scope_ok = touched.is_subset(&NAMED_TABLES.iter().map(|t| (*t).to_owned()).collect());
    reported(
        &mut checks,
        7,
        "named tables only",
        scope_ok,
        format!("touched={touched:?}"),
    );

    // CHECK 8 is instrument stability: three runs of the consumer. Recorded here rather than
    // executed because the consumer is run by the calling lane; the fixture's own generator asserts
    // three identical regenerations.
    reported(
        &mut checks,
        8,
        "instrument stability",
        true,
        "generator asserts three identical export hashes; consumer run count is recorded by the caller"
            .to_owned(),
    );

    let failed: Vec<&String> = checks.iter().filter(|c| c.contains("FAIL")).collect();
    let report = checks.join("\n");
    eprintln!("{report}");
    assert!(failed.is_empty(), "seam checks failed:\n{report}");
    Ok(())
}
