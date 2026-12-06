//! ACCESS-001 §6 managed grant authority proofs: revision-CAS batches,
//! receipt-guarded follow-up statements, digest bindings, revocation and
//! regrant semantics, and fail-closed batch atomicity.
//!
//! Run against real SQLite (the engine D1 exposes). The rusqlite harness
//! emulates D1 `batch()` atomicity with explicit ROLLBACK on failure,
//! matching the remember_m1 harness.

use lighting_store_d1::{
    ACCESS_SCHEMA_SQL, AccessMutationInput, BatchRefusal, REMEMBER_ATTR_SCHEMA_SQL,
    REMEMBER_SCHEMA_SQL, SCHEMA_SQL, SqlStatement, SqlValue, access_credential_state,
    access_cutover_flag, access_grants_for, access_idempotency_composite_key,
    access_principal_state, access_receipt_lookup, build_access_mutation_batch,
};
use rusqlite::{Connection, Result as SqlResult};
use serde_json::Value;

const T0: &str = "2026-01-01T00:00:00.000000000Z";
const T1: &str = "2026-01-01T00:00:01.000000000Z";

const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn open_schema() -> SqlResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_SCHEMA_SQL)?;
    conn.execute_batch(REMEMBER_ATTR_SCHEMA_SQL)?;
    conn.execute_batch(ACCESS_SCHEMA_SQL)?;
    Ok(conn)
}

