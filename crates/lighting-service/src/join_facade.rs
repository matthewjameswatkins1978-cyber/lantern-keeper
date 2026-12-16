//! Join facade authority: who may admit, and who may change a role.
//!
//! This is the decision layer of the Knockknock facade, deliberately separated from the HTTP
//! surface. Every question a join route has to answer is answered here, in one place, so the
//! answers can be exhaustively tested instead of exercised once through plumbing.
//!
//! Three rules, each a consequence of the direction that the PROVIDER is the sole effective grant
//! authority and that a join is ADMISSION, not authority:
//!
//! 1. **Deciding is a role question, not a scope question.** Only `Owner` and `Steward` may
//!    decide. An ordinary agent holding read-write on a scope must not be able to approve another
//!    agent's access to that same scope — that is escalation by proxy, and it is exactly what a
//!    scope-based check would allow while passing every route test.
//! 2. **A decision cannot widen beyond the decider's own ceiling.** Approving grants that the
//!    steward does not hold is refused, so a compromised steward cannot mint authority it lacks.
//! 3. **Role mutation is Owner-only.** A steward administers access; it does not create peers.
//!
//! What this module deliberately does NOT do: read `join_request`, `join_cas` or `join_receipt`
//! for authority. Those are admission records. Authority always comes from the provider's current
//! grants, passed in by the caller, so there is one source of truth and no second ledger.

use lighting_core::PrincipalId;
use lighting_core::identity::{AccessPrincipal, PrincipalRole, ScopeGrant};
use lighting_core::knockknock::{JoinRequest, within_ceiling};
use lighting_store_surreal::SurrealIdentityRepository;
use lighting_store_surreal::knockknock_store::{
    JoinStoreError, ProvisionPlan, SurrealJoinRepository,
};
use serde_json::{Value, json};

/// Both steward transports resolve the fingerprint from the immutable machine attestation.
pub async fn approve_machine_join(
    identity: &SurrealIdentityRepository,
    repo: &SurrealJoinRepository,
    stored: &JoinRequest,
    expected_revision: i64,
    idempotency_key: &str,
    actor: &str,
    mut grants: Vec<ScopeGrant>,
) -> Result<Value, JoinStoreError> {
    let binding = repo
        .machine_binding(&stored.request_id)
        .await?
        .ok_or(JoinStoreError::BindingUnverified)?;
    if stored.state == lighting_core::knockknock::JoinState::Pending {
        let enroller =
            PrincipalId::new(binding.issuer).map_err(|_| JoinStoreError::BindingUnverified)?;
        let machine = identity
            .principal(&enroller)
            .await
            .map_err(|_| JoinStoreError::Query("enroller authority unavailable".into()))?
            .filter(AccessPrincipal::active)
            .ok_or(JoinStoreError::BindingUnverified)?;
        let ceiling = identity
            .grants_for(&enroller)
            .await
            .map_err(|_| JoinStoreError::Query("enroller ceiling unavailable".into()))?;
        DecisionAuthority::new(&machine, &ceiling)
            .may_enrol(&stored.requested_grants)
            .map_err(|_| JoinStoreError::BindingUnverified)?;
    }
    grants.sort_by(|a, b| a.scope.cmp(&b.scope));
    let actor_key = lighting_core::identity::credential_fingerprint(actor)
        .map_err(|_| JoinStoreError::BindingUnverified)?;
    let principal = format!(
        "kk-{}",
        lighting_core::identity::credential_fingerprint(&stored.identity_key)
            .map_err(|_| JoinStoreError::BindingUnverified)?
    );
    let intent = json!([stored.request_id, expected_revision, grants]);
    let intent_hash = lighting_core::identity::credential_fingerprint(&intent.to_string())
        .map_err(|_| JoinStoreError::BindingUnverified)?;
    let key = format!("{actor_key}:{idempotency_key}");
    let receipt = repo
        .approve_authenticated(&ProvisionPlan {
            request_id: &stored.request_id,
            expected_revision,
            principal_id: &principal,
            credential_fingerprint: &binding.fingerprint,
            grants: &grants,
            actor,
            idempotency_key: &key,
            intent_hash: &intent_hash,
            now_secs: chrono::Utc::now().timestamp(),
        })
        .await?;
    Ok(json!({
        "request_id": receipt.request_id, "principal": receipt.principal,
        "actor": actor, "state": receipt.state.as_str(), "revision": receipt.revision,
        "outcome": receipt.outcome, "effective_verified": receipt.effective_verified,
        "before_grants": [], "after_grants": grants,
        "binding_status": "bound", "next_action": "authenticate_with_recipient_bearer",
    }))
}

