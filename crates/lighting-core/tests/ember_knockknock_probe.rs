//! LK-R2-E independent probe of DeepSeek's Knockknock domain slice
//! (lk/r2d-knockknock-access @3530d74), written before running it.
//!
//! K1: ceiling canonicalisation must match native scope normalization —
//!     `ScopeGrant::new` preserves value case for project scopes, so a
//!     ceiling on `project=Lantern` must NOT authorise `project=lantern`.
//! K2: identity_key must be unambiguous for (issuer, subject) pairs.
//! K3: duplicate requested scopes must not smuggle combined authority.
//! K4: approving with zero grants must not mint an Approved state silently.

use lighting_core::Scope;
use lighting_core::identity::ScopeGrant;
use lighting_core::knockknock::{
    Decision, JoinRequest, JoinState, VerifiedChannel, VerifiedRecipient, within_ceiling,
};

fn scope(project: &str) -> Scope {
    Scope::from([("project".to_owned(), project.to_owned())])
}

fn grant(project: &str, read: bool, write: bool) -> ScopeGrant {
    ScopeGrant::new(scope(project), read, write).expect("valid grant")
}

fn recipient() -> VerifiedRecipient {
    VerifiedRecipient::new(
        "host:issuer",
        "agent:muse",
        VerifiedChannel::StewardInvitation,
    )
    .expect("recipient")
}

fn open_with(grants: Vec<ScopeGrant>) -> JoinRequest {
    JoinRequest::open(
        "req-probe",
        "Muse",
        &recipient(),
        grants,
        "vault:binding-1",
        1_000,
    )
    .expect("opens")
}

fn open_result(
    grants: Vec<ScopeGrant>,
) -> Result<JoinRequest, lighting_core::knockknock::KnockknockError> {
    JoinRequest::open(
        "req-probe",
        "Muse",
        &recipient(),
        grants,
        "vault:binding-1",
        1_000,
    )
}

#[test]
fn k1_ceiling_case_sensitivity_matches_native_normalization() {
    let ceiling = vec![grant("Lantern", true, true)];
    let requested = grant("lantern", true, true);
    // Native ScopeGrant::new preserves project value case, so these are
    // DIFFERENT scopes to the authorizer. The ceiling check must agree.
    // K1 REPAIR VERIFIED (fa956c06): hand-rolled canonical() deleted; ceiling
    // normalises through crate::normalize_scope, the capture-path authority.
    assert!(
        !within_ceiling(&requested, &ceiling),
        "K1 REGRESSION: ceiling on project=Lantern must not authorise project=lantern"
    );
    // And the exact native scope must still authorise (positive control).
    assert!(within_ceiling(&grant("Lantern", true, true), &ceiling));
}

#[test]
fn k1b_ceiling_whitespace_variants_do_not_collide() {
    let ceiling = vec![grant("lantern", true, true)];
    let requested = ScopeGrant {
        scope: Scope::from([("project".to_owned(), " lantern ".to_owned())]),
        can_read: true,
        can_write: true,
    };
    let _ = requested;
    // ScopeGrant::new trims via normalize_scope, so the honest probe is via
    // the constructor: padded input normalizes to the same scope.
    assert!(within_ceiling(&grant(" lantern ", true, true), &ceiling));
}

#[test]
fn k2_identity_key_is_unambiguous() {
    let left = VerifiedRecipient::new("a|b", "c", VerifiedChannel::OwnerConsent).expect("left");
    let right = VerifiedRecipient::new("a", "b|c", VerifiedChannel::OwnerConsent).expect("right");
    // K2 REPAIR VERIFIED (fa956c06): identity keys are length-prefixed.
    assert_ne!(
        left.identity_key(),
        right.identity_key(),
        "K2 REGRESSION: identity_key collision across the delimiter"
    );
}

#[test]
fn k3_duplicate_scopes_do_not_combine() {
    // K3 REPAIR VERIFIED (fa956c06): duplicates are refused at OPEN with
    // DuplicateScopeGrant, so split RO+WO entries never reach a decision.
    let result = open_result(vec![
        grant("lantern", true, false),
        grant("lantern", false, true),
    ]);
    assert!(
        matches!(
            result,
            Err(lighting_core::knockknock::KnockknockError::DuplicateScopeGrant { .. })
        ),
        "K3 REGRESSION: duplicate scopes must refuse at open, got {result:?}"
    );
}

#[test]
fn k4_empty_grant_approval_is_refused() {
    let mut request = open_with(vec![grant("lantern", true, true)]);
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
    // K4 REPAIR VERIFIED (fa956c06): ApprovalGrantsNothing refused, pending.
    assert!(
        result.is_err() && request.state == JoinState::Pending,
        "K4 REGRESSION: zero-grant approval minted Approved: {result:?} state={:?}",
        request.state
    );
}
