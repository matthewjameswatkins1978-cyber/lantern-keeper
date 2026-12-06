//! Independent verification — stable agent identity across credential rotation.
//!
//! The pairing mission promises *stable* identities: a credential can be
//! rotated (old bearer retired, new bearer issued for the same principal)
//! without changing attribution or the per-scope grant set, and the retired
//! bearer must stop authenticating immediately. This flow is not covered by
//! the provider-seam unit tests (which cover upsert/reconcile/retire in
//! isolation), so it is locked in here through the public API only:
//! `upsert_pairing_credential`, `retire_pairing_credential`,
//! `load_credentials`, `authenticate`, `authorize`. No live calls.

use lantern_mcp_core::{
    CoreError, CredentialEntry, Scope, ScopeGrant, Tool, authenticate, authorize, load_credentials,
    retire_pairing_credential, sha256_hex, upsert_pairing_credential,
};
use std::collections::BTreeMap;

const PRINCIPAL: &str = "sh:rotation-probe-agent";
const BEARER_OLD: &str = "rotation-probe-old-bearer-lk";
const BEARER_NEW: &str = "rotation-probe-new-bearer-lk";

fn project(name: &str) -> Scope {
    BTreeMap::from([("project".to_owned(), name.to_owned())])
}

fn grant(name: &str, permissions: &[&str]) -> ScopeGrant {
    ScopeGrant {
        scope: project(name),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
    }
}

fn intent(bearer: &str, grants: Vec<ScopeGrant>) -> CredentialEntry {
    CredentialEntry {
        token_sha256: sha256_hex(bearer),
        principal: PRINCIPAL.to_owned(),
        scopes: Vec::new(),
        workshop_steward: false,
        permissions: Vec::new(),
        grants,
    }
}

fn grants() -> Vec<ScopeGrant> {
    vec![
        grant("lantern", &["read"]),
        grant("sh-muse-personal", &["read", "write"]),
    ]
}

fn principal_for(registry: &str, bearer: &str) -> lantern_mcp_core::Principal {
    let entries = load_credentials(registry).expect("registry loads");
    authenticate(&entries, bearer).expect("bearer authenticates")
}

/// Rotation preserves identity and grants; the retired bearer dies at once.
#[test]
fn rotation_keeps_principal_and_grants_while_retired_bearer_fails() {
    // Issue onto a seed that already holds an unrelated flat sibling
    // (also proves sibling safety across rotation).
    let seed = serde_json::json!({
        "credentials": [{
            "token_sha256": sha256_hex("unrelated-op-bearer"),
            "principal": "op-fixture",
            "scopes": [{"project": "smoke"}],
            "permissions": ["read"]
        }]
    })
    .to_string();
    let (mut registry, _) =
        upsert_pairing_credential(&seed, &intent(BEARER_OLD, grants())).expect("issue");
    assert!(registry.contains(PRINCIPAL));

    // Baseline: old bearer works with the intended mixed grants.
    let before = principal_for(&registry, BEARER_OLD);
    assert_eq!(before.principal, PRINCIPAL);
    assert!(authorize(&before, Tool::Search, Some(&project("lantern"))).is_ok());
    assert!(authorize(&before, Tool::Correct, Some(&project("sh-muse-personal"))).is_ok());
    assert!(authorize(&before, Tool::Correct, Some(&project("lantern"))).is_err());

    // Retire the old bearer binding.
    let (retired, outcome) =
        retire_pairing_credential(&registry, &sha256_hex(BEARER_OLD), PRINCIPAL).expect("retire");
    assert_eq!(outcome, lantern_mcp_core::RetireOutcome::Removed);
    registry = retired;

    // The retired bearer fails closed immediately; the sibling still works.
    let entries = load_credentials(&registry).expect("registry loads");
    assert!(matches!(
        authenticate(&entries, BEARER_OLD),
        Err(CoreError::Auth)
    ));
    let sibling = authenticate(&entries, "unrelated-op-bearer").expect("sibling survives");
    assert!(authorize(&sibling, Tool::Search, Some(&project("smoke"))).is_ok());

    // Re-issue the same principal under a fresh bearer with the same grants.
    let (reissued, outcome) =
        upsert_pairing_credential(&registry, &intent(BEARER_NEW, grants())).expect("re-issue");
    assert_eq!(outcome, lantern_mcp_core::UpsertOutcome::Applied);

    // Identity is stable and grants are intact under the new bearer.
    let after = principal_for(&reissued, BEARER_NEW);
    assert_eq!(after.principal, PRINCIPAL, "principal survives rotation");
    assert!(authorize(&after, Tool::Search, Some(&project("lantern"))).is_ok());
    assert!(authorize(&after, Tool::Correct, Some(&project("sh-muse-personal"))).is_ok());
    assert!(authorize(&after, Tool::Correct, Some(&project("lantern"))).is_err());
    assert!(
        authorize(
            &after,
            Tool::Search,
            Some(&project("someone-elses-project"))
        )
        .is_err()
    );
    // Unscoped writes stay impossible for per-scope credentials.
    assert!(authorize(&after, Tool::Correct, None).is_err());
}
