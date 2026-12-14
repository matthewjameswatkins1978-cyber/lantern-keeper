//! LK-R3-SCHEMA-GATE roundtrip: a REAL `lighting restore` of an export that
//! carries access-plane and bridge rows, exercised through the CLI binary
//! (`CARGO_BIN_EXE_lighting`) so the subject under test is restore_data's
//! exact migration chain, not a test-local shortcut.
//!
//! Lucy's dispatch (LUCY-LK-SCHEMA-RESTORE-HINTS-20261214): establish the
//! real CLI roundtrip for access/bridge rows — role, expiry, revocation,
//! replay — and confirm schema constraints/indexes exist IMMEDIATELY after
//! restore. Manifest-parsing is reviewed separately by GLM; this file owns
//! the restore-path half.
//!
//! Sections (clearly separated per the review agreement):
//!   A. fixture build — full canonical chain, identity rows with explicit
//!      roles, an active and a revoked credential, grants, bridge intents;
//!   B. decision baseline — authorization decisions recorded BEFORE export;
//!   C. export — fenced, so fence semantics are asserted too;
//!   D. CLI restore — the subject under test;
//!   E. post-restore constraints — DDL present immediately after restore;
//!   F. decision survival — every baseline decision replays identically;
//!   G. replay — second restore is additive-idempotent
//!      (`created == 0 AND skipped == N AND verified == true`).

use std::path::PathBuf;
use std::process::Command;

use chrono::Utc;
use lighting_core::identity::{
    Access, AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState,
    ScopeGrant, credential_fingerprint,
};
use lighting_core::{BridgeClaimResult, BridgeIntentRepository, PrincipalId, Scope};
use lighting_store_surreal::{
    StoreConfig, SurrealBridgeIntentRepository, SurrealIdentityRepository, SurrealStore,
};
use uuid::Uuid;

/// 3 principals + 3 credentials + 3 grants + 2 bridge intents.
const FIXTURE_ROWS: usize = 11;
const ALICE_SECRET: &str = "synthetic-secret-alice";
const BOB_SECRET: &str = "synthetic-secret-bob";
const CAROL_SECRET: &str = "synthetic-secret-carol";
const FENCE_ID: &str = "r3d-roundtrip-fence";

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-r3d-roundtrip-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "r3d_restore_roundtrip".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn principal_id(name: &str) -> PrincipalId {
    PrincipalId::new(name).expect("principal id")
}

/// The full canonical chain — the same set restore_data now runs, so the
/// source store's schema matches what the restore target will get.
async fn run_full_chain(store: &SurrealStore) -> Result<(), Box<dyn std::error::Error>> {
    store.initialise_schema().await?;
    lighting_store_surreal::SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(())
}

