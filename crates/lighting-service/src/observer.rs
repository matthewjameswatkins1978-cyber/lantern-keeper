//! Switchboard observer identity mapping (SWB-AGENT-LIFECYCLE-001).
//!
//! A verified Switchboard identity claim with `role: observer` and
//! `scopes: ["read"]` is mapped onto Lantern's existing authority
//! primitives: one grant scoped to the Switchboard project and a read-only
//! capability. Revocation reuses the existing control-plane revocation
//! path.
//!
//! The caller resolves the claim against `GET /api/v1/auth/identity` (or a
//! cache bounded by the claim's `expiresAt`) before handing it here. A
//! credential whose Switchboard `state` is `suspended` or `retired` is
//! ineligible regardless of its role or scopes, and an expired claim is
//! ineligible from its `expiresAt` onward.
//!
//! Reads consult only the local authority ledger. The Switchboard
//! identity endpoint is consulted at provisioning time by the caller,
//! never per read: there is deliberately no per-read cross-service
//! dependency.
//!
//! Exposure window: a Switchboard-side suspension or retirement after
//! provisioning does not stop LK reads by itself — LK-side revocation or
//! grant expiry is what stops them. The window is bounded by the grant
//! expiry, which is at most min(default 1h TTL, claim expiresAt).
//!
//! A Switchboard `endpointId` is never used as a Lantern
//! principal directly; it is namespaced under the `swb:` prefix, and
//! principal minting and scope construction are only reachable on
//! [`VerifiedObserverClaim`], which is constructible exclusively through
//! the fail-closed [`SwitchboardObserverClaim::verify`] gate.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use lighting_core::{
    AuthorityDecision, AuthorityRequest, AuthorityScope, Source, SourceId, SourceRepository,
};
use lighting_store_surreal::SurrealSourceRepository;
use serde::{Deserialize, Serialize};

use crate::authority_ops::{AuthorityOperationError, AuthorityService};

/// Capability granted to a provisioned observer. Read-only by name and by
/// construction: no mutation capability is ever issued on this grant.
pub const OBSERVER_READ_CAPABILITY: &str = "lantern.observer.source_read";
pub const OBSERVER_CAPABILITY_VERSION: &str = "1";

/// Scope key carrying the Switchboard project the observer is bound to.
pub const SCOPE_PROJECT: &str = "project";
/// Scope key carrying the access class; observers always get `read`.
pub const SCOPE_ACCESS: &str = "access";
pub const SCOPE_ACCESS_READ: &str = "read";

/// Principal namespace prefix for Switchboard-delegated identities. A raw
/// Switchboard `endpointId` must never be accepted as a Lantern principal.
pub const OBSERVER_PRINCIPAL_PREFIX: &str = "swb:";

/// The only Switchboard role mapped to a Lantern observer identity.
const OBSERVER_ROLE: &str = "observer";
/// The only Switchboard scope set accepted for observer provisioning.
const OBSERVER_SCOPES: [&str; 1] = ["read"];

/// Switchboard account lifecycle state carried on an identity claim.
/// Matches the Switchboard lifecycle vocabulary; anything but [`Self::Active`]
/// is ineligible for provisioning or reads, regardless of role or scopes.
// Note: `Default` is Active for ergonomic construction only; serde
// deserialisation requires the field to be present. Never add
// `#[serde(default)]` here — that would fail open on a missing state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwitchboardAccountState {
    #[default]
    Active,
    Suspended,
    Retired,
}

/// Default bounded lifetime for a provisioned observer grant. Consumers
/// must re-provision (or rotate) rather than rely on an unbounded grant.
fn default_observer_grant_ttl() -> Duration {
    Duration::hours(1)
}

/// A Switchboard identity claim as handed to Lantern by the caller.
/// Carries no token material and is treated as candidate material: it
/// confers nothing until [`Self::verify`] accepts it and yields a
/// [`VerifiedObserverClaim`], the only type that can mint a principal or a
/// scope on this path. Lantern's authority ledger remains the trust
/// boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchboardObserverClaim {
    pub endpoint_id: String,
    pub project_id: String,
    pub role: String,
    pub scopes: Vec<String>,
    /// Switchboard lifecycle state; only `active` is eligible.
    pub state: SwitchboardAccountState,
    /// Switchboard-side expiry bound on the credential itself, if any.
    pub expires_at: Option<DateTime<Utc>>,
}

