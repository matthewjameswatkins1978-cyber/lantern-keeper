//! Project Knockknock (KNOCKKNOCK-001 draft.2) — the join/pairing slice of Latchkey.
//!
//! This module is deliberately *not* a second identity system. It models only the part that
//! does not already exist in the provider: a pending join that grants nothing, a steward
//! decision bounded by a consent ceiling, and the four persisted lifecycle states. Every
//! effect it authorises compiles down to the existing `access_set` + `access_bind_credential`
//! handlers, so there is one ledger of authority and no parallel one.
//!
//! What is enforced here rather than by prompt or by caller honesty:
//!
//! * **A pending join grants nothing.** `JoinRequest::effective_grants` returns an empty slice
//!   until the request is `Approved`, so a caller cannot read the requested grants as effective
//!   ones by accident.
//! * **Verification is a precondition, not a field.** `VerifiedRecipient` can only be built from
//!   a trusted channel (enroller machine, owner consent, steward invitation). A model-supplied
//!   subject string cannot construct one, which is the difference between an identity claim and
//!   an identity.
//! * **The steward ceiling intersects, never widens.** Approval is refused when any requested
//!   grant exceeds the approver's own ceiling, so a steward cannot mint authority it does not
//!   hold.
//! * **Expiry is rechecked at approval.** A request that was pending when the steward opened the
//!   screen and expired before the decision does not approve on a stale read.
//! * **A pre-authorised enroller creates only.** `enroller_may_modify` refuses any existing
//!   principal, so machine enrolment can add ordinary identities inside fixed scopes and can
//!   never edit, elevate or revive one.
//!
//! The persisted states are exactly `PENDING`, `APPROVED`, `DENIED`, `EXPIRED`. `CONNECTED` is an
//! observation made by a later authenticated read, not a stored lifecycle state — storing it
//! would let a transport success masquerade as a durable fact.
//!
//! **How far the "enforced in types" claim actually reaches (Ember K5).** The checks above are
//! enforced by the domain functions, but `VerifiedRecipient::new` and the `JoinRequest` fields
//! are public, so a caller that constructs or mutates them directly bypasses the invariants. The
//! honest claim is therefore narrower than it first read: the facade is the only writer in this
//! build, and `decide`/`effective_grants` are trustworthy for rows that arrived through it.
//! Making construction crate-private would require the store crate to gain a restore constructor,
//! which is a deliberate change rather than a passing one, so it is recorded as a known limit
//! instead of being asserted away.

use crate::Scope;
use crate::identity::{IdentityError, PrincipalState, ScopeGrant};

/// Default pending TTL: 24 hours. A short-lived invitation/exchange proof is a separate,
/// single-use artefact and does not extend this.
pub const PENDING_TTL_SECS: i64 = 24 * 60 * 60;

/// A client waits at most ten minutes in the foreground before parking.
pub const RESUME_MAX_WAIT_SECS: i64 = 600;

/// Bounded resume backoff, in seconds: 5, 15, 30, then capped at 60.
pub const RESUME_BACKOFF_SECS: [i64; 3] = [5, 15, 30];
pub const RESUME_BACKOFF_CAP_SECS: i64 = 60;

/// The four persisted join states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinState {
    Pending,
    Approved,
    Denied,
    Expired,
}

impl JoinState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "denied" => Some(Self::Denied),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }
}

/// How the recipient's identity was established. There is no `CallerSupplied` variant: a
/// subject asserted in tool arguments is not an identity, and the type system should say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedChannel {
    /// An existing pre-authorised machine enroller, acting within its fixed scopes.
    EnrollerMachine,
    /// The owner completed a supported host consent flow.
    OwnerConsent,
    /// A steward issued a single-use invitation to an independently verified recipient.
    StewardInvitation,
}

