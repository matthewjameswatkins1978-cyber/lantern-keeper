//! `pairing-verify` local gate: the Worker's own loader decides validity and
//! the bearer read-back mirrors `verify_pairing_credential` — the inspect and
//! read-back half of the delegated installation path (docs/mcp.md).
//!
//! These tests exercise the public CLI library function, not a re-implemented
//! validator: crates/lantern-mcp-core owns every invariant.

use lantern_mcp_core::CredentialEntry;
use lantern_mcp_core::Scope;
use lantern_mcp_core::ScopeGrant;
use lighting_cli::pairing_verify;

const BASE_REGISTRY: &str = r#"{"credentials": []}"#;

fn digest_of(token: &str) -> String {
    lantern_mcp_core::sha256_hex(token)
}

fn flat_entry(
    principal: &str,
    token: &str,
    project: &str,
    permissions: &[&str],
) -> CredentialEntry {
    CredentialEntry {
        token_sha256: digest_of(token),
        principal: principal.to_owned(),
        scopes: vec![Scope::from([(String::from("project"), project.to_owned())])],
        workshop_steward: false,
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
        grants: vec![],
    }
}

fn grants_entry(principal: &str, token: &str) -> CredentialEntry {
    CredentialEntry {
        token_sha256: digest_of(token),
        principal: principal.to_owned(),
        scopes: vec![],
        workshop_steward: false,
        permissions: vec![],
        grants: vec![ScopeGrant {
            scope: Scope::from([(String::from("project"), String::from("smoke"))]),
            permissions: vec![String::from("read"), String::from("write")],
        }],
    }
}

fn install(entry: CredentialEntry) -> String {
    let (text, _outcome) = lantern_mcp_core::upsert_pairing_credential(BASE_REGISTRY, &entry)
        .expect("staged upsert must succeed");
    text
}

/// A flat-permissions registry loads, reports its revision, and never echoes
/// bearer material (the digest shown is the stored digest, not the token).
#[test]
fn flat_registry_loads_with_revision_and_digest_only_summary() {
    let registry = install(flat_entry(
        "chatgpt/lucy",
        "ver cors atLincoln",
        "smoke",
        &["read"],
    ));
    let output = pairing_verify(&registry, None).expect("flat registry must verify locally");

    let expected_revision = lantern_mcp_core::registry_revision(&registry);
    assert_eq!(output.registry_revision, expected_revision);
    assert_eq!(output.entry_count, 1);
    assert_eq!(output.verified, None);
    let entry = &output.entries[0];
    assert_eq!(entry.principal, "chatgpt/lucy");
    assert!(!entry.workshop_steward);
    assert_eq!(entry.token_sha256, digest_of("ver cors atLincoln"));
    assert_eq!(entry.scopes, 1);
    assert_eq!(entry.permissions, vec!["read".to_owned()]);
    assert!(entry.grants.is_empty());
    // The output carries no raw bearer material anywhere.
    assert!(!format!("{output:?}").contains("ver cors"));
}

/// A per-scope grants registry read-back returns exactly the effective grants
/// the Worker would enforce for that bearer.
#[test]
fn bearer_read_back_reports_effective_grants() {
    let registry = install(grants_entry("chatgpt/lucy", "ver cors atLincoln"));
    let output = pairing_verify(&registry, Some("ver cors atLincoln"))
        .expect("staged bearer must read back");

    let verified = output.verified.as_ref().expect("read-back present");
    assert_eq!(verified.principal, "chatgpt/lucy");
    assert!(!verified.workshop_steward);
    assert_eq!(verified.grants.len(), 1);
    assert_eq!(verified.grants[0].scope["project"], "smoke");
    assert_eq!(verified.grants[0].permissions, vec!["read", "write"]);
}

/// Fail closed on an unknown bearer: the read-back must not succeed.
#[test]
fn unknown_bearer_fails_closed() {
    let registry = install(grants_entry("chatgpt/lucy", "ver cors atLincoln"));
    let error =
        pairing_verify(&registry, Some("not-the-bearer")).expect_err("unknown bearer must fail");
    assert!(
        error.to_string().contains("unauthenticated"),
        "error should carry the typed auth failure: {error}"
    );
}

/// Fail closed on a registry mixing flat permissions and per-scope grants.
#[test]
fn mixed_permission_forms_fail_closed() {
    let mut entry = grants_entry("chatgpt/lucy", "ver cors atLincoln");
    entry.permissions = vec![String::from("read")];
    let registry = format!(
        r#"{{"credentials": [{}]}}"#,
        serde_json::to_string(&entry).expect("serialisable fixture")
    );
    let error = pairing_verify(&registry, None).expect_err("mixed-form registry must fail");
    let message = error.to_string();
    assert!(
        message.contains("unauthenticated"),
        "typed failure, got: {message}"
    );
    assert!(message.contains("not both"), "shape error, got: {message}");
}

/// Fail closed on an empty registry: no credentials means no access.
#[test]
fn empty_registry_fails_closed() {
    let error = pairing_verify(BASE_REGISTRY, None).expect_err("empty registry must fail");
    let message = error.to_string();
    assert!(
        message.contains("unauthenticated"),
        "typed failure, got: {message}"
    );
    assert!(
        message.contains("no credentials configured"),
        "reason retained, got: {message}"
    );
}

/// The revision is the sha256 of the exact registry text, so staging and
/// verifying see the same fencing token the Worker uses.
#[test]
fn revision_is_sha256_of_registry_text() {
    let registry = install(flat_entry(
        "chatgpt/lucy",
        "ver cors atLincoln",
        "smoke",
        &["read"],
    ));
    let output = pairing_verify(&registry, None).expect("registry must verify");
    assert_eq!(
        output.registry_revision,
        lantern_mcp_core::sha256_hex(&registry)
    );
    assert_eq!(output.registry_revision.len(), 64);
}
