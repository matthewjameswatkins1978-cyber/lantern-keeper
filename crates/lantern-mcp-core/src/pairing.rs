//! Agent pairing provider seam over the `LANTERN_MCP_CREDENTIALS` registry.
//!
//! This module is the development seam agreed with the Secret Hatch (SH)
//! pairing provider (contract frozen 2026-12-04): pure functions over the
//! credential registry JSON, with no I/O, no HTTP surface, and no raw-token
//! material. SH orchestrates pairing state; Lantern Keeper stays the single
//! semantic authority for scopes, permissions and attribution.
//!
//! Contract invariants (verified by the tests below):
//!
//! * **issue / upsert** — idempotent on `(token_sha256, principal)`. A new
//!   pairing appends an entry; an exact repeat returns `Unchanged` byte-for-
//!   byte; a changed intent for the same pair replaces the entry wholesale
//!   (exact-state reconcile: grants are the desired set, not a patch).
//! * **verify** — authenticate the stored bearer digest and read back the
//!   effective per-scope grants for the next request. No new authority is
//!   created by reading.
//! * **retire** — remove the entry bound to one exact `(token_sha256,
//!   principal)` pair. Retry-safe: absent pairs return `AlreadyAbsent`.
//! * a digest already bound to a different principal, or a principal already
//!   registered under a different digest, fails closed; the registry is
//!   returned untouched and never half-mutated.
//! * the paired service re-reads the registry per request, so grant changes
//!   take effect under the same bearer: no credential replacement, no
//!   reconnect, and attribution is stable.
//! * pairing credentials are provider-managed entries: an upsert replaces
//!   the entry wholesale, so unknown fields on that entry do not survive.
//!   Sibling entries (including steward credentials and their custom
//!   fields) are never read or rewritten.
//!
//! Only lowercase-hex digests are ever written. Raw bearer tokens never
//! appear in inputs, outputs or errors of this module.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CoreError, CredentialEntry, Scope};

/// One per-scope permission set: the exact normalised scope and the
/// non-empty read/write permission set granted for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeGrant {
    pub scope: Scope,
    pub permissions: Vec<String>,
}

/// Outcome of an idempotent upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    /// A new entry was appended, or the existing pair was reconciled.
    Applied,
    /// The entry already matched the intent byte-for-byte; registry text
    /// is unchanged (guaranteed same bytes).
    Unchanged,
}

/// Outcome of an idempotent retire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetireOutcome {
    /// The exact `(token_sha256, principal)` pair was removed.
    Removed,
    /// No such pair exists; registry text is unchanged.
    AlreadyAbsent,
}

/// Readback of a pairing after verification: the authenticated principal
/// and its effective per-scope grants for the next request.
///
/// Flat (entry-level permission) credentials read back as one grant per
/// scope carrying the entry-level permissions, so consumers see one
/// uniform shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifiedPairing {
    pub principal: String,
    pub workshop_steward: bool,
    pub grants: Vec<ScopeGrant>,
}

/// Issue or update the pairing credential for one `(token_sha256, principal)`
/// pair, idempotently, replacing wholesomely the provider-managed entry.
///
/// The intent is validated alone first (fail closed before mutation).
/// Returns the new registry text; the caller owns writing it back and the
/// input text is never mutated on error.
pub fn upsert_pairing_credential(
    registry_json: &str,
    intent: &CredentialEntry,
) -> Result<(String, UpsertOutcome), CoreError> {
    if intent.workshop_steward {
        return Err(CoreError::Invalid(
            "pairing upserts never manage workshop steward credentials".into(),
        ));
    }
    crate::validate_entry(intent)?;
    let digest = intent.token_sha256.to_ascii_lowercase();
    if digest.len() != 64 {
        return Err(CoreError::Unconfigured(
            "token_sha256 must be 64 hex chars".into(),
        ));
    }
    let intent_json = canonical_entry_json(intent, &digest)?;
    let mut registry: Value = serde_json::from_str(registry_json)
        .map_err(|error| CoreError::Unconfigured(format!("credentials JSON: {error}")))?;
    let credentials = credentials_array_mut(&mut registry)?;
    let mut same_digest = None;
    let mut same_principal = None;
    for (index, existing) in credentials.iter().enumerate() {
        let existing_digest = existing
            .get("token_sha256")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase);
        if existing_digest.as_deref() == Some(digest.as_str()) {
            same_digest = Some(index);
        }
        if existing.get("principal").and_then(Value::as_str) == Some(intent.principal.as_str()) {
            same_principal = Some(index);
        }
    }
    let index = match (same_digest, same_principal) {
        (None, None) => {
            credentials.push(intent_json);
            return finish_registry(&registry, UpsertOutcome::Applied);
        }
        (Some(digest_index), Some(principal_index)) => {
            if digest_index != principal_index {
                return Err(CoreError::Forbidden(
                    "token digest already bound to a different principal".into(),
                ));
            }
            digest_index
        }
        (Some(_), None) => {
            return Err(CoreError::Forbidden(
                "token digest already bound to a different principal".into(),
            ));
        }
        (None, Some(_)) => {
            return Err(CoreError::Forbidden(
                "principal already registered with a different token digest".into(),
            ));
        }
    };
    if credentials[index] == intent_json {
        return Ok((registry_json.to_owned(), UpsertOutcome::Unchanged));
    }
    credentials[index] = intent_json;
    finish_registry(&registry, UpsertOutcome::Applied)
}