impl VerifiedChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnrollerMachine => "enroller_machine",
            Self::OwnerConsent => "owner_consent",
            Self::StewardInvitation => "steward_invitation",
        }
    }

    /// Only a machine enroller may create an identity without a conversational decision.
    pub fn may_self_approve(self) -> bool {
        matches!(self, Self::EnrollerMachine)
    }
}

/// An independently verified recipient. Constructing one requires a trusted channel *and* a
/// non-blank issuer/subject pair, because "verified" with no issuer is an assertion, not a fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRecipient {
    issuer: String,
    subject: String,
    channel: VerifiedChannel,
}

impl VerifiedRecipient {
    pub fn new(
        issuer: impl Into<String>,
        subject: impl Into<String>,
        channel: VerifiedChannel,
    ) -> Result<Self, KnockknockError> {
        let issuer = issuer.into().trim().to_owned();
        let subject = subject.into().trim().to_owned();
        if issuer.is_empty() || subject.is_empty() {
            return Err(KnockknockError::IdentityUnverified {
                reason: "issuer and subject must both be present",
            });
        }
        Ok(Self {
            issuer,
            subject,
            channel,
        })
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn channel(&self) -> VerifiedChannel {
        self.channel
    }

    /// Stable key for identity uniqueness: the verified issuer/subject pair, never a display
    /// label. Two knocks from the same verified subject are the same identity even if the label
    /// differs, and that is what prevents duplicate principals.
    pub fn identity_key(&self) -> String {
        // Length-prefixed, never delimiter-joined (Ember K2): `("a|b", "c")` and `("a", "b|c")`
        // both rendered as `a|b|c` and would share one uniqueness slot, letting one verified
        // subject occupy another's identity.
        format!(
            "{}:{}|{}:{}",
            self.issuer.len(),
            self.issuer,
            self.subject.len(),
            self.subject
        )
    }
}

#[derive(Debug)]
pub enum KnockknockError {
    /// No independently verified recipient: the knock cannot be persisted at all.
    IdentityUnverified {
        reason: &'static str,
    },
    /// The broker had not prepared a credential binding before the join was submitted.
    BindingAbsent,
    /// A requested scope could not be normalised.
    ScopeInvalid {
        reason: &'static str,
    },
    /// The same canonical scope was requested twice.
    DuplicateScopeGrant {
        scope: String,
    },
    /// An approval that would grant nothing. It would consume the pending state and revision
    /// while granting no authority, so it is refused rather than applied.
    ApprovalGrantsNothing,
    /// A requested grant lies outside the approver's own ceiling.
    OutsideStewardCeiling {
        scope: String,
    },
    /// The verified subject already has a principal.
    DuplicateIdentity {
        identity_key: String,
    },
    /// Revision predicate failed: the caller acted on a stale read.
    StaleRevision {
        expected: i64,
        actual: i64,
    },
    /// The request is past its TTL and must be transitioned to `Expired`, not approved.
    Expired,
    /// A decision arrived for a request that is no longer pending.
    NotPending {
        state: JoinState,
    },
    /// Same idempotency key, different normalised intent.
    IdempotencyConflict,
    /// A pre-authorised enroller attempted to modify an identity that already exists.
    EnrollerCannotModifyExisting {
        principal: String,
    },
    /// A role change was requested through the ordinary access surface.
    RoleMutationRefused,
    Identity(IdentityError),
}

impl From<IdentityError> for KnockknockError {
    fn from(error: IdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Hand-written rather than derived: `IdentityError` is not `PartialEq`, and widening it to be
/// so would let an equality check stand in for the error classification callers actually make.
/// The `Identity` arm compares its rendered form, which is stable for diagnostics and never used
/// as control flow.
impl PartialEq for KnockknockError {
    fn eq(&self, other: &Self) -> bool {
        use KnockknockError::*;
        match (self, other) {
            (IdentityUnverified { reason: a }, IdentityUnverified { reason: b }) => a == b,
            (BindingAbsent, BindingAbsent) | (Expired, Expired) => true,
            (ScopeInvalid { reason: a }, ScopeInvalid { reason: b }) => a == b,
            (DuplicateScopeGrant { scope: a }, DuplicateScopeGrant { scope: b }) => a == b,
            (ApprovalGrantsNothing, ApprovalGrantsNothing) => true,
            (IdempotencyConflict, IdempotencyConflict) => true,
            (RoleMutationRefused, RoleMutationRefused) => true,
            (OutsideStewardCeiling { scope: a }, OutsideStewardCeiling { scope: b }) => a == b,
            (DuplicateIdentity { identity_key: a }, DuplicateIdentity { identity_key: b }) => {
                a == b
            }
            (
                EnrollerCannotModifyExisting { principal: a },
                EnrollerCannotModifyExisting { principal: b },
            ) => a == b,
            (
                StaleRevision {
                    expected: a,
                    actual: b,
                },
                StaleRevision {
                    expected: c,
                    actual: d,
                },
            ) => a == c && b == d,
            (NotPending { state: a }, NotPending { state: b }) => a == b,
            (Identity(a), Identity(b)) => format!("{a:?}") == format!("{b:?}"),
            _ => false,
        }
    }
}

impl Eq for KnockknockError {}

/// The authority a steward may hand out: their own effective grants.
pub type Ceiling = Vec<ScopeGrant>;

/// True when the requested grant is contained by the ceiling for the same canonical scope.
///
/// Containment is per canonical scope and per bit: a ceiling entry for `project=lantern` with
/// read only cannot authorise a requested read+write on that scope, and a wider scope is never
/// authorised by a narrower ceiling.
pub fn within_ceiling(requested: &ScopeGrant, ceiling: &[ScopeGrant]) -> bool {
    // An uninhabitable scope authorises nothing: an un-normalisable request is refused rather
    // than compared as raw text (Ember K1).
    let Some(wanted) = canonical(&requested.scope) else {
        return false;
    };
    ceiling.iter().any(|held| {
        canonical(&held.scope).is_some_and(|held_scope| {
            held_scope == wanted
                && (held.can_read || !requested.can_read)
                && (held.can_write || !requested.can_write)
        })
    })
}

/// Canonicalise through the SAME function the native capture path uses.
///
/// Ember K1: an earlier hand-rolled lowercasing of every value authorised a requested
/// `project:lantern` against a ceiling holding `project:Lantern`. Native `normalize_scope`
/// lowercases only the folding families (os/context) and preserves the project value, so my
/// second implementation was both wrong and unnecessary. One normalisation authority, reused.
fn canonical(scope: &Scope) -> Option<Scope> {
    crate::normalize_scope(scope).ok()
}

/// Outcome classes named by the spec's receipt. They describe what happened, so a caller never
/// has to infer "unchanged" from an absent diff or "conflict" from a message string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinOutcome {
    Applied { state: JoinState, revision: i64 },
    Unchanged { state: JoinState, revision: i64 },
    Pending { revision: i64, expires_at: i64 },
    Denied { reason: String },
    Conflict { expected: i64, actual: i64 },
}

/// A persisted join request. `principal` stays `None` until approval, because a pending join
/// must not be able to reserve an identity that a denial would then have to unmint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequest {
    pub request_id: String,
    pub label: String,
    pub identity_key: String,
    pub channel: VerifiedChannel,
    pub requested_grants: Vec<ScopeGrant>,
    pub approved_grants: Option<Vec<ScopeGrant>>,
    pub machine_proof_expires_at: Option<i64>,
    /// Reference to the broker-prepared credential, never the credential itself.
    pub binding_ref: String,
    pub state: JoinState,
    pub principal: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub revision: i64,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub decision_reason: Option<String>,
}

impl JoinRequest {
    /// Open a pending join. Nothing here grants authority: the request is a durable question, and
    /// every effect waits for a decision.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        request_id: impl Into<String>,
        label: impl Into<String>,
        recipient: &VerifiedRecipient,
        requested_grants: Vec<ScopeGrant>,
        binding_ref: impl Into<String>,
        now: i64,
    ) -> Result<Self, KnockknockError> {
        let binding_ref = binding_ref.into();
        if binding_ref.trim().is_empty() {
            // The broker must prepare the credential before the join: a join with no binding
            // reference cannot be approved into a working access, so it is refused at the door
            // rather than becoming a request nobody can fulfil.
            return Err(KnockknockError::BindingAbsent);
        }
        let request_id = request_id.into();
        if request_id.trim().is_empty() {
            return Err(KnockknockError::IdentityUnverified {
                reason: "request id must be present for idempotent retries",
            });
        }
        // Ember K3: duplicate canonical scopes are rejected at the door rather than at approval.
        // Under a write-capable ceiling an approval carrying the same scope twice would leave the
        // effective grant set ambiguous, and the ambiguity would surface only after the fact.
        let mut seen: Vec<Scope> = Vec::new();
        for grant in &requested_grants {
            let normalised = canonical(&grant.scope).ok_or(KnockknockError::ScopeInvalid {
                reason: "scope could not be normalised",
            })?;
            if seen.contains(&normalised) {
                return Err(KnockknockError::DuplicateScopeGrant {
                    scope: format!("{normalised:?}"),
                });
            }
            seen.push(normalised);
        }
        Ok(Self {
            request_id,
            label: label.into(),
            identity_key: recipient.identity_key(),
            channel: recipient.channel(),
            requested_grants,
            approved_grants: None,
            machine_proof_expires_at: None,
            binding_ref,
            state: JoinState::Pending,
            principal: None,
            created_at: now,
            expires_at: now + PENDING_TTL_SECS,
            revision: 0,
            decided_by: None,
            decided_at: None,
            decision_reason: None,
        })
    }

