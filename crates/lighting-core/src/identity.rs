//! Native caller identity and scope authorization.
//!
//! This is the smallest viable identity boundary: a bearer secret resolves to a
//! principal, and a principal holds per-scope read/write grants. It mirrors the
//! hosted ACCESS-001 shape (principal / credential / grant) so that an existing
//! enrolment can be carried across rather than re-invented, and so the two lanes
//! have one vocabulary for the same three facts.
//!
//! Deliberate boundaries:
//!
//! * This is **not** the Terthers authority path. Permission to act on memory is a
//!   separate system from permission to run an effect, and neither is derived from
//!   the other.
//! * Scope matching is **exact** after normalisation. Overlap is not enough: a
//!   broader caller scope must not reach a narrower record, and a narrower caller
//!   scope must not be widened by a record. That mirrors
//!   [`crate::epistemic::memory_item_authorized`].
//! * Everything fails closed. An unknown credential, a revoked credential, an
//!   inactive principal or a missing grant is a refusal, never a default allow.
//! * Secrets are never stored: only their SHA-256 fingerprint is compared.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::PrincipalId;
use crate::epistemic::{Scope, normalize_scope};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalState {
    Active,
    Suspended,
    Retired,
}

impl PrincipalState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Retired => "retired",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "suspended" => Some(Self::Suspended),
            "retired" => Some(Self::Retired),
            _ => None,
        }
    }
}

/// A principal that may hold credentials and grants.
///
/// `revision` is optimistic-concurrency state for control-plane mutation and is
/// not used by the read path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessPrincipal {
    pub id: PrincipalId,
    pub state: PrincipalState,
    /// What kind of principal this is: the fact that says whether a caller may administer.
    ///
    /// Stored on the principal, never on a credential and never in a scope. A role on a credential
    /// moves with rotation (so retiring a digest would silently change authority) and a role as a
    /// scope is a string that could be granted by accident. Hosted `access_principal` already
    /// carries `workshop_steward` as a column, so this matches the authoritative legacy model
    /// rather than inventing a parallel one.
    pub role: PrincipalRole,
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
}

impl AccessPrincipal {
    /// Construct a principal. `role` is required and has no default: a missing role must be
    /// refused by the caller, because defaulting to `Ordinary` is a quiet demotion and defaulting
    /// to `Steward` is a privilege grant, and neither is visible in a passing test.
    pub fn new(id: PrincipalId, state: PrincipalState, role: PrincipalRole) -> Self {
        Self {
            id,
            state,
            role,
            revision: 0,
            updated_at: Utc::now(),
        }
    }

    pub fn active(&self) -> bool {
        self.state == PrincipalState::Active
    }

    /// May this principal administer other principals' access?
    ///
    /// Only the owner and steward roles may. This is deliberately a role question and not a scope
    /// question: an ordinary agent holding read-write on a scope must not be able to approve
    /// another agent's access to that same scope, which is escalation by proxy.
    pub fn may_administer(&self) -> bool {
        matches!(self.role, PrincipalRole::Owner | PrincipalRole::Steward)
    }
}

/// The kind of principal, as an authority fact rather than a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalRole {
    /// Designates and revokes stewards, exceptional recovery, provider bootstrap.
    Owner,
    /// Approves ordinary identities and administers grants within owner-authorised scopes.
    Steward,
    /// Explicit project read/write only.
    Ordinary,
    /// Creates NEW ordinary identities within fixed scopes; never modifies existing ones.
    Enroller,
    /// Binds credentials to an approved identity; holds no independent grant authority.
    Broker,
}