/// Verify a pairing: authenticate the presented bearer against the
/// registry and read back the effective per-scope grants that will govern
/// the next request. Reading back creates no new authority.
pub fn verify_pairing_credential(
    registry_json: &str,
    bearer: &str,
) -> Result<VerifiedPairing, CoreError> {
    let entries = crate::load_credentials(registry_json)?;
    let principal = crate::authenticate(&entries, bearer)?;
    let grants = if principal.grants.is_empty() {
        let mut permissions = Vec::new();
        if principal.can_read {
            permissions.push("read".to_owned());
        }
        if principal.can_write {
            permissions.push("write".to_owned());
        }
        principal
            .scopes
            .iter()
            .map(|scope| ScopeGrant {
                scope: scope.clone(),
                permissions: permissions.clone(),
            })
            .collect()
    } else {
        principal.grants.clone()
    };
    Ok(VerifiedPairing {
        principal: principal.principal,
        workshop_steward: principal.workshop_steward,
        grants,
    })
}

/// Retire the pairing credential bound to one exact `(token_sha256,
/// principal)` pair. Retry-safe. Sibling entries are never touched.
pub fn retire_pairing_credential(
    registry_json: &str,
    token_sha256: &str,
    principal: &str,
) -> Result<(String, RetireOutcome), CoreError> {
    if token_sha256.len() != 64 || !token_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::Unconfigured(
            "token_sha256 must be 64 hex chars".into(),
        ));
    }
    if principal.trim().is_empty() {
        return Err(CoreError::Unconfigured(
            "credential needs a principal".into(),
        ));
    }
    let digest = token_sha256.to_ascii_lowercase();
    let mut registry: Value = serde_json::from_str(registry_json)
        .map_err(|error| CoreError::Unconfigured(format!("credentials JSON: {error}")))?;
    let credentials = credentials_array_mut(&mut registry)?;
    let target = credentials.iter().position(|existing| {
        let existing_digest = existing
            .get("token_sha256")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase);
        existing_digest.as_deref() == Some(digest.as_str())
            && existing.get("principal").and_then(Value::as_str) == Some(principal)
    });
    match target {
        None => Ok((registry_json.to_owned(), RetireOutcome::AlreadyAbsent)),
        Some(_) => {
            credentials.remove(target.expect("target just found"));
            // An emptied registry is legal for retire: the operator may be
            // removing the last pairing. Load-validation is skipped only
            // for that empty case; non-empty mutated registries must still
            // load.
            let empty = registry
                .get("credentials")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
            let json = serde_json::to_string(&registry)
                .map_err(|error| CoreError::Invalid(format!("registry serialisation: {error}")))?;
            if !empty {
                crate::load_credentials(&json)?;
            }
            Ok((json, RetireOutcome::Removed))
        }
    }
}

/// Current registry revision: sha256 of the exact registry text. Callers
/// read this before mutating and hand it back as the fencing token, so a
/// concurrent writer is detected instead of silently clobbered.
pub fn registry_revision(registry_json: &str) -> String {
    crate::sha256_hex(registry_json)
}

