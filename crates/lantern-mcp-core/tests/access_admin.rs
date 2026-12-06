//! ACCESS-001 §6: steward-only access administration and managed
//! principal assembly against the validated core representation.
//!
//! The scope rules themselves are not reimplemented here: managed grants
//! are assembled into the existing `Principal`/`ScopeGrant` form and flow
//! through the same `authorize` path as legacy credentials.

use lantern_mcp_core::{
    AccessGetArgs, AccessListArgs, AccessSetArgs, CoreError, Principal, Scope, Tool, authorize,
    principal_from_managed_grants,
};
use std::collections::BTreeMap;

fn lantern_scope() -> Scope {
    BTreeMap::from([("project".to_owned(), "lantern".to_owned())])
}

fn managed(steward: bool, grants: &[(String, bool, bool)]) -> Principal {
    principal_from_managed_grants("agent", steward, grants).expect("valid managed grants")
}

fn read_only_grant() -> (String, bool, bool) {
    (r#"{"project":"lantern"}"#.to_owned(), true, false)
}

fn read_write_grant() -> (String, bool, bool) {
    (r#"{"project":"lantern"}"#.to_owned(), true, true)
}

#[test]
fn access_tools_require_the_workshop_steward_flag() {
    let plain = managed(false, &[read_write_grant()]);
    for tool in [Tool::AccessSet, Tool::AccessGet, Tool::AccessList] {
        match authorize(&plain, tool, None) {
            Err(CoreError::Forbidden(_)) => {}
            other => panic!("non-steward must be forbidden for {tool:?}: {other:?}"),
        }
    }

    let steward = managed(true, &[]);
    for tool in [Tool::AccessSet, Tool::AccessGet, Tool::AccessList] {
        authorize(&steward, tool, None).expect("steward may administer access");
    }
}

#[test]
fn read_write_grants_never_imply_steward_authority() {
    // A full read/write grant is still not access-management authority.
    let writer = managed(false, &[read_write_grant()]);
    assert!(writer.can_write);
    match authorize(&writer, Tool::AccessSet, None) {
        Err(CoreError::Forbidden(message)) => {
            assert!(
                message.contains("steward"),
                "typed denial must name steward authority"
            );
        }
        other => panic!("writer must not administer access: {other:?}"),
    }
}

#[test]
fn managed_grants_flow_through_the_existing_authorize_path() {
    let reader = managed(false, &[read_only_grant()]);
    assert!(reader.can_read, "read grant sets the read bit");
    assert!(!reader.can_write, "read grant must not set the write bit");
    assert_eq!(reader.grants.len(), 1);
    assert_eq!(reader.grants[0].permissions, vec!["read".to_owned()]);

    authorize(&reader, Tool::Search, Some(&lantern_scope())).expect("granted scope read passes");
    match authorize(&reader, Tool::Remember, Some(&lantern_scope())) {
        Err(CoreError::Forbidden(_)) => {}
        other => panic!("read-only grant must not write: {other:?}"),
    }
    match authorize(
        &reader,
        Tool::Search,
        Some(&BTreeMap::from([(
            "project".to_owned(),
            "other".to_owned(),
        )])),
    ) {
        Err(CoreError::Forbidden(_)) => {}
        other => panic!("ungranted scope must be forbidden: {other:?}"),
    }

    let writer = managed(false, &[read_write_grant()]);
    assert!(writer.can_write);
    assert_eq!(
        writer.grants[0].permissions,
        vec!["read".to_owned(), "write".to_owned()]
    );
    authorize(&writer, Tool::Remember, Some(&lantern_scope()))
        .expect("read/write grant passes the write path");
}

#[test]
fn zero_grant_principal_fails_closed_but_steward_surface_stays_reachable() {
    let empty = managed(false, &[]);
    assert!(!empty.can_read, "no grants means no read");
    assert!(!empty.can_write, "no grants means no write");
    match authorize(&empty, Tool::Status, None) {
        Err(CoreError::Forbidden(_)) => {}
        other => panic!("zero-grant principal must be forbidden: {other:?}"),
    }

    // A steward with no project grants still reaches the management tools
    // (they are scope-free). Steward authority itself is unchanged from
    // the existing flat-form rule: a steward carries operator-wide
    // read/write, so the management tools add no new power.
    let steward = managed(true, &[]);
    assert!(
        steward.can_read && steward.can_write,
        "steward surface reachable"
    );
    authorize(&steward, Tool::AccessList, None).expect("steward list");
    authorize(&steward, Tool::Remember, Some(&lantern_scope()))
        .expect("existing steward authority is preserved, not narrowed");
}

#[test]
fn malformed_grant_scope_fails_closed() {
    let not_json =
        principal_from_managed_grants("agent", false, &[("nonsense".to_owned(), true, false)]);
    assert!(
        matches!(not_json, Err(CoreError::Unconfigured(_))),
        "non-JSON scope must fail closed: {not_json:?}"
    );

    let wrong_types = principal_from_managed_grants(
        "agent",
        false,
        &[(r#"{"project":123}"#.to_owned(), true, false)],
    );
    assert!(
        matches!(wrong_types, Err(CoreError::Unconfigured(_))),
        "non-string scope value must fail closed: {wrong_types:?}"
    );
}

#[test]
fn access_set_args_wire_contract() {
    let full: AccessSetArgs = serde_json::from_value(serde_json::json!({
        "principal": "agent-alpha",
        "workshop_steward": false,
        "state": "revoked",
        "grants": [{ "scope": { "project": "lantern" }, "can_read": true, "can_write": false }],
        "bind_tokens": ["raw-bearer-material"],
        "revoke_credential_digests": ["deadbeef"],
        "revision": 3,
        "idempotency_key": "key-1"
    }))
    .expect("full form parses");
    assert_eq!(full.principal, "agent-alpha");
    assert_eq!(full.state.as_deref(), Some("revoked"));
    assert_eq!(full.revision, 3);
    assert_eq!(full.grants.len(), 1);
    assert!(full.grants[0].can_read && !full.grants[0].can_write);

    // Optional fields default; required identity/CAS/key fields do not.
    let minimal: AccessSetArgs = serde_json::from_value(serde_json::json!({
        "principal": "agent-alpha",
        "revision": 0,
        "idempotency_key": "key-1"
    }))
    .expect("minimal form parses");
    assert!(minimal.bind_tokens.is_empty());
    assert!(minimal.grants.is_empty());
    assert!(minimal.state.is_none());

    for missing in ["principal", "revision", "idempotency_key"] {
        let mut value = serde_json::json!({
            "principal": "agent-alpha",
            "revision": 0,
            "idempotency_key": "key-1"
        });
        value.as_object_mut().expect("object").remove(missing);
        let parsed: Result<AccessSetArgs, _> = serde_json::from_value(value);
        assert!(parsed.is_err(), "{missing} must be required");
    }

    let get: AccessGetArgs =
        serde_json::from_value(serde_json::json!({ "principal": "agent-alpha" }))
            .expect("get parses");
    assert_eq!(get.principal, "agent-alpha");
    let list: AccessListArgs =
        serde_json::from_value(serde_json::json!({ "limit": 10 })).expect("list parses");
    assert_eq!(list.limit, Some(10));
    let list_default: AccessListArgs =
        serde_json::from_value(serde_json::json!({})).expect("list defaults");
    assert_eq!(list_default.limit, None);
}

#[test]
fn access_tools_are_named_classified_and_write_gated() {
    assert_eq!(Tool::from_name("lantern_access_set"), Some(Tool::AccessSet));
    assert_eq!(Tool::from_name("lantern_access_get"), Some(Tool::AccessGet));
    assert_eq!(
        Tool::from_name("lantern_access_list"),
        Some(Tool::AccessList)
    );
    assert_eq!(Tool::from_name("lantern_access_admin"), None);

    for tool in [Tool::AccessSet, Tool::AccessGet, Tool::AccessList] {
        assert!(tool.is_access_admin(), "{tool:?} is access administration");
    }
    assert!(!Tool::Search.is_access_admin());
    assert!(!Tool::AccessGet.is_write(), "readback is a read");
    assert!(!Tool::AccessList.is_write(), "listing is a read");
    assert!(Tool::AccessSet.is_write(), "grant mutation is a write");
}