impl SwitchboardObserverClaim {
    /// Fail-closed validation: the credential must be `active`, its role
    /// must be exactly `observer`, its scopes exactly `["read"]`, and its
    /// own `expires_at`, if present, must still be in the future at `at`.
    /// Anything else is refused before any grant is constructed. A
    /// `suspended` or `retired` credential is ineligible regardless of its
    /// role or scopes.
    pub fn validate(&self, at: DateTime<Utc>) -> Result<(), AuthorityOperationError> {
        if self.endpoint_id.trim().is_empty() || self.project_id.trim().is_empty() {
            return Err(AuthorityOperationError::Invalid(
                "observer endpoint_id and project_id cannot be blank".to_owned(),
            ));
        }
        if self.state != SwitchboardAccountState::Active {
            return Err(AuthorityOperationError::Invalid(format!(
                "refusing a Switchboard credential in state {:?}: suspended or retired \
                 credentials are ineligible regardless of role or scopes",
                self.state
            )));
        }
        if self.role != OBSERVER_ROLE {
            return Err(AuthorityOperationError::Invalid(format!(
                "refusing to provision Switchboard role {:?} as a Lantern observer",
                self.role
            )));
        }
        if self.scopes.as_slice() != [OBSERVER_SCOPES[0]] {
            return Err(AuthorityOperationError::Invalid(
                "refusing to provision a Switchboard credential whose scopes are not exactly [\"read\"]"
                    .to_owned(),
            ));
        }
        if let Some(expires_at) = self.expires_at
            && expires_at <= at
        {
            return Err(AuthorityOperationError::Invalid(
                "refusing an expired Switchboard credential".to_owned(),
            ));
        }
        Ok(())
    }

    /// The only production path from a raw claim to the authority surface.
    /// The verification time is computed here, never taken from the caller.
    /// A claim accepted here yields a [`VerifiedObserverClaim`]; every
    /// other construction is impossible.
    pub fn verify_now(&self) -> Result<VerifiedObserverClaim, AuthorityOperationError> {
        self.verify_at(Utc::now())
    }

    /// Explicit-time variant for tests and deliberate re-checks. Hidden
    /// from ordinary docs so new callers reach for [`Self::verify_now`].
    #[doc(hidden)]
    pub fn verify_at(
        &self,
        at: DateTime<Utc>,
    ) -> Result<VerifiedObserverClaim, AuthorityOperationError> {
        self.validate(at)?;
        Ok(VerifiedObserverClaim {
            inner: self.clone(),
        })
    }
}

/// A claim that has passed fail-closed validation. Construction is
/// deliberately restricted to [`SwitchboardObserverClaim::verify`], so a
/// principal or grant scope on this path can only ever originate from a
/// validated observer claim — a raw `endpointId` cannot be turned into a
/// principal by any other route in this module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedObserverClaim {
    inner: SwitchboardObserverClaim,
}

impl VerifiedObserverClaim {
    /// The underlying validated claim.
    pub fn claim(&self) -> &SwitchboardObserverClaim {
        &self.inner
    }

    /// The namespaced Lantern principal this claim delegates to.
    pub fn principal_id(&self) -> Result<lighting_core::PrincipalId, AuthorityOperationError> {
        lighting_core::PrincipalId::new(format!(
            "{OBSERVER_PRINCIPAL_PREFIX}{}",
            self.inner.endpoint_id
        ))
        .map_err(|error| AuthorityOperationError::Invalid(error.to_string()))
    }

    /// The authority scope the observer grant carries: exactly
    /// `{project, access=read}`. The observer gate always requests this
    /// exact scope shape, so no additional key can ride along on a read.
    /// (The underlying ledger primitive is superset-tolerant for requests
    /// carrying extra keys; the observer path never relies on that.)
    pub fn scope(&self) -> Result<AuthorityScope, AuthorityOperationError> {
        AuthorityScope::from_pairs([
            (SCOPE_PROJECT, self.inner.project_id.clone()),
            (SCOPE_ACCESS, SCOPE_ACCESS_READ.to_owned()),
        ])
        .map_err(|error| AuthorityOperationError::Invalid(error.to_string()))
    }
}