/// Why a caller may not perform an administrative join action.
///
/// Every variant is a distinct, testable refusal rather than one generic "forbidden", because the
/// remedy differs: a caller who is not an administrator needs a role, a caller outside its ceiling
/// needs a wider grant or a narrower request, and neither is the other's problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinRefusal {
    /// The caller is authenticated but is not an administrator (ordinary, enroller or broker).
    NotAdministrator {
        role: PrincipalRole,
    },
    /// The caller may administer, but not this much: a requested grant exceeds its own ceiling.
    OutsideCeiling {
        scope: String,
    },
    /// Only the owner may change a role, including its own.
    OwnerOnly {
        action: &'static str,
    },
    TargetOutsideAuthority,
    TargetNotFound,
    IdentityUnavailable,
    BindingUnverified,
}

impl JoinRefusal {
    /// A stable machine-readable code, so a client branches on a value rather than a sentence.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAdministrator { .. } => "join_not_administrator",
            Self::OutsideCeiling { .. } => "join_outside_ceiling",
            Self::OwnerOnly { .. } => "join_owner_only",
            Self::TargetOutsideAuthority => "join_target_outside_authority",
            Self::TargetNotFound => "join_principal_not_found",
            Self::IdentityUnavailable => "identity_unavailable",
            Self::BindingUnverified => "join_binding_unverified",
        }
    }

    /// One sentence an operator can act on.
    pub fn message(&self) -> String {
        match self {
            Self::NotAdministrator { role } => format!(
                "a {} principal may not decide joins; only the owner or a steward may",
                role.as_str()
            ),
            Self::OutsideCeiling { scope } => format!(
                "the requested grants include {scope}, which the caller does not hold; a decision cannot widen beyond the decider's own ceiling"
            ),
            Self::OwnerOnly { action } => format!("only the owner may {action}"),
            Self::TargetOutsideAuthority => "target is outside the steward's authority".into(),
            Self::TargetNotFound => "join principal not found".into(),
            Self::IdentityUnavailable => "identity store unavailable".into(),
            Self::BindingUnverified => "Knockknock requires a trusted recipient verifier and a server-verified binding for the exact recipient and credential digest".into(),
        }
    }
}

/// A caller's administrative authority, derived from the provider's current state.
///
/// Constructed per request from the authenticated principal and its live grants — never from
/// request body fields, and never cached across requests, so a revoked grant takes effect on the
/// next call rather than at the next restart.
pub struct DecisionAuthority<'a> {
    principal: &'a AccessPrincipal,
    grants: &'a [ScopeGrant],
}

impl<'a> DecisionAuthority<'a> {
    pub fn new(principal: &'a AccessPrincipal, grants: &'a [ScopeGrant]) -> Self {
        Self { principal, grants }
    }

    pub fn role(&self) -> PrincipalRole {
        self.principal.role
    }

    /// May this caller decide a join that would grant exactly `requested`?
    ///
    /// Checked in the order that produces the most useful refusal: role first (a non-administrator
    /// learns that before learning about ceilings it will never be allowed to use), then ceiling.
    pub fn may_decide(&self, requested: &[ScopeGrant]) -> Result<(), JoinRefusal> {
        if !self.principal.may_administer() {
            return Err(JoinRefusal::NotAdministrator {
                role: self.principal.role,
            });
        }
        for grant in requested {
            if !within_ceiling(grant, self.grants) {
                return Err(JoinRefusal::OutsideCeiling {
                    scope: format!("{:?}", grant.scope),
                });
            }
        }
        Ok(())
    }

