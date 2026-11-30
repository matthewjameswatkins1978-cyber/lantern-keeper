//! LK-QW-DDL-CHECK repair: receipt and authority writes must surface
//! statement-level rejections.
//!
//! `Query::await` reports transport and parse failures only. A statement the
//! server rejects inside a successful transport arrives in the response, so a
//! write path that drops that response returns `Ok` and the caller records a
//! write that does not exist. The epistemic and bounded stores already carry
//! guards for exactly this (`refuse_statements`, `take_errors`); this file
//! proves the receipt and authority stores now do too.
//!
//! Forcing the rejection honestly is the interesting part: every domain layer
//! pre-checks what it owns (receipt append verifies ids, the authority ledger
//! owns revocation ids), so a duplicate-id CREATE never reaches the statement
//! layer on those paths. The lever used here is therefore schema-level and
//! test-local: tighten `payload` to `TYPE int` on the
//! disposable store, so the next otherwise-valid CREATE carries a string into
//! an int field — a statement rejection after a successful transport, with the
//! typed guard required to surface it. Grant issuance has no id pre-check, so
//! the duplicate-CREATE lever applies there directly (the inventory's
//! loopback method).
//!
//! Out of scope by agreement: migrations and relation writes (claimed by the
//! bootstrap owner, landing with LK-12B), retrieval integration, live
//! migration. See docs/lk-qw-ddl-check.md.