/// One authorization decision, reduced to a stable comparable string:
/// granted decisions carry the principal, refusals carry the error text.
/// Async by construction — blocking a handle from inside the runtime would
/// panic, and the decisions are read sequentially anyway.
async fn decision(
    repository: &SurrealIdentityRepository,
    secret: &str,
    scope: &Scope,
    access: Access,
) -> String {
    match repository.authorize(secret, scope, access).await {
        Ok(caller) => format!("granted:{}", caller.principal),
        Err(error) => format!("refused:{error}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_restore_roundtrips_access_and_bridge_rows() -> Result<(), Box<dyn std::error::Error>> {
    // ---- A. fixture build -------------------------------------------------
    let source_path = scratch("source");
    let export_path = scratch("export");
    let target_path = scratch("target");
    let cwd = scratch("cwd");
    std::fs::create_dir_all(&cwd)?;

    let source = SurrealStore::connect(&embedded_config(source_path.clone(), "source")).await?;
    run_full_chain(&source).await?;
    let identity = SurrealIdentityRepository::new(source.clone());

    let lantern = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);

    for (name, secret, role) in [
        ("alice", ALICE_SECRET, PrincipalRole::Ordinary),
        ("bob", BOB_SECRET, PrincipalRole::Steward),
        ("carol", CAROL_SECRET, PrincipalRole::Ordinary),
    ] {
        identity
            .upsert_principal(&AccessPrincipal {
                role,
                id: principal_id(name),
                state: PrincipalState::Active,
                revision: 1,
                updated_at: Utc::now(),
            })
            .await?;
        identity
            .bind_credential(&Credential {
                token_sha256: credential_fingerprint(secret)?,
                principal: principal_id(name),
                state: CredentialState::Active,
                created_at: Utc::now(),
                revoked_at: None,
            })
            .await?;
    }
    identity
        .set_grant(
            &principal_id("alice"),
            &ScopeGrant::new(lantern.clone(), true, true)?,
        )
        .await?;
    identity
        .set_grant(
            &principal_id("bob"),
            &ScopeGrant::new(other.clone(), true, false)?,
        )
        .await?;
    identity
        .set_grant(
            &principal_id("carol"),
            &ScopeGrant::new(lantern.clone(), true, false)?,
        )
        .await?;

    // Bridge intents: one left CLAIMED, one claimed with the same shape a
    // second call would find — both rows must roundtrip.
    let bridge = SurrealBridgeIntentRepository::new(source.clone());
    bridge
        .claim("intent-r3d-001", "commit-aaa", "digest-111", "sync")
        .await?;
    bridge
        .claim("intent-r3d-002", "commit-bbb", "digest-222", "prune")
        .await?;

    // Revocation is part of the fixture state that must survive.
    let carol_fingerprint = credential_fingerprint(CAROL_SECRET)?;
    assert!(
        identity.revoke_credential(&carol_fingerprint).await?,
        "carol's credential must revoke"
    );

    // ---- B. decision baseline (before export) -----------------------------
    let baseline = [
        decision(&identity, ALICE_SECRET, &lantern, Access::Write).await,
        decision(&identity, BOB_SECRET, &lantern, Access::Read).await,
        decision(&identity, BOB_SECRET, &other, Access::Read).await,
        decision(&identity, CAROL_SECRET, &lantern, Access::Read).await,
    ];
    assert!(baseline[0].starts_with("granted:"), "{}", baseline[0]);
    assert!(baseline[1].starts_with("refused:"), "{}", baseline[1]);
    assert!(baseline[2].starts_with("granted:"), "{}", baseline[2]);
    assert!(
        baseline[3].starts_with("refused:"),
        "revoked carol must be refused before export: {}",
        baseline[3]
    );

    // ---- C. export (fenced, so fence semantics are asserted) --------------
    let summary = source.export_fenced_to(&export_path, FENCE_ID).await?;
    assert_eq!(
        summary.record_counts.get("access_principal"),
        Some(&3),
        "three principals in the export"
    );
    assert_eq!(summary.record_counts.get("access_credential"), Some(&3));
    assert_eq!(summary.record_counts.get("access_grant"), Some(&3));
    assert_eq!(
        summary.record_counts.get("bridge_intent"),
        Some(&2),
        "both bridge intents in the export"
    );
    drop(source);

    // ---- D. CLI restore (the subject under test) --------------------------
    let first = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &target_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "target")
        .args(["restore", export_path.to_str().expect("utf-8 path")])
        .output()?;
    assert!(
        first.status.success(),
        "restore must succeed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout).into_owned();
    let first_json_start = first_stdout
        .find('{')
        .ok_or("restore printed no JSON summary")?;
    let first_json_end = first_stdout
        .rfind('}')
        .ok_or("restore printed no JSON summary")?;
    let first_summary: serde_json::Value =
        serde_json::from_str(&first_stdout[first_json_start..=first_json_end])?;
    assert_eq!(
        first_summary["created"].as_u64(),
        Some(FIXTURE_ROWS as u64),
        "every fixture row restored exactly once: {first_summary}"
    );
    assert_eq!(first_summary["skipped"].as_u64(), Some(0));
    assert_eq!(
        first_summary["verified"].as_bool(),
        Some(true),
        "restore must verify every exported record id"
    );
    assert_eq!(
        first_summary["fenced"].as_bool(),
        Some(true),
        "a fenced export restores with fence state reported"
    );
    assert_eq!(
        first_summary["fence_id"].as_str(),
        Some(FENCE_ID),
        "the fence id survives the roundtrip"
    );

    // ---- E. post-restore constraints (immediately after restore) ----------
    let target = SurrealStore::connect(&embedded_config(target_path.clone(), "target")).await?;
    for (table, must_contain) in [
        ("access_principal", "role"),
        ("access_credential", "token_sha256"),
        ("access_grant", "principal"),
        ("bridge_intent", "intent_id"),
    ] {
        let mut response = target.query(format!("INFO FOR TABLE {table}")).await?;
        let info = response
            .take(0)
            .map(|values: Vec<serde_json::Value>| values)
            .unwrap_or_default();
        let table_info = info
            .first()
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let fields = table_info.get("fields").cloned().unwrap_or_default();
        assert!(
            fields.get(must_contain).is_some(),
            "table {table} must define field {must_contain} immediately after restore; got {table_info}"
        );
    }
    // Indexes that restore must have applied, not just tables.
    let mut response = target.query("INFO FOR TABLE access_credential").await?;
    let info = response
        .take(0)
        .map(|values: Vec<serde_json::Value>| values)
        .unwrap_or_default();
    let indexes = info
        .first()
        .and_then(|table| table.get("indexes"))
        .cloned()
        .unwrap_or_default();
    assert!(
        indexes.get("access_credential_token").is_some(),
        "the credential token UNIQUE index must exist after restore; got {indexes}"
    );

    // ---- F. decision survival ---------------------------------------------
    let identity_target = SurrealIdentityRepository::new(target.clone());
    let replayed = [
        decision(&identity_target, ALICE_SECRET, &lantern, Access::Write).await,
        decision(&identity_target, BOB_SECRET, &lantern, Access::Read).await,
        decision(&identity_target, BOB_SECRET, &other, Access::Read).await,
        decision(&identity_target, CAROL_SECRET, &lantern, Access::Read).await,
    ];
    assert_eq!(
        baseline, replayed,
        "every authorization decision must survive the roundtrip byte-for-byte"
    );

    // The bridge row must still be there with its original digests: a second
    // claim with matching digests reports Existing, not Claimed.
    let bridge_target = SurrealBridgeIntentRepository::new(target.clone());
    let claim = bridge_target
        .claim("intent-r3d-001", "commit-aaa", "digest-111", "sync")
        .await?;
    assert!(
        matches!(claim, BridgeClaimResult::Existing { .. }),
        "the first bridge intent must survive with matching digests, got {claim:?}"
    );

    // ---- G. replay: additive-idempotent -----------------------------------
    // The embedded store is single-process: drop the clones, then shut the
    // connection down explicitly. Relying on drop alone left the LOCK held
    // on Linux CI (the replay failed with "already locked"), so the crate's
    // own shutdown() is the deterministic cross-platform release.
    drop(identity_target);
    drop(bridge_target);
    target.shutdown().await?;
    let second = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &target_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "target")
        .args(["restore", export_path.to_str().expect("utf-8 path")])
        .output()?;
    assert!(
        second.status.success(),
        "second restore must succeed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_stdout = String::from_utf8_lossy(&second.stdout).into_owned();
    let second_json_start = second_stdout
        .find('{')
        .ok_or("second restore printed no JSON summary")?;
    let second_json_end = second_stdout
        .rfind('}')
        .ok_or("second restore printed no JSON summary")?;
    let second_summary: serde_json::Value =
        serde_json::from_str(&second_stdout[second_json_start..=second_json_end])?;
    assert_eq!(
        second_summary["created"].as_u64(),
        Some(0),
        "replay must create nothing: {second_summary}"
    );
    assert_eq!(
        second_summary["skipped"].as_u64(),
        Some(FIXTURE_ROWS as u64),
        "replay must skip every existing row: {second_summary}"
    );
    assert_eq!(
        second_summary["verified"].as_bool(),
        Some(true),
        "replay must still verify: {second_summary}"
    );

    // And the decisions are unchanged after replay too.
    let target_again =
        SurrealStore::connect(&embedded_config(target_path.clone(), "target")).await?;
    let identity_again = SurrealIdentityRepository::new(target_again.clone());
    let replayed_again = [
        decision(&identity_again, ALICE_SECRET, &lantern, Access::Write).await,
        decision(&identity_again, BOB_SECRET, &lantern, Access::Read).await,
        decision(&identity_again, BOB_SECRET, &other, Access::Read).await,
        decision(&identity_again, CAROL_SECRET, &lantern, Access::Read).await,
    ];
    assert_eq!(baseline, replayed_again);
    target_again.shutdown().await?;
    let _ = std::fs::remove_dir_all(&source_path);
    let _ = std::fs::remove_dir_all(&export_path);
    let _ = std::fs::remove_dir_all(&target_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}

/// Direct high-version migration (`SurrealIdentityRepository::migrate()` alone)
/// stamps `NATIVE_SCHEMA_VERSION` (14) as the highest applied label, but MUST
/// NOT cause `lighting doctor --json` to report `schema_state: "full"` or
/// `status: "OK"` while earlier canonical tables are absent. Once the remaining
/// canonical migrations run (reordered), doctor transitions to `full` / `OK`.
#[tokio::test(flavor = "multi_thread")]
async fn doctor_distinguishes_direct_high_version_partial_from_full_schema()
-> Result<(), Box<dyn std::error::Error>> {
    let store_path = scratch("doctor-partial-high");
    let cwd = scratch("doctor-cwd");
    std::fs::create_dir_all(&cwd)?;

    // 1. Run ONLY initialise_schema + identity migrate (stamps 14, leaves core tables absent).
    let store = SurrealStore::connect(&embedded_config(store_path.clone(), "doctor_gate")).await?;
    store.initialise_schema().await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    store.shutdown().await?;

    let partial_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "doctor_gate")
        .args(["doctor", "--json"])
        .output()?;
    assert!(
        partial_out.status.success(),
        "doctor on a partial store must exit 0: {}",
        String::from_utf8_lossy(&partial_out.stderr)
    );
    let partial_stdout = String::from_utf8_lossy(&partial_out.stdout);
    let partial_report: serde_json::Value = serde_json::from_str(
        &partial_stdout[partial_stdout.find('{').ok_or("no JSON")?
            ..=partial_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert_eq!(
        partial_report["schema_version"].as_i64(),
        Some(lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION),
        "highest applied label is still recorded: {partial_report}"
    );
    assert_eq!(
        partial_report["canonical_schema_complete"].as_bool(),
        Some(false),
        "direct identity-only migrate must NOT mark canonical schema complete: {partial_report}"
    );
    assert_eq!(
        partial_report["schema_state"].as_str(),
        Some("partial"),
        "doctor must report schema_state=partial, never full: {partial_report}"
    );
    assert_eq!(
        partial_report["status"].as_str(),
        Some("PARTIAL"),
        "doctor must report status=PARTIAL, never OK: {partial_report}"
    );

    // 2. Complete the remaining canonical migrations (reordered) and re-check doctor.
    let store = SurrealStore::connect(&embedded_config(store_path.clone(), "doctor_gate")).await?;
    lighting_store_surreal::SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealAuthorityRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealReceiptRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealBridgeIntentRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    store.shutdown().await?;

    let full_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "doctor_gate")
        .args(["doctor", "--json"])
        .output()?;
    assert!(
        full_out.status.success(),
        "doctor on a full store must exit 0: {}",
        String::from_utf8_lossy(&full_out.stderr)
    );
    let full_stdout = String::from_utf8_lossy(&full_out.stdout);
    let full_report: serde_json::Value = serde_json::from_str(
        &full_stdout
            [full_stdout.find('{').ok_or("no JSON")?..=full_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert_eq!(
        full_report["schema_version"].as_i64(),
        Some(lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION)
    );
    assert_eq!(
        full_report["canonical_schema_complete"].as_bool(),
        Some(true)
    );
    assert_eq!(full_report["schema_state"].as_str(), Some("full"));
    assert_eq!(full_report["status"].as_str(), Some("OK"));

    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}