    pub async fn manage_target(
        &self,
        identity: &SurrealIdentityRepository,
        id: &PrincipalId,
    ) -> Result<(AccessPrincipal, Vec<ScopeGrant>), JoinRefusal> {
        self.may_decide(&[])?;
        let target = identity
            .principal(id)
            .await
            .map_err(|_| JoinRefusal::IdentityUnavailable)?
            .ok_or(JoinRefusal::TargetNotFound)?;
        if self.role() == PrincipalRole::Steward && target.role != PrincipalRole::Ordinary {
            return Err(JoinRefusal::TargetOutsideAuthority);
        }
        let grants = identity
            .grants_for(id)
            .await
            .map_err(|_| JoinRefusal::IdentityUnavailable)?;
        if self.role() == PrincipalRole::Steward && self.may_decide(&grants).is_err() {
            return Err(JoinRefusal::TargetOutsideAuthority);
        }
        Ok((target, grants))
    }

    pub async fn may_access_join(
        &self,
        identity: &SurrealIdentityRepository,
        join: &JoinRequest,
    ) -> Result<(), JoinRefusal> {
        self.may_decide(&[])?;
        if self.role() == PrincipalRole::Steward {
            if join.requested_grants.is_empty() || self.may_decide(&join.requested_grants).is_err()
            {
                return Err(JoinRefusal::TargetOutsideAuthority);
            }
            if let Some(principal) = &join.principal {
                let id = PrincipalId::new(principal.clone())
                    .map_err(|_| JoinRefusal::TargetOutsideAuthority)?;
                self.manage_target(identity, &id).await?;
            }
        }
        Ok(())
    }

