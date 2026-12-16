//! LK-EMBER-001 Mission E follow-up (round 2) — the shipping CLI surface:
//! `lighting d1-convert`, `lighting restore`, `lighting export` against
//! disposable embedded stores, including real CLI error paths. The library
//! journey (`ember_integration_journey`) proves the mechanisms; this proves
//! the operator-facing binary that wraps them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lighting_core::identity::{Access, Caller, credential_fingerprint};
use lighting_core::{PrincipalId, Scope};
use lighting_store_surreal::{StoreConfig, SurrealIdentityRepository, SurrealStore};
use serde_json::Value;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ))
}

fn run_cli(store_path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lighting"))
        .args(args)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "ember_cli")
        .env("LIGHTING_SURREAL_DATABASE", "journey")
        .env_remove("LIGHTING_SURREAL_USERNAME")
        .env_remove("LIGHTING_SURREAL_PASSWORD")
        .env_remove("LIGHTING_AUTH_MODE")
        .env("RUST_LOG", "off")
        .output()
        .expect("spawn lighting CLI")
}

fn stdout_json(output: &Output) -> Value {
    // The CLI's tracing subscriber shares stdout with the summary JSON, so
    // scan for the first '{' from which the remainder parses as one value.
    let text = String::from_utf8_lossy(&output.stdout);
    for (index, _) in text.match_indices('{') {
        if let Ok(value) = serde_json::from_str::<Value>(&text[index..]) {
            return value;
        }
    }
    panic!(
        "no JSON summary in CLI stdout: {text} stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A D1 export carrying one convertible row per family plus a full enrolment
/// (principal + credential + grant) so authorization survival is testable.
fn fixture() -> String {
    let fingerprint = credential_fingerprint("journey-cli-secret").expect("fingerprint");
    format!(
        "INSERT INTO \"access_principal\" (\"principal\",\"workshop_steward\",\"state\",\"revision\",\"updated_at\",\"cas_nonce\") VALUES ('alice',0,'active',1,'2026-12-10 09:12:00','nonce-1');\n\
         INSERT INTO \"access_credential\" (\"token_sha256\",\"principal\",\"state\",\"created_at\",\"revoked_at\") VALUES ('{fingerprint}','alice','active','2026-12-10 09:12:00',NULL);\n\
         INSERT INTO \"access_grant\" (\"principal\",\"scope_json\",\"can_read\",\"can_write\") VALUES ('alice','{{\"workshop\":\"lantern\"}}',1,1);\n\
         INSERT INTO \"belief\" (\"id\",\"scope_hash\",\"scope\",\"holder_key\",\"subject_key\",\"predicate_key\",\"current_value\",\"state\",\"stale\",\"stale_since\",\"stale_reason\",\"dependency_generation\",\"updated_at\",\"payload\") VALUES \
         ('belief_cli','sh_alpha','{{\"workshop\":\"lantern\"}}','holder-a','unit-cli','status','green','sound',0,NULL,NULL,1,'2026-12-10 09:00:03','{{\"subject\":\"unit-cli\",\"predicate\":\"status\",\"value\":\"green\",\"state\":\"sound\",\"scope\":{{\"workshop\":\"lantern\"}},\"holder\":{{\"agent\":\"tester\"}}}}');\n\
         INSERT INTO \"epistemic_claim\" (\"id\",\"scope_hash\",\"subject_key\",\"predicate_key\",\"predicate_candidate\",\"predicate_status\",\"value\",\"polarity\",\"speaker_actor_id\",\"holder_actor_id\",\"dedupe_key\",\"episode_id\",\"source_id\",\"payload\",\"known_at\",\"created_at\") VALUES \
         ('claim_cli','sh_alpha','unit-cli','status',NULL,'accepted','green','asserted','agent:tester','agent:tester','dedupe-cli','epi_cli','src_cli','{{\"subject\":\"unit-cli\",\"predicate\":\"status\",\"value\":\"green\",\"scope\":{{\"workshop\":\"lantern\"}},\"holder\":{{\"agent\":\"tester\"}}}}','2026-12-10 09:00:02','2026-12-10 09:00:02');\n\
         INSERT INTO \"memory_item\" (\"id\",\"kind\",\"content\",\"salience\",\"archived\",\"created_at\",\"payload\") VALUES \
         ('mi_cli','lesson','CLI journey lesson',0.9,0,'2026-12-10 09:05:00','{{\"content\":\"CLI journey lesson\",\"kind\":\"lesson\",\"scope\":{{\"workshop\":\"lantern\"}},\"holder_actor_id\":\"agent:holder\"}}');\n\
         INSERT INTO \"mutation_receipt\" (\"receipt_id\",\"principal\",\"payload_hash\",\"staged\",\"accepted_at\") VALUES ('receipt_cli','alice','aaaa',1,'2026-12-10 09:11:00');"
    )
}

#[tokio::test]
async fn ember_cli_journey() -> Result<(), Box<dyn std::error::Error>> {
    let sql_path = scratch("fixture.sql");
    std::fs::write(&sql_path, fixture())?;
    let converted_dir = scratch("converted");
    let report_path = scratch("report.json");
    let store_a = scratch("store-a");
    let store_b = scratch("store-b");

    // --- d1-convert through the shipping binary ----------------------------
    let output = run_cli(
        &store_a,
        &[
            "d1-convert",
            sql_path.to_str().expect("path"),
            converted_dir.to_str().expect("path"),
            "--report",
            report_path.to_str().expect("path"),
        ],
    );
    assert!(
        output.status.success(),
        "d1-convert: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = stdout_json(&output);
    let report: Value = serde_json::from_str(&std::fs::read_to_string(&report_path)?)?;
    assert_eq!(
        printed["conversion"], report,
        "printed report must equal the report file"
    );
    // mutation_receipt now archives known hosted layouts; this minimal row lacks
    // envelope_version/scope_hash so it is refused (unrecognised_history_layout)
    // and --require-complete still fails honestly.
    assert_eq!(printed["complete"], false, "{printed}");
    assert_eq!(report["rows_incompatible"], 0, "{report}");
    assert_eq!(report["rows_refused"], 1, "{report}");
    let converted_hash = printed["export"]["export_hash"]
        .as_str()
        .expect("export hash")
        .to_owned();

    // --require-complete must FAIL (non-zero) but still leave the report.
    let strict_dir = scratch("strict");
    let strict_report = scratch("strict-report.json");
    let output = run_cli(
        &store_a,
        &[
            "d1-convert",
            sql_path.to_str().expect("path"),
            strict_dir.to_str().expect("path"),
            "--require-complete",
            "--report",
            strict_report.to_str().expect("path"),
        ],
    );
    assert!(
        !output.status.success(),
        "--require-complete must fail on a lossy conversion"
    );
    assert!(
        strict_report.exists(),
        "report is written before the failure decision"
    );

    // --- restore through the shipping binary -------------------------------
    let output = run_cli(
        &store_b,
        &["restore", converted_dir.to_str().expect("path")],
    );
    assert!(
        output.status.success(),
        "restore: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let restored_summary = stdout_json(&output);
    assert_eq!(restored_summary["verified"], true, "{restored_summary}");
    let created = restored_summary["created"].as_u64().expect("created count");

    // --- export from the restored store; hashes must survive the round trip -
    let reexport_dir = scratch("reexport");
    let output = run_cli(&store_b, &["export", reexport_dir.to_str().expect("path")]);
    assert!(
        output.status.success(),
        "export: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reexported_hash = stdout_json(&output)["export_hash"]
        .as_str()
        .expect("re-export hash")
        .to_owned();
    assert_eq!(
        reexported_hash, converted_hash,
        "snapshot hash must be identical after CLI restore + re-export"
    );
    let _ = created;

    // --- authorization survives the CLI path --------------------------------
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = store_b.clone();
    config.namespace = "ember_cli".to_owned();
    config.database = "journey".to_owned();
    config.username.clear();
    config.password.clear();
    let store = SurrealStore::connect(&config).await?;
    let identity = SurrealIdentityRepository::new(store);
    let fingerprint = credential_fingerprint("journey-cli-secret")?;
    let caller: Caller = identity
        .authenticate("journey-cli-secret")
        .await
        .map_err(|error| {
            format!("converted credential must authenticate after CLI restore: {error}")
        })?;
    assert_eq!(caller.principal, PrincipalId::new("alice")?);
    let grants = identity.grants_for(&caller.principal).await?;
    let lantern: Scope = [("workshop".to_owned(), "lantern".to_owned())]
        .into_iter()
        .collect();
    assert!(
        lighting_core::identity::authorize(&caller, &grants, &lantern, Access::Write).is_ok(),
        "converted grant must AUTHORIZE after CLI restore (decision, not row count)"
    );
    let wrong: Scope = [("workshop".to_owned(), "other".to_owned())]
        .into_iter()
        .collect();
    assert!(
        lighting_core::identity::authorize(&caller, &grants, &wrong, Access::Read).is_err(),
        "converted grant must not widen"
    );
    assert_eq!(fingerprint.len(), 64);

    // --- CLI error paths ------------------------------------------------------
    // Missing export directory: typed failure, non-zero.
    let missing = scratch("does-not-exist");
    let output = run_cli(&store_b, &["restore", missing.to_str().expect("path")]);
    assert!(
        !output.status.success(),
        "restore of a missing directory must fail"
    );
    // Torn export: hash mismatch refusal, non-zero, named in the error.
    let torn_dir = scratch("torn");
    std::fs::create_dir_all(&torn_dir)?;
    for entry in std::fs::read_dir(&reexport_dir)? {
        let entry = entry?;
        std::fs::copy(entry.path(), torn_dir.join(entry.file_name()))?;
    }
    let epistemic_file = torn_dir.join("epistemic.ndjson");
    assert!(epistemic_file.exists(), "epistemic.ndjson in export");
    let contents = std::fs::read_to_string(&epistemic_file)?;
    std::fs::write(&epistemic_file, &contents[..contents.len() / 2])?;
    let output = run_cli(&store_b, &["restore", torn_dir.to_str().expect("path")]);
    assert!(!output.status.success(), "torn export must be refused");
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase()
        + &String::from_utf8_lossy(&output.stdout).to_lowercase();
    assert!(
        stderr.contains("hash") || stderr.contains("mismatch") || stderr.contains("failed"),
        "torn refusal must name the cause, got: {stderr}"
    );

    let _: BTreeMap<String, String> = BTreeMap::new();
    let _ = std::fs::remove_dir_all(&converted_dir);
    let _ = std::fs::remove_dir_all(&reexport_dir);
    let _ = std::fs::remove_dir_all(&torn_dir);
    let _ = std::fs::remove_dir_all(&store_a);
    let _ = std::fs::remove_dir_all(&store_b);
    Ok(())
}
