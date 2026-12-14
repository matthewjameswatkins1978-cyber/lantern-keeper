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

/// Drop guard so a spawned `lighting serve` subprocess is always terminated
/// even if an assertion panics.
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// End-to-end populated service -> export -> restore on the same explicit
/// target using `LIGHTING_PORT` (without `--service-url`):
/// proves `default_service_url()` honours `LIGHTING_PORT` in an isolated
/// subprocess, populates a live service on a non-4317 port, stops it, exports
/// the exact populated store, restores into a fresh target, and verifies the
/// populated record and schema version survive intact.
#[tokio::test(flavor = "multi_thread")]
async fn populated_service_export_restore_roundtrip_via_lighting_port()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    assert_ne!(port, 4317, "test must use a non-default port");
    let port_str = port.to_string();

    let source_path = scratch("svc-source");
    let export_path = scratch("svc-export");
    let target_path = scratch("svc-target");
    let cwd = scratch("svc-cwd");
    std::fs::create_dir_all(&cwd)?;
    let note_file = cwd.join("roundtrip-note.md");
    std::fs::write(
        &note_file,
        "# Populated Roundtrip\n\nSurvives export and restore.\n",
    )?;

    // 1. Start a live `lighting serve` on the ephemeral non-4317 LIGHTING_PORT.
    let child = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", &port_str)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &source_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_populated_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "populated")
        .env_remove("LIGHTING_SURREAL_USERNAME")
        .env_remove("LIGHTING_SURREAL_PASSWORD")
        .env_remove("LIGHTING_AUTH_MODE")
        .arg("serve")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let mut server = ChildGuard(child);

    // 2. Wait for `lighting health --json` WITHOUT `--service-url` (proving CLI
    //    follows LIGHTING_PORT instead of hitting 4317).
    let mut ready = false;
    for _ in 0..80 {
        let health = Command::new(env!("CARGO_BIN_EXE_lighting"))
            .current_dir(&cwd)
            .env("LIGHTING_PORT", &port_str)
            .args(["health", "--json"])
            .output()?;
        if health.status.success() {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(
        ready,
        "lighting serve on port {port} did not become healthy in time"
    );

    // 3. Populate via CLI `source-add` (using LIGHTING_PORT, no --service-url).
    let add_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_PORT", &port_str)
        .args([
            "source-add",
            note_file.to_str().expect("utf-8 path"),
            "--title",
            "Populated Roundtrip Note",
            "--json",
        ])
        .output()?;
    assert!(
        add_out.status.success(),
        "source-add must succeed on LIGHTING_PORT={port}: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_stdout = String::from_utf8_lossy(&add_out.stdout);
    let add_json: serde_json::Value = serde_json::from_str(
        &add_stdout
            [add_stdout.find('{').ok_or("no JSON")?..=add_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    let source_id = add_json["source_id"]
        .as_str()
        .or_else(|| add_json["source"]["id"].as_str())
        .or_else(|| add_json["id"].as_str())
        .ok_or_else(|| format!("source-add response missing source_id: {add_json}"))?
        .to_owned();

    // 4. Read back via CLI `source-show` on the same LIGHTING_PORT.
    let show_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_PORT", &port_str)
        .args(["source-show", &source_id, "--json"])
        .output()?;
    assert!(
        show_out.status.success(),
        "source-show must succeed on LIGHTING_PORT={port}: {}",
        String::from_utf8_lossy(&show_out.stderr)
    );

    // 5. Stop the service so the embedded SurrealKV lock is released cleanly.
    let _ = server.0.kill();
    let _ = server.0.wait();
    drop(server);

    // 6. Export from the exact same store path.
    let export_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &source_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_populated_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "populated")
        .args(["export", export_path.to_str().expect("utf-8 path")])
        .output()?;
    assert!(
        export_out.status.success(),
        "export must succeed: {}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    let export_stdout = String::from_utf8_lossy(&export_out.stdout);
    let export_summary: serde_json::Value = serde_json::from_str(
        &export_stdout[export_stdout.find('{').ok_or("no JSON")?
            ..=export_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert!(
        export_summary["record_count"].as_u64().unwrap_or(0) >= 1,
        "populated export must carry >= 1 record: {export_summary}"
    );
    assert!(
        export_summary["record_counts"]["source"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "populated export must carry the added source row: {export_summary}"
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(export_path.join("manifest.json"))?)?;
    assert_eq!(
        manifest["schema_version"].as_i64(),
        Some(lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION),
        "populated export manifest must carry native schema version: {manifest}"
    );

    // 7. Restore into a fresh target store and verify survival.
    let restore_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &target_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_populated_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "restored")
        .args(["restore", export_path.to_str().expect("utf-8 path")])
        .output()?;
    assert!(
        restore_out.status.success(),
        "restore must succeed: {}",
        String::from_utf8_lossy(&restore_out.stderr)
    );
    let restore_stdout = String::from_utf8_lossy(&restore_out.stdout);
    let restore_summary: serde_json::Value = serde_json::from_str(
        &restore_stdout[restore_stdout.find('{').ok_or("no JSON")?
            ..=restore_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert!(
        restore_summary["created"].as_u64().unwrap_or(0) >= 1,
        "restore must create populated records: {restore_summary}"
    );
    assert_eq!(
        restore_summary["verified"].as_bool(),
        Some(true),
        "restore must verify: {restore_summary}"
    );

    // 8. Doctor on the restored target must report full / OK.
    let doctor_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &target_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_populated_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "restored")
        .args(["doctor", "--json"])
        .output()?;
    assert!(
        doctor_out.status.success(),
        "doctor on restored target must succeed: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor_stdout = String::from_utf8_lossy(&doctor_out.stdout);
    let doctor_report: serde_json::Value = serde_json::from_str(
        &doctor_stdout[doctor_stdout.find('{').ok_or("no JSON")?
            ..=doctor_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert_eq!(doctor_report["schema_state"].as_str(), Some("full"));
    assert_eq!(
        doctor_report["canonical_schema_complete"].as_bool(),
        Some(true)
    );
    assert_eq!(doctor_report["status"].as_str(), Some("OK"));

    let _ = std::fs::remove_dir_all(&source_path);
    let _ = std::fs::remove_dir_all(&export_path);
    let _ = std::fs::remove_dir_all(&target_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}

/// Final acceptance delta: identity migration stamps 14, all canonical tables
/// exist, yet `SurrealSourceRepository::migrate()` fails because duplicate
/// fingerprints block `source_fingerprint` UNIQUE index creation.
/// `lighting doctor --json` MUST report `partial` / `PARTIAL` (never `full` /
/// `OK`) and name `source.source_fingerprint` in `missing_canonical_indexes`.
/// Once the duplicate is removed and `source` migration succeeds, doctor
/// transitions to `full` / `OK`.
#[tokio::test(flavor = "multi_thread")]
async fn doctor_refuses_full_when_canonical_unique_index_failed()
-> Result<(), Box<dyn std::error::Error>> {
    let store_path = scratch("doctor-failed-index");
    let cwd = scratch("doctor-failed-index-cwd");
    std::fs::create_dir_all(&cwd)?;

    // 1. Identity stamps 14, all other canonical migrations succeed, `source`
    //    exists with duplicate fingerprints so its UNIQUE index DDL fails.
    let store =
        SurrealStore::connect(&embedded_config(store_path.clone(), "doctor_failed_idx")).await?;
    store.initialise_schema().await?;
    SurrealIdentityRepository::new(store.clone())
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
    lighting_store_surreal::SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    lighting_store_surreal::SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    store
        .query(
            "DEFINE TABLE IF NOT EXISTS source SCHEMAFULL;
             DEFINE FIELD IF NOT EXISTS fingerprint ON source TYPE string;
             CREATE source:dup_a CONTENT { fingerprint: 'dup-fp' };
             CREATE source:dup_b CONTENT { fingerprint: 'dup-fp' };",
        )
        .await?;
    lighting_store_surreal::SurrealSourceRepository::new(store.clone())
        .migrate()
        .await
        .expect_err("source migrate must fail over duplicate fingerprints");
    store.shutdown().await?;

    // 2. Doctor MUST NOT report full / OK despite schema_version=14 and all tables present.
    let failed_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "doctor_failed_idx")
        .args(["doctor", "--json"])
        .output()?;
    assert!(
        failed_out.status.success(),
        "doctor on a partial store must exit 0: {}",
        String::from_utf8_lossy(&failed_out.stderr)
    );
    let failed_stdout = String::from_utf8_lossy(&failed_out.stdout);
    let failed_report: serde_json::Value = serde_json::from_str(
        &failed_stdout[failed_stdout.find('{').ok_or("no JSON")?
            ..=failed_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert_eq!(
        failed_report["schema_version"].as_i64(),
        Some(lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION)
    );
    assert_eq!(
        failed_report["canonical_schema_complete"].as_bool(),
        Some(false),
        "failed UNIQUE index must keep canonical_schema_complete=false: {failed_report}"
    );
    assert_eq!(
        failed_report["schema_state"].as_str(),
        Some("partial"),
        "doctor must report schema_state=partial, never full: {failed_report}"
    );
    assert_eq!(
        failed_report["status"].as_str(),
        Some("PARTIAL"),
        "doctor must report status=PARTIAL, never OK: {failed_report}"
    );
    assert_eq!(
        failed_report["missing_canonical_indexes"],
        serde_json::json!(["source.source_fingerprint"]),
        "doctor must name the missing canonical index: {failed_report}"
    );

    // 3. Remove the blocking pre-migration duplicate rows, complete `source` migration,
    //    and verify doctor -> full / OK.
    let store =
        SurrealStore::connect(&embedded_config(store_path.clone(), "doctor_failed_idx")).await?;
    store.query("DELETE source;").await?;
    lighting_store_surreal::SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    store.shutdown().await?;

    let ok_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "r3d_restore_roundtrip")
        .env("LIGHTING_SURREAL_DATABASE", "doctor_failed_idx")
        .args(["doctor", "--json"])
        .output()?;
    assert!(
        ok_out.status.success(),
        "doctor after repair must exit 0: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let ok_stdout = String::from_utf8_lossy(&ok_out.stdout);
    let ok_report: serde_json::Value = serde_json::from_str(
        &ok_stdout
            [ok_stdout.find('{').ok_or("no JSON")?..=ok_stdout.rfind('}').ok_or("no JSON")?],
    )?;
    assert_eq!(ok_report["canonical_schema_complete"].as_bool(), Some(true));
    assert_eq!(ok_report["schema_state"].as_str(), Some("full"));
    assert_eq!(ok_report["status"].as_str(), Some("OK"));
    assert!(ok_report.get("missing_canonical_indexes").is_none());

    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}