    /// Effective authority. Empty until approved — this is the whole point of the pending state.
    pub fn effective_grants(&self) -> &[ScopeGrant] {
        if self.state == JoinState::Approved {
            self.approved_grants
                .as_deref()
                .unwrap_or(&self.requested_grants)
        } else {
            &[]
        }
    }

    pub fn is_expired(&self, now: i64) -> bool {
        self.state == JoinState::Pending && now >= self.expires_at
    }

    /// Move a stale pending request to `Expired`. Separate from `decide` so a listing can settle
    /// expiry without pretending a decision was made.
    pub fn expire_if_due(&mut self, now: i64) -> JoinOutcome {
        if self.is_expired(now) {
            self.state = JoinState::Expired;
            self.revision += 1;
            return JoinOutcome::Applied {
                state: JoinState::Expired,
                revision: self.revision,
            };
        }
        JoinOutcome::Unchanged {
            state: self.state,
            revision: self.revision,
        }
    }

    /// Apply a steward decision.
    ///
    /// Order matters and is the security property: revision predicate, then liveness, then
    /// ceiling, then identity uniqueness. A stale decision never reaches the ceiling check, so a
    /// steward acting on an outdated screen cannot widen anything on the way to being rejected.
    #[allow(clippy::too_many_arguments)]
    pub fn decide(
        &mut self,
        decision: Decision,
        grants_override: Option<Vec<ScopeGrant>>,
        ceiling: &[ScopeGrant],
        expected_revision: i64,
        decided_by: impl Into<String>,
        now: i64,
    ) -> Result<JoinOutcome, KnockknockError> {
        if expected_revision != self.revision {
            return Ok(JoinOutcome::Conflict {
                expected: expected_revision,
                actual: self.revision,
            });
        }
        if self.state != JoinState::Pending {
            return Err(KnockknockError::NotPending { state: self.state });
        }
        if self.is_expired(now) {
            // Rechecked at approval: a request can expire between the steward opening the screen
            // and confirming it.
            self.state = JoinState::Expired;
            self.revision += 1;
            return Err(KnockknockError::Expired);
        }

        let decided_by = decided_by.into();
        match decision {
            Decision::Deny { reason } => {
                self.state = JoinState::Denied;
                self.decision_reason = Some(reason);
                self.decided_by = Some(decided_by);
                self.decided_at = Some(now);
                self.revision += 1;
                Ok(JoinOutcome::Applied {
                    state: JoinState::Denied,
                    revision: self.revision,
                })
            }
            Decision::Approve { narrower } => {
                let grants = narrower
                    .or(grants_override)
                    .unwrap_or_else(|| self.requested_grants.clone());
                // Narrowing is allowed, widening is not: every grant handed out must be inside
                // the approver's own ceiling.
                if grants.is_empty() {
                    // Ember K4: a zero-grant approval consumes the pending state and the
                    // revision while granting nothing. A decision that gives no authority is a
                    // denial with a reason, not an approval.
                    return Err(KnockknockError::ApprovalGrantsNothing);
                }
                for grant in &grants {
                    if !within_ceiling(grant, ceiling) {
                        return Err(KnockknockError::OutsideStewardCeiling {
                            scope: format!("{:?}", canonical(&grant.scope)),
                        });
                    }
                }
                self.approved_grants = Some(grants);
                self.state = JoinState::Approved;
                self.decided_by = Some(decided_by);
                self.decided_at = Some(now);
                self.revision += 1;
                Ok(JoinOutcome::Applied {
                    state: JoinState::Approved,
                    revision: self.revision,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Approve { narrower: Option<Vec<ScopeGrant>> },
    Deny { reason: String },
}

impl Decision {
    /// Cancel maps to denied with a reason, per the contract: there is no fifth stored state, so a
    /// cancelled knock does not leave a row whose meaning has to be inferred from absence.
    pub fn cancel(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }
}

/// Pre-authorised machine enrolment may create an ordinary identity and nothing else.
///
/// This is the check that keeps an enroller from becoming a general authority source: no modify,
/// no elevate, no revive, and no role change. It is a separate function from `authorize` on
/// purpose, because "may create" and "may administer" are different questions and should not be
/// answerable by one call.
pub fn enroller_may_modify(
    existing_principal: Option<&str>,
    requested_state: Option<PrincipalState>,
) -> Result<(), KnockknockError> {
    if let Some(principal) = existing_principal {
        // A state change is a status mutation and is never an enrolment power, so it is refused
        // before the "already exists" answer: an enroller gets one refusal class for authority it
        // was never granted, and a different one for an identity it may not touch.
        if requested_state.is_some() {
            return Err(KnockknockError::RoleMutationRefused);
        }
        return Err(KnockknockError::EnrollerCannotModifyExisting {
            principal: principal.to_owned(),
        });
    }
    Ok(())
}

/// Bounded resume: the delay before attempt `attempt` (0-based).
///
/// 5, 15, 30, then capped at 60 — bounded both in interval and in total, so a client never parks
/// forever and never hammers an approval surface that a human has to look at.
pub fn resume_backoff_secs(attempt: usize) -> i64 {
    RESUME_BACKOFF_SECS
        .get(attempt)
        .copied()
        .unwrap_or(RESUME_BACKOFF_CAP_SECS)
}

/// How many bounded attempts fit inside the foreground wait, and how long they actually take.
pub fn resume_attempts_within(max_wait_secs: i64) -> (usize, i64) {
    let mut attempts = 0usize;
    let mut elapsed = 0i64;
    loop {
        let delay = resume_backoff_secs(attempts);
        if elapsed + delay > max_wait_secs {
            break;
        }
        elapsed += delay;
        attempts += 1;
    }
    (attempts, elapsed)
}

/// A parked client reports its state honestly rather than claiming a connection it does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeVerdict {
    /// Still pending; keep waiting inside the bounded window.
    Waiting {
        next_delay_secs: i64,
    },
    /// Still pending but the bounded window is spent: approval is stored, host must wake us.
    ParkedAwaitingHostActivity,
    /// Approved: continue to authenticated readback (doctor/whoami + authorised read).
    Approved {
        revision: i64,
    },
    Denied {
        reason: String,
    },
    Expired,
}

pub fn resume_verdict(request: &JoinRequest, now: i64, attempts_used: usize) -> ResumeVerdict {
    match request.state {
        JoinState::Approved => ResumeVerdict::Approved {
            revision: request.revision,
        },
        JoinState::Denied => ResumeVerdict::Denied {
            reason: request
                .decision_reason
                .clone()
                .unwrap_or_else(|| "denied".to_owned()),
        },
        JoinState::Expired => ResumeVerdict::Expired,
        JoinState::Pending => {
            if now >= request.expires_at {
                ResumeVerdict::Expired
            } else if now < request.created_at + RESUME_MAX_WAIT_SECS {
                ResumeVerdict::Waiting {
                    next_delay_secs: resume_backoff_secs(attempts_used),
                }
            } else {
                // No supported wake channel: say so plainly instead of looping or pretending.
                ResumeVerdict::ParkedAwaitingHostActivity
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(project: &str) -> Scope {
        let mut scope = Scope::new();
        scope.insert("project".to_owned(), project.to_owned());
        scope
    }

    fn grant(project: &str, can_read: bool, can_write: bool) -> ScopeGrant {
        ScopeGrant::new(scope(project), can_read, can_write).expect("valid grant")
    }

    fn recipient() -> VerifiedRecipient {
        VerifiedRecipient::new(
            "host:issuer",
            "agent:muse",
            VerifiedChannel::StewardInvitation,
        )
        .expect("verified")
    }

    fn open() -> JoinRequest {
        JoinRequest::open(
            "req-1",
            "Muse",
            &recipient(),
            vec![grant("lantern", true, true)],
            "vault:binding-1",
            1_000,
        )
        .expect("opens")
    }

    #[test]
    fn a_pending_join_grants_nothing() {
        let request = open();
        assert_eq!(request.state, JoinState::Pending);
        assert!(request.effective_grants().is_empty());
        assert!(request.principal.is_none());
        // The requested grants are still visible as a proposal, which is what the steward reads.
        assert_eq!(request.requested_grants.len(), 1);
    }

    #[test]
    fn an_unverified_recipient_cannot_be_constructed() {
        assert!(matches!(
            VerifiedRecipient::new("", "agent:muse", VerifiedChannel::OwnerConsent),
            Err(KnockknockError::IdentityUnverified { .. })
        ));
        assert!(matches!(
            VerifiedRecipient::new("host:issuer", "   ", VerifiedChannel::OwnerConsent),
            Err(KnockknockError::IdentityUnverified { .. })
        ));
    }

    #[test]
    fn a_join_without_a_prepared_binding_is_refused() {
        let result = JoinRequest::open(
            "req-2",
            "Muse",
            &recipient(),
            vec![grant("lantern", true, false)],
            "  ",
            1_000,
        );
        assert_eq!(result, Err(KnockknockError::BindingAbsent));
    }

    #[test]
    fn approval_cannot_exceed_the_steward_ceiling() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, false)];
        let result = request.decide(
            Decision::Approve { narrower: None },
            None,
            &ceiling,
            0,
            "principal:lucy",
            1_010,
        );
        assert!(matches!(
            result,
            Err(KnockknockError::OutsideStewardCeiling { .. })
        ));
        // Refused, and still pending: a ceiling rejection must not consume the request.
        assert_eq!(request.state, JoinState::Pending);
        assert_eq!(request.revision, 0);
    }

    #[test]
    fn approval_within_the_ceiling_applies_exactly_the_requested_grants() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        let outcome = request
            .decide(
                Decision::Approve { narrower: None },
                None,
                &ceiling,
                0,
                "principal:lucy",
                1_010,
            )
            .expect("approves");
        assert_eq!(
            outcome,
            JoinOutcome::Applied {
                state: JoinState::Approved,
                revision: 1
            }
        );
        assert_eq!(request.effective_grants().len(), 1);
        assert!(request.effective_grants()[0].can_write);
    }

    #[test]
    fn narrowing_is_allowed_and_widening_is_not() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        request
            .decide(
                Decision::Approve {
                    narrower: Some(vec![grant("lantern", true, false)]),
                },
                None,
                &ceiling,
                0,
                "principal:lucy",
                1_010,
            )
            .expect("narrows");
        assert_eq!(request.effective_grants().len(), 1);
        assert!(!request.effective_grants()[0].can_write);
    }

    #[test]
    fn a_stale_revision_conflicts_without_deciding() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        let outcome = request
            .decide(
                Decision::Approve { narrower: None },
                None,
                &ceiling,
                7,
                "principal:lucy",
                1_010,
            )
            .expect("returns a conflict rather than an error");
        assert_eq!(
            outcome,
            JoinOutcome::Conflict {
                expected: 7,
                actual: 0
            }
        );
        assert_eq!(request.state, JoinState::Pending);
    }

    #[test]
    fn expiry_is_rechecked_at_approval() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        let late = request.expires_at + 1;
        let result = request.decide(
            Decision::Approve { narrower: None },
            None,
            &ceiling,
            0,
            "principal:lucy",
            late,
        );
        assert_eq!(result, Err(KnockknockError::Expired));
        assert_eq!(request.state, JoinState::Expired);
    }