use chrono::Utc;
use lighting_core::{
    ActionId, AuthorityGrant, AuthorityGrantId, AuthorityRevocation, AuthorityRevocationId,
    AuthorityScope, EpisodeId, ExecutionReceipt, PrincipalId, ReceiptDecision, ReceiptId,
};
use lighting_store_surreal::{
    StoreConfig, SurrealAuthorityError, SurrealAuthorityRepository, SurrealReceiptError,
    SurrealReceiptRepository, SurrealStore,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-stmt-ra-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "statement_authority_receipt".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn receipt(id: &str) -> ExecutionReceipt {
    ExecutionReceipt {
        receipt_id: ReceiptId::new(id.to_owned()).unwrap(),
        action_id: ActionId::new("test.action").unwrap(),
        capability_id: "test.capability".to_owned(),
        capability_version: "1".to_owned(),
        principal_id: PrincipalId::new("agent:test").unwrap(),
        decision: ReceiptDecision::Allow,
        grant_id: None,
        approval_id: None,
        scope: AuthorityScope(BTreeMap::new()),
        project_id: None,
        trail_id: None,
        requested_at: Utc::now(),
        decided_at: Utc::now(),
        executed: false,
        outcome: None,
        result_ref: None,
        reason_code: None,
        previous_receipt_hash: None,
        receipt_hash: String::new(),
    }
}

fn grant(id: &str) -> AuthorityGrant {
    AuthorityGrant {
        id: AuthorityGrantId::new(id).unwrap(),
        issuer_principal_id: PrincipalId::new("human:test").unwrap(),
        delegate_principal_id: PrincipalId::new("agent:test").unwrap(),
        capability_id: "test.capability".to_owned(),
        capability_version: "1".to_owned(),
        scope: AuthorityScope(BTreeMap::new()),
        issued_at: Utc::now(),
        expires_at: None,
        source_episode_id: EpisodeId::new("episode-stmt").unwrap(),
        authenticated_session_id: "session-stmt".to_owned(),
        constraints: BTreeMap::new(),
        created_at: Utc::now(),
    }
}

fn revocation(id: &str, grant_id: AuthorityGrantId) -> AuthorityRevocation {
    AuthorityRevocation {
        id: AuthorityRevocationId::new(id).unwrap(),
        grant_id,
        issuer_principal_id: PrincipalId::new("human:test").unwrap(),
        source_episode_id: EpisodeId::new("episode-stmt-revoke").unwrap(),
        authenticated_session_id: "session-stmt".to_owned(),
        revoked_at: Utc::now(),
    }
}

/// Raw row count: the repository's `list` decodes payloads, which the schema
/// lever deliberately breaks, so counting must not depend on them.
async fn count(store: &SurrealStore, table: &str) -> i64 {
    let mut response = store
        .query(format!("SELECT count() FROM {table} GROUP ALL"))
        .await
        .expect("count query");
    if let Some((_, error)) = response.take_errors().into_iter().next() {
        panic!("count query statement failed: {error}");
    }
    let records: Vec<surrealdb::types::Object> = response.take(0).expect("count rows");
    records
        .into_iter()
        .next()
        .and_then(|object| {
            object
                .get("count")
                .and_then(|value| value.clone().into_t::<i64>().ok())
        })
        .unwrap_or_default()
}

/// Tighten `payload` to an int column on the disposable store. Returns after
/// asserting both statements applied, so a no-op lever fails loudly here
/// instead of letting the rejection silently succeed later.
async fn tighten_payload(store: &SurrealStore, table: &str) {
    for statement in [
        format!("REMOVE FIELD payload ON {table}"),
        format!("DEFINE FIELD payload ON {table} TYPE int"),
    ] {
        let mut response = store.query(statement.clone()).await.expect("lever query");
        if let Some((_, error)) = response.take_errors().into_iter().next() {
            panic!("schema lever {statement:?} failed: {error}");
        }
    }
}

#[tokio::test]
async fn receipt_append_surfaces_statement_rejection_without_persisting()
-> Result<(), Box<dyn std::error::Error>> {
    let path = test_path();
    let config = embedded_config(path);
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    let receipts = SurrealReceiptRepository::new(store.clone());
    receipts.migrate().await?;

    // Tighten FIRST, on the empty table: compat level 4 refuses to retype a
    // populated SCHEMAFULL table, and with no rows the domain pre-checks
    // (id existence, hash validity, chain links) all pass for a fresh sealed
    // receipt — so only the statement itself can fail.
    tighten_payload(&store, "receipt").await;
    let rejected = receipt("receipt-rejected").seal(None)?;
    let rejection = receipts.append(rejected).await;
    match rejection {
        Err(SurrealReceiptError::StatementRejected { context, .. }) => {
            assert_eq!(context, "append_receipt")
        }
        other => panic!("expected StatementRejected, got {other:?}"),
    }
    assert_eq!(
        count(&store, "receipt").await,
        0,
        "the rejected append must not persist a row"
    );

    // Restore the column (table still empty), then prove the happy path is
    // unharmed by the guard: chain-valid, hash-sealed receipts persist.
    for statement in [
        "REMOVE FIELD payload ON receipt",
        "DEFINE FIELD payload ON receipt TYPE string",
    ] {
        let mut response = store.query(statement).await.expect("restore query");
        if let Some((_, error)) = response.take_errors().into_iter().next() {
            panic!("restore lever {statement:?} failed: {error}");
        }
    }
    let first = receipt("receipt-1").seal(None)?;
    let first_hash = first.receipt_hash.clone();
    receipts.append(first).await?;
    let second = receipt("receipt-2").seal(Some(first_hash))?;
    receipts.append(second).await?;
    assert_eq!(
        count(&store, "receipt").await,
        2,
        "happy path persists after restore"
    );
    Ok(())
}

#[tokio::test]
async fn authority_writes_surface_statement_rejection_without_persisting()
-> Result<(), Box<dyn std::error::Error>> {
    let path = test_path();
    let config = embedded_config(path);
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    let authority = SurrealAuthorityRepository::new(store.clone());
    authority.migrate().await?;

    authority.issue_grant(&grant("grant-a")).await?;
    authority.issue_grant(&grant("grant-b")).await?;
    assert_eq!(
        authority.list_grants().await?.len(),
        2,
        "grant happy path persists"
    );

    // Grant issuance has no id pre-check, so the inventory's loopback method
    // applies directly: a duplicate CREATE id is rejected after a successful
    // transport, and the typed guard must surface it.
    let rejection = authority.issue_grant(&grant("grant-a")).await;
    match rejection {
        Err(SurrealAuthorityError::StatementRejected { context, .. }) => {
            assert_eq!(context, "issue_grant")
        }
        other => panic!("expected StatementRejected, got {other:?}"),
    }
    assert_eq!(
        authority.list_grants().await?.len(),
        2,
        "the rejected grant must not persist a row"
    );

    // Revocation ids are owned by the authority ledger's domain check, so the
    // schema lever forces the statement rejection instead (happy-path revoke
    // is already covered by the service authority tests).
    tighten_payload(&store, "authority_revocation").await;
    let rejection = authority
        .revoke_grant(&revocation(
            "revoke-stmt",
            AuthorityGrantId::new("grant-a").unwrap(),
        ))
        .await;
    match rejection {
        Err(SurrealAuthorityError::StatementRejected { context, .. }) => {
            assert_eq!(context, "revoke_grant")
        }
        other => panic!("expected StatementRejected, got {other:?}"),
    }
    assert_eq!(
        count(&store, "authority_revocation").await,
        0,
        "the rejected revocation must not persist a row"
    );
    Ok(())
}
