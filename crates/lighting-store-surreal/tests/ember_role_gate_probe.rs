//! Ember end-to-end probe of the PrincipalRole stage-1 gate at fa5620ffd:
//! a REAL export directory carrying a roleless (or unparseable-role) access
//! principal, driven through write_logical_export -> restore_from. DeepSeek's
//! unit pins cover require_principal_roles() directly; this drives the path.

use std::path::PathBuf;

use lighting_core::PrincipalId;
use lighting_store_surreal::identity_store::SurrealIdentityRepository;
use lighting_store_surreal::{LogicalRecord, StoreConfig, SurrealStore, write_logical_export};
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-role-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "role_probe".to_owned();
    config.database = "probe".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(path: PathBuf) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path)).await?;
    store.initialise_schema().await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

fn principal_record(role: Option<&str>) -> LogicalRecord {
    let mut record = serde_json::json!({
        "principal": "principal:legacy",
        "state": "active",
        "revision": 1,
        "updated_at": "2026-12-10T09:12:00Z",
    });
    if let Some(role) = role {
        record["role"] = serde_json::Value::String(role.to_owned());
    }
    // Record id derived exactly as the identity store derives principal ids.
    let id = lighting_store_surreal::identity_record_key(&["principal", "principal:legacy"]);
    record["id"] = serde_json::Value::String(format!("access_principal:`{id}`"));
    LogicalRecord {
        table: "access_principal".to_owned(),
        record,
    }
}

/// R1: roleless principal in a real export directory refuses at restore.
#[tokio::test]
async fn r1_roleless_principal_export_refuses_at_restore() {
    let export_dir = scratch("roleless-export");
    write_logical_export(
        &export_dir,
        &[principal_record(None)],
        Some(14),
        "role probe",
        Some("probe-fence"),
    )
    .await
    .expect("export writes (the gate is at restore, not at write)");

    let store = open_store(scratch("roleless-store")).await.expect("store");
    let result = store.restore_from(&export_dir).await;
    let error = result.expect_err("roleless principal must refuse at restore");
    let text = error.to_string();
    eprintln!("R1 restore error: {text}");
    assert!(
        text.contains("access principal") && text.contains("operator-supplied"),
        "R1: refusal must name the record and the remedy: {text}"
    );
}

/// R2: an UNPARSEABLE role string. The restore guard checks presence only;
/// characterise whether garbage enters the store and refuses at decode.
#[tokio::test]
async fn r2_unparseable_role_characterisation() {
    let export_dir = scratch("bogusrole-export");
    write_logical_export(
        &export_dir,
        &[principal_record(Some("superuser"))],
        Some(14),
        "role probe",
        Some("probe-fence"),
    )
    .await
    .expect("export writes");

    let store = open_store(scratch("bogusrole-store")).await.expect("store");
    let restored = store.restore_from(&export_dir).await;
    match &restored {
        Ok(summary) => eprintln!(
            "R2 FINDING PIN: unparseable role RESTORED (created={})",
            summary.created
        ),
        Err(error) => eprintln!("R2 restore refused: {error}"),
    }
    // R2 REPAIR VERIFIED (f2b6f80): the guard parses with PrincipalRole::parse
    // and refuses the unrecognised value by name at restore.
    let error = restored.expect_err("R2 REGRESSION: unparseable role must refuse at restore");
    let text = error.to_string();
    assert!(
        text.contains("superuser"),
        "R2: refusal must quote the offending value: {text}"
    );

    // And nothing was written: the refusal happens before any write.
    let identity = SurrealIdentityRepository::new(store);
    let read = identity
        .principal(&PrincipalId::new("principal:legacy").expect("id"))
        .await;
    assert!(
        matches!(read, Ok(None)),
        "R2: refused restore must leave zero rows, got {read:?}"
    );
}

/// R3 positive control: explicit role restores and reads back.
#[tokio::test]
async fn r3_explicit_role_restores_and_reads() {
    let export_dir = scratch("steward-export");
    write_logical_export(
        &export_dir,
        &[principal_record(Some("steward"))],
        Some(14),
        "role probe",
        Some("probe-fence"),
    )
    .await
    .expect("export writes");
    let store = open_store(scratch("steward-store")).await.expect("store");
    let restored = store.restore_from(&export_dir).await.expect("restore");
    assert!(restored.verified);
    let identity = SurrealIdentityRepository::new(store);
    let principal = identity
        .principal(&PrincipalId::new("principal:legacy").expect("id"))
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(format!("{:?}", principal.role), "Steward");
}