    #[test]
    fn a_decided_request_refuses_a_second_decision() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        request
            .decide(
                Decision::Deny {
                    reason: "not now".to_owned(),
                },
                None,
                &ceiling,
                0,
                "principal:lucy",
                1_010,
            )
            .expect("denies");
        let second = request.decide(
            Decision::Approve { narrower: None },
            None,
            &ceiling,
            1,
            "principal:lucy",
            1_020,
        );
        assert_eq!(
            second,
            Err(KnockknockError::NotPending {
                state: JoinState::Denied
            })
        );
        // A denied request still grants nothing.
        assert!(request.effective_grants().is_empty());
    }

    #[test]
    fn cancel_is_denied_with_a_reason_and_has_no_fifth_state() {
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        request
            .decide(
                Decision::cancel("requester withdrew"),
                None,
                &ceiling,
                0,
                "principal:lucy",
                1_010,
            )
            .expect("cancels");
        assert_eq!(request.state, JoinState::Denied);
        assert_eq!(
            request.decision_reason.as_deref(),
            Some("requester withdrew")
        );
    }

    #[test]
    fn resume_is_bounded_and_parked_clients_say_so() {
        assert_eq!(resume_backoff_secs(0), 5);
        assert_eq!(resume_backoff_secs(1), 15);
        assert_eq!(resume_backoff_secs(2), 30);
        for attempt in 3..10 {
            assert_eq!(resume_backoff_secs(attempt), RESUME_BACKOFF_CAP_SECS);
        }
        let (attempts, elapsed) = resume_attempts_within(RESUME_MAX_WAIT_SECS);
        assert!(attempts > 0);
        assert!(elapsed <= RESUME_MAX_WAIT_SECS);
        assert!(elapsed + RESUME_BACKOFF_CAP_SECS > RESUME_MAX_WAIT_SECS);

        let request = open();
        assert!(matches!(
            resume_verdict(&request, 1_010, 0),
            ResumeVerdict::Waiting { next_delay_secs: 5 }
        ));
        // Past the bounded foreground window: report parked, do not claim connected.
        assert_eq!(
            resume_verdict(&request, 1_000 + RESUME_MAX_WAIT_SECS + 1, 5),
            ResumeVerdict::ParkedAwaitingHostActivity
        );
        assert_eq!(
            resume_verdict(&request, request.expires_at + 1, 9),
            ResumeVerdict::Expired
        );
    }

    #[test]
    fn an_enroller_can_create_but_cannot_modify() {
        // Creation: nothing exists yet.
        assert!(enroller_may_modify(None, None).is_ok());

        assert!(matches!(
            enroller_may_modify(Some("principal:muse"), None),
            Err(KnockknockError::EnrollerCannotModifyExisting { .. })
        ));
        assert_eq!(
            enroller_may_modify(Some("principal:muse"), Some(PrincipalState::Suspended)),
            Err(KnockknockError::RoleMutationRefused)
        );
    }

    #[test]
    fn only_a_machine_enroller_self_approves() {
        assert!(VerifiedChannel::EnrollerMachine.may_self_approve());
        assert!(!VerifiedChannel::OwnerConsent.may_self_approve());
        assert!(!VerifiedChannel::StewardInvitation.may_self_approve());
    }

    #[test]
    fn identity_keys_use_the_verified_pair_not_the_label() {
        let a = VerifiedRecipient::new("host:issuer", "agent:muse", VerifiedChannel::OwnerConsent)
            .expect("verified");
        let b = VerifiedRecipient::new("host:issuer", "agent:muse", VerifiedChannel::OwnerConsent)
            .expect("verified");
        let c = VerifiedRecipient::new("host:other", "agent:muse", VerifiedChannel::OwnerConsent)
            .expect("verified");
        assert_eq!(a.identity_key(), b.identity_key());
        assert_ne!(a.identity_key(), c.identity_key());
    }

    #[test]
    fn a_ceiling_authorises_only_the_scope_the_steward_actually_holds() {
        // Ember K1: the ceiling value keeps its native case, so a differently-cased project is a
        // different scope and must not be authorised.
        let mut held = Scope::new();
        held.insert("project".to_owned(), "Lantern".to_owned());
        let ceiling = vec![ScopeGrant::new(held, true, true).expect("held")];

        let mut requested = Scope::new();
        requested.insert("project".to_owned(), "lantern".to_owned());
        let requested = ScopeGrant::new(requested, true, true).expect("requested");

        assert!(!within_ceiling(&requested, &ceiling));

        // The same case is authorised, so the refusal above is about case, not about the scope
        // being absent from the ceiling altogether.
        let mut same = Scope::new();
        same.insert("project".to_owned(), "Lantern".to_owned());
        let same = ScopeGrant::new(same, true, true).expect("same");
        assert!(within_ceiling(&same, &ceiling));
    }

    #[test]
    fn identity_keys_cannot_be_forged_by_delimiter_boundaries() {
        // Ember K2: ("a|b","c") and ("a","b|c") rendered identically before the length prefix, so
        // one verified subject could occupy another's uniqueness slot.
        let left = VerifiedRecipient::new("a|b", "c", VerifiedChannel::OwnerConsent).expect("ok");
        let right = VerifiedRecipient::new("a", "b|c", VerifiedChannel::OwnerConsent).expect("ok");
        assert_ne!(left.identity_key(), right.identity_key());
    }

    #[test]
    fn a_duplicate_scope_is_refused_at_the_door() {
        let recipient = recipient();
        let duplicate = JoinRequest::open(
            "req-dup",
            "Muse",
            &recipient,
            vec![grant("lantern", true, true), grant("lantern", true, true)],
            "vault:binding-1",
            1_000,
        );
        assert!(matches!(
            duplicate,
            Err(KnockknockError::DuplicateScopeGrant { .. })
        ));
    }

    #[test]
    fn an_approval_that_grants_nothing_is_refused_and_leaves_the_request_pending() {
        // Ember K4: zero grants consumed the pending state and the revision while giving the agent
        // no authority at all.
        let mut request = open();
        let ceiling = vec![grant("lantern", true, true)];
        let result = request.decide(
            Decision::Approve {
                narrower: Some(Vec::new()),
            },
            None,
            &ceiling,
            0,
            "principal:lucy",
            1_010,
        );
        assert_eq!(result, Err(KnockknockError::ApprovalGrantsNothing));
        assert_eq!(request.state, JoinState::Pending);
        assert_eq!(request.revision, 0);
    }
}