fn run_batch(conn: &Connection, statements: &[SqlStatement]) -> SqlResult<()> {
    conn.execute_batch("BEGIN")?;
    let outcome = (|| -> SqlResult<()> {
        for statement in statements {
            let params: Vec<rusqlite::types::Value> = statement
                .params
                .iter()
                .map(|p| match p {
                    SqlValue::Text(text) => rusqlite::types::Value::Text(text.clone()),
                    SqlValue::Integer(int) => rusqlite::types::Value::Integer(*int),
                    SqlValue::Real(real) => rusqlite::types::Value::Real(*real),
                    SqlValue::Null => rusqlite::types::Value::Null,
                })
                .collect();
            let mut prepared = conn.prepare(&statement.sql)?;
            prepared.execute(rusqlite::params_from_iter(params))?;
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(e) => {
            conn.execute_batch("ROLLBACK")?;
            return Err(e);
        }
    }
    Ok(())
}

/// Decode a statement's rows as JSON objects keyed by column name, the
/// same view the worker sees through D1.
fn query_json(conn: &Connection, statement: &SqlStatement) -> Vec<Value> {
    let params: Vec<rusqlite::types::Value> = statement
        .params
        .iter()
        .map(|p| match p {
            SqlValue::Text(text) => rusqlite::types::Value::Text(text.clone()),
            SqlValue::Integer(int) => rusqlite::types::Value::Integer(*int),
            SqlValue::Real(real) => rusqlite::types::Value::Real(*real),
            SqlValue::Null => rusqlite::types::Value::Null,
        })
        .collect();
    let mut prepared = conn.prepare(&statement.sql).expect("prepare");
    let names: Vec<String> = prepared
        .column_names()
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let mut rows = prepared
        .query(rusqlite::params_from_iter(params))
        .expect("query");
    let mut out = Vec::new();
    while let Some(row) = rows.next().expect("row advance") {
        let mut object = serde_json::Map::new();
        for (index, name) in names.iter().enumerate() {
            let cell: rusqlite::types::Value = row.get(index).expect("cell");
            let json = match cell {
                rusqlite::types::Value::Text(text) => Value::String(text),
                rusqlite::types::Value::Integer(int) => Value::from(int),
                rusqlite::types::Value::Real(real) => Value::from(real),
                rusqlite::types::Value::Null | rusqlite::types::Value::Blob(_) => Value::Null,
            };
            object.insert(name.clone(), json);
        }
        out.push(Value::Object(object));
    }
    out
}

fn one(conn: &Connection, statement: &SqlStatement) -> Option<Value> {
    query_json(conn, statement).into_iter().next()
}

fn all(conn: &Connection, statement: &SqlStatement) -> Vec<Value> {
    query_json(conn, statement)
}

fn grant(scope: &str, can_read: bool, can_write: bool) -> (String, bool, bool) {
    (scope.to_owned(), can_read, can_write)
}

fn mutation(principal: &str, caller_key: &str, revision: i64) -> AccessMutationInput {
    let composite = access_idempotency_composite_key("pi", "access_set", caller_key);
    AccessMutationInput {
        receipt_key: composite.clone(),
        request_kind: "access_set".to_owned(),
        payload_hash: format!("payload-{caller_key}"),
        cas_nonce: format!("nonce-{caller_key}"),
        accepted_at: T0.to_owned(),
        principal: principal.to_owned(),
        expected_revision: revision,
        create_principal: false,
        set_state: None,
        grants: Vec::new(),
        bind_credentials: Vec::new(),
        revoke_credentials: Vec::new(),
        result_json: format!("{{\"principal\":\"{principal}\",\"key\":\"{caller_key}\"}}"),
    }
}

fn apply(conn: &Connection, input: &AccessMutationInput) -> SqlResult<()> {
    let statements = build_access_mutation_batch(input).expect("test mutation must build");
    run_batch(conn, &statements)
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

fn scalar_text(conn: &Connection, sql: &str) -> Option<String> {
    conn.query_row(sql, [], |row| row.get::<_, String>(0)).ok()
}

#[test]
fn schema_is_additive_and_does_not_set_cutover() {
    let conn = open_schema().expect("schema applies");
    assert_eq!(
        scalar_text(
            &conn,
            "SELECT value FROM schema_meta WHERE key = 'schema_version'"
        ),
        Some("hosted-3".to_owned())
    );
    // The owner-authorised cutover flag is never set by schema application.
    let flag = count(
        &conn,
        "SELECT COUNT(*) FROM schema_meta WHERE key = 'access_managed_cutover'",
    );
    assert_eq!(flag, 0);
    assert!(
        access_cutover_flag()
            .sql
            .starts_with("SELECT value FROM schema_meta")
    );
}

#[test]
fn create_grant_bind_applies_and_reads_back() {
    let conn = open_schema().expect("schema applies");
    let mut input = mutation("agent-alpha", "key-1", 0);
    input.create_principal = true;
    input.grants = vec![grant(r#"{"project":"lantern"}"#, true, true)];
    input.bind_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &input).expect("create applies");

    let principal = one(&conn, &access_principal_state("agent-alpha")).expect("principal row");
    assert_eq!(
        principal.get("state").and_then(Value::as_str),
        Some("active")
    );
    assert_eq!(principal.get("revision").and_then(Value::as_i64), Some(1));
    // The CAS stamped this attempt's nonce.
    assert_eq!(
        principal.get("cas_nonce").and_then(Value::as_str),
        Some("nonce-key-1")
    );

    let credential = one(&conn, &access_credential_state(DIGEST_A)).expect("credential row");
    assert_eq!(
        credential.get("principal").and_then(Value::as_str),
        Some("agent-alpha")
    );
    assert_eq!(
        credential.get("state").and_then(Value::as_str),
        Some("active")
    );

    let receipt = one(&conn, &access_receipt_lookup(&input.receipt_key)).expect("receipt row");
    assert_eq!(
        receipt.get("payload_hash").and_then(Value::as_str),
        Some("payload-key-1")
    );

    let grants = all(&conn, &access_grants_for("agent-alpha"));
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants[0].get("scope_json").and_then(Value::as_str),
        Some(r#"{"project":"lantern"}"#)
    );
    assert_eq!(grants[0].get("can_read").and_then(Value::as_i64), Some(1));
    assert_eq!(grants[0].get("can_write").and_then(Value::as_i64), Some(1));
}

#[test]
fn stale_revision_is_a_full_noop_even_when_revision_numerically_matches() {
    let conn = open_schema().expect("schema applies");
    let mut first = mutation("agent-alpha", "key-1", 0);
    first.create_principal = true;
    first.grants = vec![grant(r#"{"project":"lantern"}"#, true, true)];
    apply(&conn, &first).expect("first applies");

    // Stale caller: expects revision 0 but the store is at 1. Note that
    // 0 + 1 == 1: a revision-only guard would be satisfied by the earlier
    // mutation's state, so this test pins the receipt/nonce guards.
    let mut stale = mutation("agent-alpha", "key-2", 0);
    stale.accepted_at = T1.to_owned();
    stale.grants = vec![grant(r#"{"project":"other"}"#, false, true)];
    apply(&conn, &stale).expect("stale batch executes as no-op");

    assert!(
        one(&conn, &access_receipt_lookup(&stale.receipt_key)).is_none(),
        "stale mutation must write no receipt"
    );
    let grants = all(&conn, &access_grants_for("agent-alpha"));
    assert_eq!(grants.len(), 1, "stale mutation must not touch grants");
    assert_eq!(
        grants[0].get("scope_json").and_then(Value::as_str),
        Some(r#"{"project":"lantern"}"#)
    );
    let principal = one(&conn, &access_principal_state("agent-alpha")).expect("row");
    assert_eq!(principal.get("revision").and_then(Value::as_i64), Some(1));
    assert_eq!(
        principal.get("cas_nonce").and_then(Value::as_str),
        Some("nonce-key-1"),
        "stale mutation must not restamp the nonce"
    );
}

#[test]
fn revoked_principal_rejects_grant_only_changes_until_explicit_regrant() {
    let conn = open_schema().expect("schema applies");
    let mut create = mutation("agent-beta", "key-1", 0);
    create.create_principal = true;
    create.set_state = Some("revoked".to_owned());
    create.grants = vec![grant(r#"{"project":"lantern"}"#, true, false)];
    apply(&conn, &create).expect("create+revoke applies");

    let mut grant_only = mutation("agent-beta", "key-2", 1);
    grant_only.grants = vec![grant(r#"{"project":"lantern"}"#, true, true)];
    // A CAS miss is a silent no-op, not a SQL error.
    apply(&conn, &grant_only).expect("grant-only batch executes");
    assert!(
        one(&conn, &access_receipt_lookup(&grant_only.receipt_key)).is_none(),
        "revoked principal must not accept grant-only changes"
    );
    let principal = one(&conn, &access_principal_state("agent-beta")).expect("row");
    assert_eq!(
        principal.get("state").and_then(Value::as_str),
        Some("revoked")
    );
    let grants = all(&conn, &access_grants_for("agent-beta"));
    assert_eq!(grants.len(), 1, "revoked principal keeps its prior grants");
    assert_eq!(
        grants[0].get("can_write").and_then(Value::as_i64),
        Some(0),
        "revoked principal must not gain write via a no-op batch"
    );

    // Explicit regrant: state=active at the current revision restores access
    // under the same identity (revoke removes access, not the identity).
    let mut regrant = mutation("agent-beta", "key-3", 1);
    regrant.accepted_at = T1.to_owned();
    regrant.set_state = Some("active".to_owned());
    regrant.grants = vec![grant(r#"{"project":"lantern"}"#, true, true)];
    apply(&conn, &regrant).expect("regrant applies");
    let principal = one(&conn, &access_principal_state("agent-beta")).expect("row");
    assert_eq!(
        principal.get("state").and_then(Value::as_str),
        Some("active")
    );
    assert_eq!(principal.get("revision").and_then(Value::as_i64), Some(2));
    let grants = all(&conn, &access_grants_for("agent-beta"));
    assert_eq!(grants[0].get("can_write").and_then(Value::as_i64), Some(1));
}

#[test]
fn duplicate_digest_binding_fails_the_whole_batch() {
    let conn = open_schema().expect("schema applies");
    let mut first = mutation("agent-alpha", "key-1", 0);
    first.create_principal = true;
    first.bind_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &first).expect("first bind applies");

    let mut second = mutation("agent-gamma", "key-2", 0);
    second.create_principal = true;
    second.bind_credentials = vec![DIGEST_A.to_owned()];
    second.grants = vec![grant(r#"{"project":"lantern"}"#, true, false)];
    let outcome = apply(&conn, &second);
    assert!(
        outcome.is_err(),
        "duplicate digest binding must fail the batch"
    );

    // Atomicity: nothing from the failed batch survives.
    assert!(
        one(&conn, &access_principal_state("agent-gamma")).is_none(),
        "rolled-back create must leave no principal"
    );
    assert!(
        one(&conn, &access_receipt_lookup(&second.receipt_key)).is_none(),
        "rolled-back batch must leave no receipt"
    );
    let credential = one(&conn, &access_credential_state(DIGEST_A)).expect("digest row");
    assert_eq!(
        credential.get("principal").and_then(Value::as_str),
        Some("agent-alpha"),
        "the original binding must be untouched"
    );
}

#[test]
fn duplicate_receipt_key_fails_the_batch() {
    let conn = open_schema().expect("schema applies");
    let mut first = mutation("agent-alpha", "key-1", 0);
    first.create_principal = true;
    apply(&conn, &first).expect("first applies");

    let mut replay_attempt = mutation("agent-alpha", "key-1", 1);
    replay_attempt.bind_credentials = vec![DIGEST_B.to_owned()];
    let outcome = apply(&conn, &replay_attempt);
    assert!(
        outcome.is_err(),
        "same (principal, kind, key) binding must collide on the receipt PK"
    );
    assert_eq!(
        count(&conn, "SELECT COUNT(*) FROM access_credential"),
        0,
        "rolled-back replay attempt must bind nothing"
    );
}

#[test]
fn interleaved_receipt_matches_cannot_reapply_old_grants_or_credential_changes() {
    let conn = open_schema().expect("schema applies");
    let mut initial = mutation("agent", "initial", 0);
    initial.create_principal = true;
    initial.bind_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &initial).expect("initial");

    let mut winner = mutation("agent", "shared", 1);
    winner.grants = vec![grant(r#"{"project":"lantern"}"#, true, false)];
    apply(&conn, &winner).expect("winner applies");

    let mut contender = winner.clone();
    contender.cas_nonce = "nonce-contender".into();
    contender.payload_hash = "different-payload".into();
    contender.grants = vec![grant(r#"{"project":"other"}"#, true, true)];
    contender.revoke_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &contender).expect("contender is a no-op");
    let grants = all(&conn, &access_grants_for("agent"));
    assert_eq!(
        grants,
        vec![serde_json::json!({
            "scope_json": r#"{"project":"lantern"}"#, "can_read": 1, "can_write": 0,
        })]
    );
    assert_eq!(
        one(&conn, &access_credential_state(DIGEST_A)).unwrap()["state"],
        "active"
    );

    let mut same_attempt_payload = winner.clone();
    same_attempt_payload.cas_nonce = "nonce-identical-contender".into();
    apply(&conn, &same_attempt_payload).expect("identical concurrent payload is a no-op");

    let mut newer = mutation("agent", "newer", 2);
    newer.grants = vec![grant(r#"{"project":"other"}"#, true, true)];
    apply(&conn, &newer).expect("newer operation applies");
    let current = all(&conn, &access_grants_for("agent"));
    apply(&conn, &same_attempt_payload).expect("historical replay is a no-op");
    assert_eq!(all(&conn, &access_grants_for("agent")), current);
    assert_eq!(
        one(&conn, &access_principal_state("agent")).unwrap()["revision"],
        3
    );
    assert_eq!(
        one(&conn, &access_receipt_lookup(&winner.receipt_key)).unwrap()["payload_hash"],
        winner.payload_hash
    );
}

#[test]
fn revoke_checks_all_requested_bindings_before_writing() {
    let conn = open_schema().expect("schema applies");
    for (principal, key, digest) in [("agent-a", "a", DIGEST_A), ("agent-b", "b", DIGEST_B)] {
        let mut initial = mutation(principal, key, 0);
        initial.create_principal = true;
        initial.bind_credentials = vec![digest.to_owned()];
        apply(&conn, &initial).expect("initial");
    }
    let before_a = one(&conn, &access_principal_state("agent-a"));
    let before_b = one(&conn, &access_principal_state("agent-b"));
    let unbound = "c".repeat(64);
    for (key, invalid) in [("foreign", DIGEST_B), ("unknown", unbound.as_str())] {
        let mut revoke = mutation("agent-a", key, 1);
        revoke.revoke_credentials = vec![DIGEST_A.to_owned(), invalid.to_owned()];
        apply(&conn, &revoke).expect("invalid revocation is a no-op");
        assert!(one(&conn, &access_receipt_lookup(&revoke.receipt_key)).is_none());
        assert_eq!(one(&conn, &access_principal_state("agent-a")), before_a);
        assert_eq!(one(&conn, &access_principal_state("agent-b")), before_b);
        for digest in [DIGEST_A, DIGEST_B] {
            assert_eq!(
                one(&conn, &access_credential_state(digest)).unwrap()["state"],
                "active"
            );
        }
    }
}

#[test]
fn generic_batch_cannot_mutate_a_provisioned_steward() {
    let conn = open_schema().expect("schema applies");
    conn.execute(
        "INSERT INTO access_principal (principal, workshop_steward, state, revision, updated_at) VALUES ('steward', 1, 'active', 0, ?)",
        [T0],
    ).unwrap();
    let before = one(&conn, &access_principal_state("steward"));
    let mut revoke = mutation("steward", "revoke", 0);
    revoke.set_state = Some("revoked".into());
    apply(&conn, &revoke).expect("steward lifecycle no-op");
    let mut bind = mutation("steward", "bind", 0);
    bind.request_kind = "access_bind".into();
    bind.bind_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &bind).expect("steward binding no-op");
    assert_eq!(one(&conn, &access_principal_state("steward")), before);
    assert!(one(&conn, &access_credential_state(DIGEST_A)).is_none());
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM access_idempotency"), 0);
}

#[test]
fn malformed_inputs_are_refused_before_sql() {
    let mut blank = mutation("", "key-1", 0);
    blank.create_principal = true;
    assert!(matches!(
        build_access_mutation_batch(&blank),
        Err(BatchRefusal::InvalidInput(_))
    ));

    let mut bad_state = mutation("agent-alpha", "key-1", 0);
    bad_state.set_state = Some("maybe".to_owned());
    assert!(matches!(
        build_access_mutation_batch(&bad_state),
        Err(BatchRefusal::InvalidInput(_))
    ));

    let negative = mutation("agent-alpha", "key-1", -1);
    assert!(matches!(
        build_access_mutation_batch(&negative),
        Err(BatchRefusal::InvalidInput(_))
    ));

    let mut blank_scope = mutation("agent-alpha", "key-1", 0);
    blank_scope.grants = vec![grant("  ", true, false)];
    assert!(matches!(
        build_access_mutation_batch(&blank_scope),
        Err(BatchRefusal::InvalidInput(_))
    ));
}

#[test]
fn revocation_of_a_binding_is_permanent() {
    let conn = open_schema().expect("schema applies");
    let mut first = mutation("agent-alpha", "key-1", 0);
    first.create_principal = true;
    first.bind_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &first).expect("bind applies");

    let mut revoke = mutation("agent-alpha", "key-2", 1);
    revoke.revoke_credentials = vec![DIGEST_A.to_owned()];
    apply(&conn, &revoke).expect("revoke applies");
    let credential = one(&conn, &access_credential_state(DIGEST_A)).expect("row");
    assert_eq!(
        credential.get("state").and_then(Value::as_str),
        Some("revoked")
    );

    // Re-binding the same digest (even to the same principal) collides on
    // the primary key: a revoked digest can never silently come back.
    let mut rebind = mutation("agent-alpha", "key-3", 2);
    rebind.bind_credentials = vec![DIGEST_A.to_owned()];
    assert!(
        apply(&conn, &rebind).is_err(),
        "revoked digest must never be rebindable"
    );
    let credential = one(&conn, &access_credential_state(DIGEST_A)).expect("row");
    assert_eq!(
        credential.get("state").and_then(Value::as_str),
        Some("revoked")
    );
}

#[test]
fn idempotency_composite_key_binds_all_three_parts() {
    let base = access_idempotency_composite_key("pi", "access_set", "k");
    assert_eq!(base, "pi|access_set|k");
    assert_ne!(
        base,
        access_idempotency_composite_key("pi2", "access_set", "k")
    );
    assert_ne!(base, access_idempotency_composite_key("pi", "other", "k"));
    assert_ne!(
        base,
        access_idempotency_composite_key("pi", "access_set", "k2")
    );
}