/// The read-only decision a successful observer authorization yields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverReadAuthorization {
    pub grant_id: lighting_core::AuthorityGrantId,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, thiserror::Error)]
pub enum ObserverReadError {
    #[error("observer read is not authorized: {0}")]
    Denied(String),
    #[error("authority state is unavailable: {0}")]
    Unavailable(String),
    #[error("source read failed: {0}")]
    Source(String),
}

impl From<AuthorityOperationError> for ObserverReadError {
    fn from(error: AuthorityOperationError) -> Self {
        match error {
            AuthorityOperationError::Persistence(message) => {
                ObserverReadError::Unavailable(message)
            }
            other => ObserverReadError::Unavailable(other.to_string()),
        }
    }
}

/// Issues a read-only observer grant for a verified Switchboard identity
/// claim through the existing authenticated control-plane path. The claim
/// is re-verified here at issuance time; the grant's expiry is the minimum
/// of the requested expiry (or the default bounded TTL) and the claim's
/// own `expires_at`, so a grant can never outlive its credential.
pub async fn provision_observer(
    service: &AuthorityService,
    session_id: &str,
    csrf_token: &str,
    claim: &SwitchboardObserverClaim,
    expires_at: Option<DateTime<Utc>>,
) -> Result<lighting_core::AuthorityGrant, AuthorityOperationError> {
    let issued_at = Utc::now();
    let verified = claim.verify_at(issued_at)?;
    let mut effective = expires_at.unwrap_or(issued_at + default_observer_grant_ttl());
    if let Some(claim_expiry) = verified.claim().expires_at {
        effective = effective.min(claim_expiry);
    }
    let grant = crate::authority_dto::GrantIntent {
        delegate_principal_id: verified.principal_id()?,
        capability_id: OBSERVER_READ_CAPABILITY.to_owned(),
        capability_version: OBSERVER_CAPABILITY_VERSION.to_owned(),
        scope: verified.scope()?,
        expires_at: Some(effective),
        constraints: Default::default(),
    };
    service
        .issue_from_control_plane(session_id, csrf_token, grant)
        .await
}

/// Revokes a grant through the existing authenticated control-plane path.
/// This is deliberately the generic control-plane revoke: it accepts any
/// grant id the authenticated session is permitted to revoke, and does not
/// itself check that the delegate principal is `swb:`-namespaced (the
/// operation is deny-only and requires an authenticated control-plane
/// session). LK-side deprovisioning is independent of any Switchboard
/// suspension; both sides must act.
pub async fn revoke_observer(
    service: &AuthorityService,
    session_id: &str,
    csrf_token: &str,
    grant_id: lighting_core::AuthorityGrantId,
) -> Result<lighting_core::AuthorityRevocation, AuthorityOperationError> {
    let intent = crate::authority_dto::RevocationIntent { grant_id };
    service
        .revoke_from_control_plane(session_id, csrf_token, intent)
        .await
}

/// Deterministically checks whether the observer may perform a direct read
/// within its provisioned scope. Only the local authority ledger is
/// consulted; there is no per-read cross-service call. The claim must be
/// verified by the caller before reaching this function.
pub async fn authorize_observer_read(
    service: &AuthorityService,
    verified: &VerifiedObserverClaim,
    requested_project: &str,
) -> Result<ObserverReadAuthorization, ObserverReadError> {
    let requested = AuthorityScope::from_pairs([
        (SCOPE_PROJECT, requested_project.to_owned()),
        (SCOPE_ACCESS, SCOPE_ACCESS_READ.to_owned()),
    ])
    .map_err(|error| ObserverReadError::Denied(error.to_string()))?;
    let check = lighting_core::AuthorityCheck {
        request: AuthorityRequest {
            action_id: format!("observer-read-{}", uuid::Uuid::new_v4().simple()),
            principal_id: verified
                .principal_id()
                .map_err(|error| ObserverReadError::Denied(error.to_string()))?,
            capability_id: OBSERVER_READ_CAPABILITY.to_owned(),
            capability_version: OBSERVER_CAPABILITY_VERSION.to_owned(),
            scope: requested,
            constraints: Default::default(),
        },
        at: Utc::now(),
    };
    match service.check(&check).await? {
        AuthorityDecision::Allow {
            grant_id,
            expires_at,
        } => Ok(ObserverReadAuthorization {
            grant_id,
            expires_at,
        }),
        AuthorityDecision::Deny { .. } => Err(ObserverReadError::Denied(
            "denied by the authority ledger for the requested scope".to_owned(),
        )),
    }
}