impl PrincipalRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Steward => "steward",
            Self::Ordinary => "ordinary",
            Self::Enroller => "enroller",
            Self::Broker => "broker",
        }
    }

    /// Strict parse. `None` for anything unrecognised, so a decoder can refuse rather than coerce.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "owner" => Some(Self::Owner),
            "steward" => Some(Self::Steward),
            "ordinary" => Some(Self::Ordinary),
            "enroller" => Some(Self::Enroller),
            "broker" => Some(Self::Broker),
            _ => None,
        }
    }

    /// The hosted `workshop_steward` flag maps to exactly one native role; everything else imports
    /// as ordinary. Used by the converter, and stated here so the mapping has one home.
    pub fn from_hosted_steward_flag(is_steward: bool) -> Self {
        if is_steward {
            Self::Steward
        } else {
            Self::Ordinary
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialState {
    Active,
    Revoked,
}

impl CredentialState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// One bearer credential. The secret itself never appears here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub token_sha256: String,
    pub principal: PrincipalId,
    pub state: CredentialState,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl Credential {
    pub fn active(&self) -> bool {
        self.state == CredentialState::Active && self.revoked_at.is_none()
    }
}

/// Read and write permission for one exact scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeGrant {
    pub scope: Scope,
    pub can_read: bool,
    pub can_write: bool,
}

impl ScopeGrant {
    pub fn new(scope: Scope, can_read: bool, can_write: bool) -> Result<Self, IdentityError> {
        Ok(Self {
            scope: normalize_scope(&scope)
                .map_err(|error| IdentityError::InvalidScope(error.to_string()))?,
            can_read,
            can_write,
        })
    }
}

/// An authenticated caller. Holding one of these means the secret was verified;
/// it does not by itself mean any scope is authorized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub principal: PrincipalId,
    /// Fingerprint of the credential that was presented, for audit.
    pub credential: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum IdentityError {
    #[error("credential secret must not be blank")]
    BlankSecret,
    #[error("credential is not recognised")]
    UnknownCredential,
    #[error("credential has been revoked")]
    RevokedCredential,
    #[error("principal {0} is not active")]
    InactivePrincipal(String),
    #[error("principal {principal} is not known to the access plane")]
    UnknownPrincipal { principal: String },
    #[error("scope is not valid: {0}")]
    InvalidScope(String),
    #[error("principal {principal} may not {access} scope {scope}")]
    Forbidden {
        principal: String,
        scope: String,
        access: &'static str,
    },
}

/// SHA-256 fingerprint of a bearer secret. Credentials are compared by this
/// value, so the plaintext never needs to be stored or logged.
pub fn credential_fingerprint(secret: &str) -> Result<String, IdentityError> {
    if secret.trim().is_empty() {
        return Err(IdentityError::BlankSecret);
    }
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    Ok(format!("{:x}", hasher.finalize()))
}

/// Resolve a presented secret to a caller, or refuse.
///
/// Refusal order is deliberate: an unknown credential says nothing about whether
/// a principal exists, so "unknown" and "revoked" are distinct facts for an
/// operator without turning the response into a principal-enumeration oracle.
pub fn resolve_caller(
    secret: &str,
    credentials: &[Credential],
    principals: &[AccessPrincipal],
) -> Result<Caller, IdentityError> {
    let fingerprint = credential_fingerprint(secret)?;
    let credential = credentials
        .iter()
        .find(|credential| credential.token_sha256 == fingerprint)
        .ok_or(IdentityError::UnknownCredential)?;
    if !credential.active() {
        return Err(IdentityError::RevokedCredential);
    }
    let principal = principals
        .iter()
        .find(|principal| principal.id == credential.principal)
        .ok_or_else(|| IdentityError::UnknownPrincipal {
            principal: credential.principal.to_string(),
        })?;
    if !principal.active() {
        return Err(IdentityError::InactivePrincipal(principal.id.to_string()));
    }
    Ok(Caller {
        principal: credential.principal.clone(),
        credential: fingerprint,
    })
}

/// Authorize one exact scope for one access kind.
///
/// Fail-closed by construction: no matching grant is a refusal, and a read grant
/// never carries write permission.
pub fn authorize(
    caller: &Caller,
    grants: &[ScopeGrant],
    scope: &Scope,
    access: Access,
) -> Result<(), IdentityError> {
    let requested =
        normalize_scope(scope).map_err(|error| IdentityError::InvalidScope(error.to_string()))?;
    let granted = grants.iter().any(|grant| {
        grant.scope == requested
            && match access {
                Access::Read => grant.can_read,
                Access::Write => grant.can_write,
            }
    });
    if granted {
        return Ok(());
    }
    Err(IdentityError::Forbidden {
        principal: caller.principal.to_string(),
        scope: scope_fingerprint(&requested),
        access: access.as_str(),
    })
}

/// Stable fingerprint of a normalised scope. Used as the coarse, indexable bound
/// for grants and idempotency keys — never as a substitute for the full scope
/// comparison.
pub fn scope_fingerprint(scope: &Scope) -> String {
    let mut hasher = Sha256::new();
    for (key, value) in scope {
        hasher.update(key.as_bytes());
        hasher.update([0x1f]);
        hasher.update(value.as_bytes());
        hasher.update([0x1e]);
    }
    format!("{:x}", hasher.finalize())
}

/// Compose a caller-scoped idempotency key.
///
/// The principal is part of the key, so two principals reusing the same
/// client-supplied key cannot replay each other's receipts. This is what replaces
/// the hard-coded operator principal the native lane used before identity existed.
pub fn idempotency_key(
    caller: &Caller,
    scope: &Scope,
    caller_key: &str,
) -> Result<String, IdentityError> {
    if caller_key.trim().is_empty() {
        return Err(IdentityError::InvalidScope(
            "caller key must not be blank".to_owned(),
        ));
    }
    let normalized =
        normalize_scope(scope).map_err(|error| IdentityError::InvalidScope(error.to_string()))?;
    Ok(format!(
        "{}|{}|{}",
        caller.principal,
        scope_fingerprint(&normalized),
        caller_key
    ))
}

/// Normalise a scope map for storage or comparison.
pub fn canonical_scope(scope: &Scope) -> Result<BTreeMap<String, String>, IdentityError> {
    normalize_scope(scope).map_err(|error| IdentityError::InvalidScope(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(pairs: &[(&str, &str)]) -> Scope {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn principal(id: &str) -> AccessPrincipal {
        AccessPrincipal {
            role: PrincipalRole::Ordinary,
            id: PrincipalId::new(id).expect("principal id"),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        }
    }

    fn credential(secret: &str, owner: &str) -> Credential {
        Credential {
            token_sha256: credential_fingerprint(secret).expect("fingerprint"),
            principal: PrincipalId::new(owner).expect("principal id"),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        }
    }

    #[test]
    fn two_principals_resolve_independently() {
        let credentials = vec![
            credential("secret-alice", "alice"),
            credential("secret-bob", "bob"),
        ];
        let principals = vec![principal("alice"), principal("bob")];

        let alice = resolve_caller("secret-alice", &credentials, &principals).expect("alice");
        let bob = resolve_caller("secret-bob", &credentials, &principals).expect("bob");
        assert_ne!(alice.principal, bob.principal);
        assert_ne!(alice.credential, bob.credential);
    }

    #[test]
    fn unknown_and_revoked_credentials_are_refused() {
        let principals = vec![principal("alice")];
        let credentials = vec![credential("secret-alice", "alice")];

        assert_eq!(
            resolve_caller("wrong-secret", &credentials, &principals).unwrap_err(),
            IdentityError::UnknownCredential
        );
        assert_eq!(
            resolve_caller("   ", &credentials, &principals).unwrap_err(),
            IdentityError::BlankSecret
        );

        let mut revoked = credentials.clone();
        revoked[0].state = CredentialState::Revoked;
        revoked[0].revoked_at = Some(Utc::now());
        assert_eq!(
            resolve_caller("secret-alice", &revoked, &principals).unwrap_err(),
            IdentityError::RevokedCredential
        );
    }

    #[test]
    fn inactive_principal_is_refused_even_with_a_live_credential() {
        let credentials = vec![credential("secret-alice", "alice")];
        let mut principals = vec![principal("alice")];
        principals[0].state = PrincipalState::Suspended;
        assert_eq!(
            resolve_caller("secret-alice", &credentials, &principals).unwrap_err(),
            IdentityError::InactivePrincipal("alice".to_owned())
        );
    }

    #[test]
    fn wrong_scope_is_refused_and_exact_scope_is_allowed() {
        let caller = Caller {
            principal: PrincipalId::new("alice").expect("principal id"),
            credential: "fingerprint".to_owned(),
        };
        let grants = vec![ScopeGrant::new(scope(&[("workshop", "lantern")]), true, true).unwrap()];

        authorize(
            &caller,
            &grants,
            &scope(&[("workshop", "lantern")]),
            Access::Write,
        )
        .expect("exact scope write is allowed");
        assert!(
            authorize(
                &caller,
                &grants,
                &scope(&[("workshop", "other")]),
                Access::Read
            )
            .is_err(),
            "a different workshop must be refused"
        );
        assert!(
            authorize(
                &caller,
                &grants,
                &scope(&[("workshop", "lantern"), ("tenant", "x")]),
                Access::Read
            )
            .is_err(),
            "a wider requested scope must not match a narrower grant"
        );
    }

    #[test]
    fn a_read_grant_never_authorizes_a_write() {
        let caller = Caller {
            principal: PrincipalId::new("alice").expect("principal id"),
            credential: "fingerprint".to_owned(),
        };
        let grants = vec![ScopeGrant::new(scope(&[("workshop", "lantern")]), true, false).unwrap()];
        let scope = scope(&[("workshop", "lantern")]);

        authorize(&caller, &grants, &scope, Access::Read).expect("read is granted");
        assert_eq!(
            authorize(&caller, &grants, &scope, Access::Write).unwrap_err(),
            IdentityError::Forbidden {
                principal: "alice".to_owned(),
                scope: scope_fingerprint(&scope),
                access: "write",
            }
        );
    }

    #[test]
    fn no_grant_at_all_is_refused() {
        let caller = Caller {
            principal: PrincipalId::new("alice").expect("principal id"),
            credential: "fingerprint".to_owned(),
        };
        assert!(
            authorize(
                &caller,
                &[],
                &scope(&[("workshop", "lantern")]),
                Access::Read
            )
            .is_err()
        );
    }

    #[test]
    fn identical_caller_keys_do_not_collide_across_principals() {
        let scope = scope(&[("workshop", "lantern")]);
        let alice = Caller {
            principal: PrincipalId::new("alice").expect("principal id"),
            credential: "alpha".to_owned(),
        };
        let bob = Caller {
            principal: PrincipalId::new("bob").expect("principal id"),
            credential: "beta".to_owned(),
        };

        let alice_key = idempotency_key(&alice, &scope, "call-1").expect("key");
        let bob_key = idempotency_key(&bob, &scope, "call-1").expect("key");
        assert_ne!(
            alice_key, bob_key,
            "two principals reusing a caller key must not replay each other's receipts"
        );
        assert!(alice_key.contains("alice"));
        assert!(bob_key.contains("bob"));

        // Stable for the same caller, so a genuine retry still deduplicates.
        assert_eq!(
            alice_key,
            idempotency_key(&alice, &scope, "call-1").expect("key")
        );
    }

    #[test]
    fn scope_fingerprint_is_order_independent_and_scope_specific() {
        let first = scope(&[("workshop", "lantern"), ("tenant", "a")]);
        let second = scope(&[("tenant", "a"), ("workshop", "lantern")]);
        assert_eq!(scope_fingerprint(&first), scope_fingerprint(&second));
        assert_ne!(
            scope_fingerprint(&first),
            scope_fingerprint(&scope(&[("workshop", "lantern")]))
        );
    }

    #[test]
    fn only_owner_and_steward_may_administer() {
        // The authority question the join facade needs answered, as a truth table rather than a
        // comment: an ordinary agent holding read-write on a scope must NOT be able to approve
        // another agent's access to it, which is escalation by proxy.
        let id = PrincipalId::new("principal:test").expect("id");
        let cases = [
            (PrincipalRole::Owner, true),
            (PrincipalRole::Steward, true),
            (PrincipalRole::Ordinary, false),
            (PrincipalRole::Enroller, false),
            (PrincipalRole::Broker, false),
        ];
        for (role, expected) in cases {
            let principal = AccessPrincipal::new(id.clone(), PrincipalState::Active, role);
            assert_eq!(
                principal.may_administer(),
                expected,
                "role {} must{} administer",
                role.as_str(),
                if expected { "" } else { " not" }
            );
        }
    }

    #[test]
    fn role_parsing_is_strict_and_round_trips() {
        for role in [
            PrincipalRole::Owner,
            PrincipalRole::Steward,
            PrincipalRole::Ordinary,
            PrincipalRole::Enroller,
            PrincipalRole::Broker,
        ] {
            assert_eq!(PrincipalRole::parse(role.as_str()), Some(role));
        }
        // Unrecognised text parses to None so a decoder can REFUSE rather than coerce. Defaulting
        // to Ordinary would be a quiet demotion; defaulting to Steward a privilege grant.
        assert_eq!(PrincipalRole::parse("admin"), None);
        assert_eq!(PrincipalRole::parse(""), None);
        assert_eq!(PrincipalRole::parse("Steward"), None);
    }

    #[test]
    fn hosted_steward_flag_maps_to_exactly_one_role() {
        assert_eq!(
            PrincipalRole::from_hosted_steward_flag(true),
            PrincipalRole::Steward
        );
        assert_eq!(
            PrincipalRole::from_hosted_steward_flag(false),
            PrincipalRole::Ordinary
        );
    }
}