/// Fail closed unless `registry_json` still hashes to the revision the
/// caller based its intent on. A stale caller gets `RevisionConflict` with
/// the registry untouched and retries by re-reading, re-basing its intent,
/// and re-applying; retrying an already-applied intent is byte-identical
/// (`Unchanged`), so crash/retry reconciliation converges without a
/// second authority.
fn check_registry_revision(
    registry_json: &str,
    expected_revision_sha256: &str,
) -> Result<(), CoreError> {
    if registry_revision(registry_json).eq_ignore_ascii_case(expected_revision_sha256) {
        Ok(())
    } else {
        Err(CoreError::RevisionConflict)
    }
}

/// Revision-fenced upsert: the LK-owned provider control-plane entry point
/// for Secret Hatch orchestration (no manual registry edits, no owner
/// handling of raw secrets or hashes beyond the opaque fencing token).
/// SH calls this from one high-level operation and installs the returned
/// text through its own staging path; the Worker re-reads the secret per
/// request, so the grant converges on the next call with the same bearer.
pub fn upsert_pairing_credential_fenced(
    registry_json: &str,
    intent: &CredentialEntry,
    expected_revision_sha256: &str,
) -> Result<(String, UpsertOutcome), CoreError> {
    check_registry_revision(registry_json, expected_revision_sha256)?;
    upsert_pairing_credential(registry_json, intent)
}

/// Revision-fenced retire: same fencing contract as the fenced upsert.
/// Retiring an already-absent pair still returns `AlreadyAbsent`, so a
/// retried retire after a crash converges instead of failing.
pub fn retire_pairing_credential_fenced(
    registry_json: &str,
    token_sha256: &str,
    principal: &str,
    expected_revision_sha256: &str,
) -> Result<(String, RetireOutcome), CoreError> {
    check_registry_revision(registry_json, expected_revision_sha256)?;
    retire_pairing_credential(registry_json, token_sha256, principal)
}

/// Serialise an intent to canonical registry JSON: lowercase digest, every
/// struct field present. Identical intents always serialise identically,
/// which is what makes upsert idempotency byte-exact.
fn canonical_entry_json(intent: &CredentialEntry, digest: &str) -> Result<Value, CoreError> {
    let mut json = serde_json::to_value(intent)
        .map_err(|error| CoreError::Invalid(format!("intent serialisation: {error}")))?;
    let object = json
        .as_object_mut()
        .ok_or_else(|| CoreError::Invalid("intent did not serialise to an object".into()))?;
    object.insert("token_sha256".into(), Value::String(digest.to_owned()));
    Ok(json)
}

fn credentials_array_mut(registry: &mut Value) -> Result<&mut Vec<Value>, CoreError> {
    registry
        .get_mut("credentials")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| CoreError::Unconfigured("registry missing credentials array".into()))
}