/// Composes the observer authorization check with a direct read of the
/// Source repository. The read happens only after the local ledger allows
/// it; a denied observer never touches stored content.
pub struct ObserverSourceReadGate {
    authority: Arc<AuthorityService>,
    sources: Arc<SurrealSourceRepository>,
}

impl ObserverSourceReadGate {
    pub fn new(authority: Arc<AuthorityService>, sources: Arc<SurrealSourceRepository>) -> Self {
        Self { authority, sources }
    }

    pub async fn read_source(
        &self,
        verified: &VerifiedObserverClaim,
        requested_project: &str,
        source_id: &SourceId,
    ) -> Result<Source, ObserverReadError> {
        authorize_observer_read(&self.authority, verified, requested_project).await?;
        self.sources
            .get(source_id)
            .await
            .map_err(|error| ObserverReadError::Source(error.to_string()))?
            .ok_or_else(|| ObserverReadError::Source("source not found".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> DateTime<Utc> {
        Utc::now()
    }

    fn claim() -> SwitchboardObserverClaim {
        SwitchboardObserverClaim {
            endpoint_id: "pip".to_owned(),
            project_id: "proj-lifecycle-nisaba".to_owned(),
            role: "observer".to_owned(),
            scopes: vec!["read".to_owned()],
            state: SwitchboardAccountState::Active,
            expires_at: None,
        }
    }

    #[test]
    fn validation_refuses_everything_but_active_observer_read() {
        let now = at();
        let mut mutated = claim();
        mutated.role = "agent".to_owned();
        assert!(mutated.verify_at(now).is_err());

        let mut mutated = claim();
        mutated.scopes = vec!["read".to_owned(), "write".to_owned()];
        assert!(mutated.verify_at(now).is_err());

        let mut mutated = claim();
        mutated.scopes = vec!["write".to_owned()];
        assert!(mutated.verify_at(now).is_err());

        let mut mutated = claim();
        mutated.endpoint_id = "  ".to_owned();
        assert!(mutated.verify_at(now).is_err());

        // Suspended and retired credentials are ineligible regardless of
        // role or scopes.
        let mut mutated = claim();
        mutated.state = SwitchboardAccountState::Suspended;
        assert!(mutated.verify_at(now).is_err());

        let mut mutated = claim();
        mutated.state = SwitchboardAccountState::Retired;
        assert!(mutated.verify_at(now).is_err());

        let mut mutated = claim();
        mutated.state = SwitchboardAccountState::Suspended;
        mutated.role = "agent".to_owned();
        mutated.scopes = vec!["read".to_owned(), "write".to_owned()];
        assert!(mutated.verify_at(now).is_err());

        // An expired claim is ineligible from its expiresAt onward.
        let mut mutated = claim();
        mutated.expires_at = Some(now - Duration::seconds(1));
        assert!(mutated.verify_at(now).is_err());

        assert!(claim().verify_at(now).is_ok());
    }

    #[test]
    fn raw_claims_cannot_mint_principals_or_scopes() {
        // principal_id and scope exist only on VerifiedObserverClaim, which
        // is constructible only through verify. Compile-time enforcement is
        // the point; this asserts the verified path works and namespaces.
        let verified = claim().verify_at(at()).unwrap();
        let principal = verified.principal_id().unwrap();
        assert_eq!(principal.to_string(), "swb:pip");
        let scope = verified.scope().unwrap();
        assert_eq!(
            scope.as_map().get(SCOPE_PROJECT),
            Some(&"proj-lifecycle-nisaba".to_owned())
        );
        assert_eq!(
            scope.as_map().get(SCOPE_ACCESS),
            Some(&SCOPE_ACCESS_READ.to_owned())
        );
    }
}