    pub async fn visible_joins<'b>(
        &self,
        identity: &SurrealIdentityRepository,
        joins: &'b [JoinRequest],
    ) -> Result<Vec<&'b JoinRequest>, JoinRefusal> {
        let mut visible = Vec::new();
        for join in joins {
            match self.may_access_join(identity, join).await {
                Ok(()) => visible.push(join),
                Err(JoinRefusal::TargetOutsideAuthority | JoinRefusal::TargetNotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(visible)
    }

    /// May this caller create a NEW ordinary identity without a conversational decision?
    ///
    /// A pre-authorised machine enroller may create within its fixed scopes and nothing else: it
    /// may not decide a join, and it may not touch an existing identity. Its ceiling still applies,
    /// so a machine cannot enrol an agent with more access than the machine itself holds.
    pub fn may_enrol(&self, requested: &[ScopeGrant]) -> Result<(), JoinRefusal> {
        match self.principal.role {
            PrincipalRole::Enroller if self.principal.active() => {
                for grant in requested {
                    if !within_ceiling(grant, self.grants) {
                        return Err(JoinRefusal::OutsideCeiling {
                            scope: format!("{:?}", grant.scope),
                        });
                    }
                }
                Ok(())
            }
            role => Err(JoinRefusal::NotAdministrator { role }),
        }
    }

    /// May this caller change a principal's role?
    ///
    /// Owner only. A steward that could change roles could promote itself, which would make every
    /// other ceiling in this module decorative.
    pub fn may_change_role(&self) -> Result<(), JoinRefusal> {
        if self.principal.role == PrincipalRole::Owner {
            Ok(())
        } else {
            Err(JoinRefusal::OwnerOnly {
                action: "change a principal's role",
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lighting_core::identity::{AccessPrincipal, PrincipalState};
    use lighting_core::{PrincipalId, Scope};

    fn scope(project: &str) -> Scope {
        let mut scope = Scope::new();
        scope.insert("project".to_owned(), project.to_owned());
        scope
    }

    fn grant(project: &str, can_read: bool, can_write: bool) -> ScopeGrant {
        ScopeGrant::new(scope(project), can_read, can_write).expect("grant")
    }

    fn principal(role: PrincipalRole) -> AccessPrincipal {
        AccessPrincipal::new(
            PrincipalId::new("principal:test").expect("id"),
            PrincipalState::Active,
            role,
        )
    }

    #[test]
    fn an_ordinary_principal_with_read_write_cannot_decide() {
        // The case that matters most: scope authority is not administrative authority. This is the
        // assertion a scope-based check would fail while passing every route test.
        let caller = principal(PrincipalRole::Ordinary);
        let grants = vec![grant("lantern", true, true)];
        let authority = DecisionAuthority::new(&caller, &grants);
        let refusal = authority
            .may_decide(&[grant("lantern", true, false)])
            .expect_err("an ordinary principal must not decide");
        assert_eq!(
            refusal,
            JoinRefusal::NotAdministrator {
                role: PrincipalRole::Ordinary
            }
        );
        assert_eq!(refusal.code(), "join_not_administrator");
        assert!(
            refusal
                .message()
                .contains("only the owner or a steward may")
        );
    }

    #[test]
    fn an_enroller_cannot_decide_and_a_broker_cannot_decide() {
        for role in [PrincipalRole::Enroller, PrincipalRole::Broker] {
            let caller = principal(role);
            let grants = vec![grant("lantern", true, true)];
            let authority = DecisionAuthority::new(&caller, &grants);
            assert!(
                matches!(
                    authority.may_decide(&[grant("lantern", true, false)]),
                    Err(JoinRefusal::NotAdministrator { .. })
                ),
                "{role:?} must not decide"
            );
        }
    }

    #[test]
    fn a_steward_decides_within_its_own_ceiling() {
        let caller = principal(PrincipalRole::Steward);
        let grants = vec![grant("lantern", true, true)];
        let authority = DecisionAuthority::new(&caller, &grants);
        assert!(
            authority
                .may_decide(&[grant("lantern", true, true)])
                .is_ok()
        );
        // Narrowing a request is always allowed: less authority than the ceiling is never a
        // widening.
        assert!(
            authority
                .may_decide(&[grant("lantern", true, false)])
                .is_ok()
        );
    }

    #[test]
    fn a_steward_cannot_decide_beyond_its_ceiling() {
        let caller = principal(PrincipalRole::Steward);
        let grants = vec![grant("lantern", true, false)];
        let authority = DecisionAuthority::new(&caller, &grants);
        let refusal = authority
            .may_decide(&[grant("lantern", true, true)])
            .expect_err("a write grant beyond a read-only ceiling must be refused");
        assert!(matches!(refusal, JoinRefusal::OutsideCeiling { .. }));
        assert_eq!(refusal.code(), "join_outside_ceiling");
    }

    #[test]
    fn a_scope_the_steward_does_not_hold_is_outside_the_ceiling() {
        let caller = principal(PrincipalRole::Steward);
        let grants = vec![grant("lantern", true, true)];
        let authority = DecisionAuthority::new(&caller, &grants);
        assert!(matches!(
            authority.may_decide(&[grant("other-project", true, true)]),
            Err(JoinRefusal::OutsideCeiling { .. })
        ));
    }

    #[test]
    fn only_the_owner_may_change_a_role() {
        let owner = principal(PrincipalRole::Owner);
        let owner_grants = vec![grant("lantern", true, true)];
        assert!(
            DecisionAuthority::new(&owner, &owner_grants)
                .may_change_role()
                .is_ok()
        );

        // A steward that could change roles could promote itself, which would make every ceiling
        // in this module decorative.
        for role in [
            PrincipalRole::Steward,
            PrincipalRole::Ordinary,
            PrincipalRole::Enroller,
            PrincipalRole::Broker,
        ] {
            let caller = principal(role);
            let grants = vec![grant("lantern", true, true)];
            let refusal = DecisionAuthority::new(&caller, &grants)
                .may_change_role()
                .expect_err("only the owner may change a role");
            assert_eq!(refusal.code(), "join_owner_only");
        }
    }

    #[test]
    fn an_enroller_may_enrol_within_its_ceiling_and_not_beyond() {
        let caller = principal(PrincipalRole::Enroller);
        let grants = vec![grant("lantern", true, false)];
        let authority = DecisionAuthority::new(&caller, &grants);
        assert!(
            authority
                .may_enrol(&[grant("lantern", true, false)])
                .is_ok()
        );
        assert!(matches!(
            authority.may_enrol(&[grant("lantern", true, true)]),
            Err(JoinRefusal::OutsideCeiling { .. })
        ));
    }

    #[test]
    fn only_an_enroller_may_enrol() {
        for role in [
            PrincipalRole::Ordinary,
            PrincipalRole::Steward,
            PrincipalRole::Owner,
            PrincipalRole::Broker,
        ] {
            let caller = principal(role);
            let grants = vec![grant("lantern", true, true)];
            assert!(
                matches!(
                    DecisionAuthority::new(&caller, &grants)
                        .may_enrol(&[grant("lantern", true, false)]),
                    Err(JoinRefusal::NotAdministrator { .. })
                ),
                "{role:?} must not use the machine-enrolment path"
            );
        }
    }
}