/// Safety net: the mutated registry text must still validate before the
/// caller ever sees it. The input registry string is never mutated on
/// error, so a failed upsert can be retried as-is.
fn finish_registry(
    registry: &Value,
    outcome: UpsertOutcome,
) -> Result<(String, UpsertOutcome), CoreError> {
    let json = serde_json::to_string(registry)
        .map_err(|error| CoreError::Invalid(format!("registry serialisation: {error}")))?;
    crate::load_credentials(&json)?;
    Ok((json, outcome))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::hex_digest;
    use super::{RetireOutcome, UpsertOutcome};
    use crate::{
        CoreError, CredentialEntry, Scope, Tool, authenticate, authorize, load_credentials,
    };

    const BEARER: &str = "synthetic-pairing-bearer-lk-provider";
    const PRINCIPAL: &str = "sh:muse-agent";
    const LANTERN: &str = "lantern";
    const PERSONAL: &str = "sh-muse-personal";
    const FOREIGN: &str = "someone-elses-project";

    fn project(name: &str) -> Scope {
        Scope::from([("project".to_owned(), name.to_owned())])
    }

    fn grant(name: &str, perms: &[&str]) -> super::ScopeGrant {
        super::ScopeGrant {
            scope: project(name),
            permissions: perms.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn intent(registry_bearer: &str, grants: Vec<super::ScopeGrant>) -> CredentialEntry {
        CredentialEntry {
            token_sha256: hex_digest(registry_bearer.as_bytes()),
            principal: PRINCIPAL.to_owned(),
            scopes: Vec::new(),
            workshop_steward: false,
            permissions: Vec::new(),
            grants,
        }
    }

    /// A registry shaped like existing production data: a flat-credentials
    /// entry with an unknown extra field that must survive untouched.
    fn seed_registry() -> String {
        json!({
            "credentials": [
                {
                    "token_sha256": hex_digest("existing-op-fixture-bearer".as_bytes()),
                    "principal": "op-fixture",
                    "scopes": [{"project": "smoke"}],
                    "permissions": ["read"],
                    "owner_note": {"note": "verify unknown fields survive pairing upserts"}
                }
            ]
        })
        .to_string()
    }

    fn paired_registry() -> String {
        let (json, outcome) = super::upsert_pairing_credential(
            &seed_registry(),
            &intent(
                BEARER,
                vec![
                    grant(LANTERN, &["read"]),
                    grant(PERSONAL, &["read", "write"]),
                ],
            ),
        )
        .expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        json
    }

    fn paired_principal(registry: &str) -> crate::Principal {
        let entries = load_credentials(registry).expect("registry loads");
        authenticate(&entries, BEARER).expect("bearer authenticates")
    }

    fn requires_unauthorized_write(principal: &crate::Principal, scope: &Scope) -> bool {
        matches!(
            authorize(principal, Tool::Correct, Some(scope)),
            Err(CoreError::Forbidden(_))
        )
    }

    #[test]
    fn upsert_issues_per_scope_grants_with_shared_read_intact() {
        let registry = paired_registry();
        // Sibling entry untouched, bytes survive with its unknown field.
        assert!(registry.contains("owner_note"));
        let principal = paired_principal(&registry);
        assert_eq!(principal.principal, PRINCIPAL);
        // Shared read is granted and authorised; personal read+write granted;
        // foreign scope not granted at all.
        assert!(authorize(&principal, Tool::Search, Some(&project(LANTERN))).is_ok());
        assert!(authorize(&principal, Tool::Search, Some(&project(PERSONAL))).is_ok());
        assert!(authorize(&principal, Tool::Correct, Some(&project(PERSONAL))).is_ok());
        assert!(authorize(&principal, Tool::Correct, Some(&project(LANTERN))).is_err());
        assert!(requires_unauthorized_write(&principal, &project(LANTERN)));
        assert!(authorize(&principal, Tool::Search, Some(&project(FOREIGN))).is_err());
        // Per-scope credential without a flat write bit must never write
        // unscoped (no scope to borrow a grant from).
        assert!(authorize(&principal, Tool::Correct, None).is_err());
        // Flat-form sibling keeps working exactly as before.
        let entries = load_credentials(&registry).expect("registry loads");
        let sibling = authenticate(&entries, "existing-op-fixture-bearer").expect("sibling");
        assert!(authorize(&sibling, Tool::Search, Some(&project("smoke"))).is_ok());
        assert!(authorize(&sibling, Tool::Correct, Some(&project("smoke"))).is_err());
    }

    #[test]
    fn upsert_is_idempotent_by_exact_bytes() {
        let registry = paired_registry();
        let first = intent(
            BEARER,
            vec![
                grant(LANTERN, &["read"]),
                grant(PERSONAL, &["read", "write"]),
            ],
        );
        let (again, outcome) = super::upsert_pairing_credential(&registry, &first).expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Unchanged);
        assert_eq!(again, registry, "unchanged upsert must be byte-identical");
        let entries = load_credentials(&again).expect("registry loads");
        // Still exactly two credentials: sibling + pairing under one bearer.
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn reconcile_replaces_grants_as_exact_desired_state() {
        let mut registry = paired_registry();
        // Broaden then narrow: grants must be the desired set, not a patch.
        let broadened = intent(
            BEARER,
            vec![
                grant(LANTERN, &["read"]),
                grant(PERSONAL, &["read", "write"]),
                grant("temporary-project", &["read"]),
            ],
        );
        let (json, outcome) =
            super::upsert_pairing_credential(&registry, &broadened).expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        registry = json;
        {
            let principal = paired_principal(&registry);
            assert!(
                authorize(
                    &principal,
                    Tool::Search,
                    Some(&project("temporary-project"))
                )
                .is_ok()
            );
        }
        let narrowed = intent(BEARER, vec![grant(LANTERN, &["read"])]);
        let (json, outcome) =
            super::upsert_pairing_credential(&registry, &narrowed).expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        let verified = super::verify_pairing_credential(&json, BEARER).expect("verify");
        let scopes: Vec<String> = verified
            .grants
            .iter()
            .map(|g| g.scope["project"].clone())
            .collect();
        assert_eq!(scopes, [LANTERN.to_owned()]);
        // Narrowed grants truly rule out the removed scope.
        let principal = paired_principal(&json);
        assert!(authorize(&principal, Tool::Search, Some(&project(PERSONAL))).is_err());
        assert!(requires_unauthorized_write(&principal, &project(PERSONAL)));
    }

    #[test]
    fn excess_grant_is_revoked_under_the_same_bearer() {
        let mut registry = paired_registry();
        {
            let principal = paired_principal(&registry);
            assert_eq!(principal.principal, PRINCIPAL);
            assert!(authorize(&principal, Tool::Correct, Some(&project(PERSONAL))).is_ok());
        }
        // Revoke the personal write (and its scope) with the same identity.
        let narrowed = intent(BEARER, vec![grant(LANTERN, &["read"])]);
        let (json, outcome) =
            super::upsert_pairing_credential(&registry, &narrowed).expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        registry = json;
        {
            let principal = paired_principal(&registry);
            assert_eq!(principal.principal, PRINCIPAL, "attribution unchanged");
            assert!(requires_unauthorized_write(&principal, &project(PERSONAL)));
            assert!(authorize(&principal, Tool::Search, Some(&project(LANTERN))).is_ok());
        }
        // Re-grant under the same bearer: no credential change needed.
        let regranted = intent(
            BEARER,
            vec![
                grant(LANTERN, &["read"]),
                grant(PERSONAL, &["read", "write"]),
            ],
        );
        let (json, outcome) =
            super::upsert_pairing_credential(&registry, &regranted).expect("upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        let principal = paired_principal(&json);
        assert_eq!(principal.principal, PRINCIPAL);
        assert!(authorize(&principal, Tool::Correct, Some(&project(PERSONAL))).is_ok());
    }

    #[test]
    fn digest_and_principal_conflicts_fail_closed() {
        let registry = paired_registry();
        // Same digest, different principal.
        let stolen = CredentialEntry {
            token_sha256: hex_digest(BEARER.as_bytes()),
            principal: "sh:impostor".to_owned(),
            scopes: Vec::new(),
            workshop_steward: false,
            permissions: Vec::new(),
            grants: vec![grant(PERSONAL, &["read", "write"])],
        };
        assert!(matches!(
            super::upsert_pairing_credential(&registry, &stolen),
            Err(CoreError::Forbidden(_))
        ));
        // Same principal, different digest.
        let rotated = CredentialEntry {
            token_sha256: hex_digest("different-secret-lk".as_bytes()),
            principal: PRINCIPAL.to_owned(),
            scopes: Vec::new(),
            workshop_steward: false,
            permissions: Vec::new(),
            grants: vec![grant(PERSONAL, &["read", "write"])],
        };
        assert!(matches!(
            super::upsert_pairing_credential(&registry, &rotated),
            Err(CoreError::Forbidden(_))
        ));
        // Registry untouched: still loads with exactly the previous rolls.
        let (again, outcome) = super::upsert_pairing_credential(
            &registry,
            &intent(
                BEARER,
                vec![
                    grant(LANTERN, &["read"]),
                    grant(PERSONAL, &["read", "write"]),
                ],
            ),
        )
        .expect("upsert after failures");
        assert_eq!(outcome, UpsertOutcome::Unchanged);
        assert_eq!(again, registry);
    }

    #[test]
    fn retire_is_retry_safe_and_preserves_siblings() {
        let registry = paired_registry();
        let (json, outcome) =
            super::retire_pairing_credential(&registry, &hex_digest(BEARER.as_bytes()), PRINCIPAL)
                .expect("retire");
        assert_eq!(outcome, RetireOutcome::Removed);
        assert!(json.contains("owner_note"));
        let entries = load_credentials(&json).expect("registry loads");
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            authenticate(&entries, BEARER),
            Err(CoreError::Auth)
        ));
        // Retry is safe and untouched.
        let (json2, outcome) =
            super::retire_pairing_credential(&json, &hex_digest(BEARER.as_bytes()), PRINCIPAL)
                .expect("retire retry");
        assert_eq!(outcome, RetireOutcome::AlreadyAbsent);
        assert_eq!(json2, json);
    }

    #[test]
    fn malformed_intent_forms_fail_closed() {
        let registry = paired_registry();
        // Grants plus flat permissions.
        let both = CredentialEntry {
            token_sha256: hex_digest(BEARER.as_bytes()),
            principal: PRINCIPAL.to_owned(),
            scopes: vec![project(PERSONAL)],
            workshop_steward: false,
            permissions: vec!["read".to_owned()],
            grants: vec![grant(PERSONAL, &["read"])],
        };
        assert!(matches!(
            super::upsert_pairing_credential(&registry, &both),
            Err(CoreError::Unconfigured(_))
        ));
        // Grant without permissions.
        let mut empty = intent(BEARER, vec![grant(PERSONAL, &[])]);
        empty.token_sha256 = hex_digest("other-pairing-secret-lk".as_bytes());
        empty.principal = "sh:other".to_owned();
        assert!(matches!(
            super::upsert_pairing_credential(&registry, &empty),
            Err(CoreError::Unconfigured(_))
        ));
        // Steward intent is rejected by the seam itself.
        let mut steward = intent(BEARER, vec![]);
        steward.workshop_steward = true;
        assert!(matches!(
            super::upsert_pairing_credential(&registry, &steward),
            Err(CoreError::Invalid(_))
        ));
        // Registry byte-identical after every rejected intent.
        let (again, outcome) = super::upsert_pairing_credential(
            &registry,
            &intent(
                BEARER,
                vec![
                    grant(LANTERN, &["read"]),
                    grant(PERSONAL, &["read", "write"]),
                ],
            ),
        )
        .expect("upsert after failures");
        assert_eq!(outcome, UpsertOutcome::Unchanged);
        assert_eq!(again, registry);
    }

    #[test]
    fn malformed_grant_registries_fail_closed_at_load() {
        let cases: Vec<(&str, String)> = vec![
            (
                "grant form with a separate scopes list",
                json!({
                    "credentials": [{
                        "token_sha256": hex_digest("case-a".as_bytes()),
                        "principal": "sh:case-a",
                        "scopes": [{"project": "p"}],
                        "grants": [{"scope": {"project": "p"}, "permissions": ["read"]}]
                    }]
                })
                .to_string(),
            ),
            (
                "same scope duplicated across grants",
                json!({
                    "credentials": [{
                        "token_sha256": hex_digest("case-b".as_bytes()),
                        "principal": "sh:case-b",
                        "grants": [
                            {"scope": {"project": "p"}, "permissions": ["read"]},
                            {"scope": {"project": " p "}, "permissions": ["write"]}
                        ]
                    }]
                })
                .to_string(),
            ),
            (
                "flat permissions alongside per-scope grants",
                json!({
                    "credentials": [{
                        "token_sha256": hex_digest("case-c".as_bytes()),
                        "principal": "sh:case-c",
                        "permissions": ["read"],
                        "grants": [{"scope": {"project": "p"}, "permissions": ["read"]}]
                    }]
                })
                .to_string(),
            ),
        ];
        for (label, payload) in cases {
            assert!(
                matches!(load_credentials(&payload), Err(CoreError::Unconfigured(_))),
                "case '{label}' must fail closed"
            );
        }
        // Unknown permission inside a grant.
        let unknown = json!({
            "credentials": [{
                "token_sha256": hex_digest("case-d".as_bytes()),
                "principal": "sh:case-d",
                "grants": [{"scope": {"project": "p"}, "permissions": ["root"]}]
            }]
        })
        .to_string();
        assert!(matches!(
            load_credentials(&unknown),
            Err(CoreError::Unconfigured(_))
        ));
        // Repeat of one permission inside a grant.
        let repeat = json!({
            "credentials": [{
                "token_sha256": hex_digest("case-e".as_bytes()),
                "principal": "sh:case-e",
                "grants": [{"scope": {"project": "p"}, "permissions": ["read", "read"]}]
            }]
        })
        .to_string();
        assert!(matches!(
            load_credentials(&repeat),
            Err(CoreError::Unconfigured(_))
        ));
    }

    #[test]
    fn flat_credentials_read_back_as_uniform_grants() {
        let flat = json!({
            "credentials": [
                {
                    "token_sha256": hex_digest("flat-bearer".as_bytes()),
                    "principal": "flat",
                    "scopes": [{"project": "a"}, {"project": "b"}],
                    "permissions": ["read"]
                }
            ]
        })
        .to_string();
        let verified = super::verify_pairing_credential(&flat, "flat-bearer").expect("verify");
        assert_eq!(verified.principal, "flat");
        assert!(!verified.workshop_steward);
        assert_eq!(verified.grants.len(), 2);
        assert!(verified.grants.iter().all(|g| g.permissions == ["read"]));
        // Wrong bearer never verifies.
        assert!(matches!(
            super::verify_pairing_credential(&flat, "not-the-bearer"),
            Err(CoreError::Auth)
        ));
    }

    #[test]
    fn fenced_upsert_applies_on_fresh_revision() {
        let seed = seed_registry();
        let revision = super::registry_revision(&seed);
        let (next, outcome) = super::upsert_pairing_credential_fenced(
            &seed,
            &intent(BEARER, vec![grant(LANTERN, &["read"])]),
            &revision,
        )
        .expect("fenced upsert");
        assert_eq!(outcome, UpsertOutcome::Applied);
        let verified = super::verify_pairing_credential(&next, BEARER).expect("verify");
        assert_eq!(verified.principal, PRINCIPAL);
    }

    #[test]
    fn stale_revision_fails_closed_and_leaves_registry_untouched() {
        let seed = seed_registry();
        let (fresh, _) = super::upsert_pairing_credential(
            &seed,
            &intent(BEARER, vec![grant(LANTERN, &["read"])]),
        )
        .expect("setup");
        // The fencing token was read before the concurrent write landed.
        let stale = super::registry_revision(&seed);
        let error = super::upsert_pairing_credential_fenced(
            &fresh,
            &intent("another-bearer", vec![grant(LANTERN, &["read"])]),
            &stale,
        )
        .expect_err("stale fencing token must fail closed");
        assert!(matches!(error, CoreError::RevisionConflict));
        // Retrying the already-applied intent with a fresh token converges
        // byte-identically instead of duplicating.
        let (retry, outcome) = super::upsert_pairing_credential_fenced(
            &fresh,
            &intent(BEARER, vec![grant(LANTERN, &["read"])]),
            &super::registry_revision(&fresh),
        )
        .expect("retry");
        assert_eq!(outcome, UpsertOutcome::Unchanged);
        assert_eq!(retry, fresh);
    }

    #[test]
    fn fenced_retire_converges_on_retry() {
        let seed = seed_registry();
        let (paired, _) = super::upsert_pairing_credential(
            &seed,
            &intent(BEARER, vec![grant(LANTERN, &["read"])]),
        )
        .expect("setup");
        let digest = hex_digest(BEARER.as_bytes());
        let revision = super::registry_revision(&paired);
        let (retired, outcome) =
            super::retire_pairing_credential_fenced(&paired, &digest, PRINCIPAL, &revision)
                .expect("retire");
        assert_eq!(outcome, RetireOutcome::Removed);
        // Crash after commit, retry with a fresh token: already absent.
        let (_, outcome) = super::retire_pairing_credential_fenced(
            &retired,
            &digest,
            PRINCIPAL,
            &super::registry_revision(&retired),
        )
        .expect("retry");
        assert_eq!(outcome, RetireOutcome::AlreadyAbsent);
    }

    #[test]
    fn verify_readback_mirrors_effective_grants() {
        let registry = paired_registry();
        let verified = super::verify_pairing_credential(&registry, BEARER).expect("verify");
        assert_eq!(verified.principal, PRINCIPAL);
        assert_eq!(
            verified.grants,
            vec![
                grant(LANTERN, &["read"]),
                grant(PERSONAL, &["read", "write"]),
            ]
        );
        // Upper-case digest in the registry still authenticates and the
        // upsert canonicalises it.
        let upper = json!({
            "credentials": [{
                "token_sha256": hex_digest(BEARER.as_bytes()).to_ascii_uppercase(),
                "principal": "sh:upper",
                "grants": [{"scope": {"project": "p"}, "permissions": ["read"]}]
            }]
        })
        .to_string();
        let verified = super::verify_pairing_credential(&upper, BEARER).expect("verify");
        assert_eq!(verified.principal, "sh:upper");
    }
}
