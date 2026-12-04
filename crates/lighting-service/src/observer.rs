//! Switchboard observer identity mapping (SWB-AGENT-LIFECYCLE-001).
//!
//! A verified Switchboard identity claim with `role: observer` and
//! `scopes: ["read"]` is mapped onto Lantern's existing authority
//! primitives: one exact-scope [`lighting_core::AuthorityGrant`] scoped to
//! the Switchboard project and a read-only capability. Revocation reuses
//! the existing control-plane revocation path.
//!
//! Reads consult only the local authority ledger. The Switchboard
//! identity endpoint is consulted at provisioning time by the caller,
//! never per read: there is deliberately no per-read cross-service
//! dependency. A Switchboard `endpointId` is never used as a Lantern
//! principal directly; it is namespaced under the `swb:` prefix and the
//! grant it delegates is the only source of authority.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use lighting_core::{
    AuthorityDecision, AuthorityRequest, AuthorityScope, Source, SourceId, SourceRepository,
};
use lighting_store_surreal::SurrealSourceRepository;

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

/// Default bounded lifetime for a provisioned observer grant. Consumers
/// must re-provision (or rotate) rather than rely on an unbounded grant.
fn default_observer_grant_ttl() -> Duration {
    Duration::hours(1)
}

/// A verified Switchboard identity claim, already checked by the caller
/// against `GET /api/v1/auth/identity` (or a cache bounded by `expiresAt`).
/// The claim never carries token material and is treated as candidate
/// material here: Lantern's authority ledger remains the trust boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchboardObserverClaim {
    pub endpoint_id: String,
    pub project_id: String,
    pub role: String,
    pub scopes: Vec<String>,
}

impl SwitchboardObserverClaim {
    /// Fail-closed validation: only `role: observer` with exactly
    /// `scopes: ["read"]` may be provisioned. Anything else is refused
    /// before any grant is constructed.
    pub fn validate(&self) -> Result<(), AuthorityOperationError> {
        if self.endpoint_id.trim().is_empty() || self.project_id.trim().is_empty() {
            return Err(AuthorityOperationError::Invalid(
                "observer endpoint_id and project_id cannot be blank".to_owned(),
            ));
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
        Ok(())
    }

    /// The namespaced Lantern principal this claim delegates to.
    pub fn principal_id(&self) -> Result<lighting_core::PrincipalId, AuthorityOperationError> {
        lighting_core::PrincipalId::new(format!("{OBSERVER_PRINCIPAL_PREFIX}{}", self.endpoint_id))
            .map_err(|error| AuthorityOperationError::Invalid(error.to_string()))
    }

    /// The exact authority scope the observer grant carries. Matching is
    /// exact, so a request for any other project or access class cannot
    /// smuggle past the grant.
    pub fn scope(&self) -> Result<AuthorityScope, AuthorityOperationError> {
        AuthorityScope::from_pairs([
            (SCOPE_PROJECT, self.project_id.clone()),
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
/// claim through the existing authenticated control-plane path.
pub async fn provision_observer(
    service: &AuthorityService,
    session_id: &str,
    csrf_token: &str,
    claim: &SwitchboardObserverClaim,
    expires_at: Option<DateTime<Utc>>,
) -> Result<lighting_core::AuthorityGrant, AuthorityOperationError> {
    claim.validate()?;
    let issued_at = Utc::now();
    let expires_at = expires_at.unwrap_or(issued_at + default_observer_grant_ttl());
    let grant = crate::authority_dto::GrantIntent {
        delegate_principal_id: claim.principal_id()?,
        capability_id: OBSERVER_READ_CAPABILITY.to_owned(),
        capability_version: OBSERVER_CAPABILITY_VERSION.to_owned(),
        scope: claim.scope()?,
        expires_at: Some(expires_at),
        constraints: Default::default(),
    };
    service
        .issue_from_control_plane(session_id, csrf_token, grant)
        .await
}

/// Revokes a provisioned observer grant through the existing authenticated
/// control-plane path. LK-side deprovisioning is independent of any
/// Switchboard suspension; both sides must act.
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
/// consulted; there is no per-read cross-service call.
pub async fn authorize_observer_read(
    service: &AuthorityService,
    claim: &SwitchboardObserverClaim,
    requested_project: &str,
) -> Result<ObserverReadAuthorization, ObserverReadError> {
    claim
        .validate()
        .map_err(|error| ObserverReadError::Denied(error.to_string()))?;
    let requested = AuthorityScope::from_pairs([
        (SCOPE_PROJECT, requested_project.to_owned()),
        (SCOPE_ACCESS, SCOPE_ACCESS_READ.to_owned()),
    ])
    .map_err(|error| ObserverReadError::Denied(error.to_string()))?;
    let check = lighting_core::AuthorityCheck {
        request: AuthorityRequest {
            action_id: format!("observer-read-{}", uuid::Uuid::new_v4().simple()),
            principal_id: claim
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
        claim: &SwitchboardObserverClaim,
        requested_project: &str,
        source_id: &SourceId,
    ) -> Result<Source, ObserverReadError> {
        authorize_observer_read(&self.authority, claim, requested_project).await?;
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

    fn claim() -> SwitchboardObserverClaim {
        SwitchboardObserverClaim {
            endpoint_id: "pip".to_owned(),
            project_id: "proj-lifecycle-nisaba".to_owned(),
            role: "observer".to_owned(),
            scopes: vec!["read".to_owned()],
        }
    }

    #[test]
    fn validation_refuses_everything_but_observer_read() {
        let mut mutated = claim();
        mutated.role = "agent".to_owned();
        assert!(mutated.validate().is_err());

        let mut mutated = claim();
        mutated.scopes = vec!["read".to_owned(), "write".to_owned()];
        assert!(mutated.validate().is_err());

        let mut mutated = claim();
        mutated.scopes = vec!["write".to_owned()];
        assert!(mutated.validate().is_err());

        let mut mutated = claim();
        mutated.endpoint_id = "  ".to_owned();
        assert!(mutated.validate().is_err());

        assert!(claim().validate().is_ok());
    }

    #[test]
    fn principal_is_namespaced_and_scope_is_exact() {
        let principal = claim().principal_id().unwrap();
        assert_eq!(principal.to_string(), "swb:pip");
        let scope = claim().scope().unwrap();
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
