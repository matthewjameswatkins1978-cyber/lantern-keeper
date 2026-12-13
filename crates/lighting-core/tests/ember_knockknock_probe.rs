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
    VerifiedRecipient::new("host:issuer", "agent:muse", VerifiedChannel::StewardInvitation)
        .expect("recipient")
}

fn open_with(grants: Vec<ScopeGrant>) -> JoinRequest {
    JoinRequest::open("req-probe", "Muse", &recipient(), grants, "vault:binding-1", 1_000)
        .expect("opens")
}

#[test]
fn k1_ceiling_case_sensitivity_matches_native_normalization() {
    let ceiling = vec![grant("Lantern", true, true)];
    let requested = grant("lantern", true, true);
    // Native ScopeGrant::new preserves project value case, so these are
    // DIFFERENT scopes to the authorizer. The ceiling check must agree.
    // K1 FINDING PIN (pre-repair at 3530d74): canonical() lowercases values
    // that native normalization preserves, so the ceiling authorises a scope
    // the steward does not hold. Invert when canonical() matches native.
    assert!(
        within_ceiling(&requested, &ceiling),
        "K1 PIN FLIPPED: ceiling now agrees with native normalization — invert this pin"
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
    // K2 FINDING PIN (pre-repair): format!("{issuer}|{subject}") collides.
    // Invert when the key becomes unambiguous (length-prefix or hash).
    assert_eq!(
        left.identity_key(),
        right.identity_key(),
        "K2 PIN FLIPPED: identity_key is now unambiguous — invert this pin"
    );
}

#[test]
fn k3_duplicate_scopes_do_not_combine() {
    let mut request = open_with(vec![
        grant("lantern", true, false),
        grant("lantern", false, true),
    ]);
    let ceiling = vec![grant("lantern", true, false)];
    let result = request.decide(
        Decision::Approve { narrower: None },
        None,
        &ceiling,
        0,
        "principal:lucy",
        1_010,
    );
    // A read-only ceiling must refuse the write half even when split across
    // two entries — and per spec §5 duplicates are rejected outright.
    assert!(
        result.is_err() || request.effective_grants().iter().all(|g| g.can_read && !g.can_write),
        "K3 FINDING: split duplicate scopes combined to read+write under a read-only ceiling: {result:?} effective={:?}",
        request.effective_grants()
    );
    assert!(matches!(result, Err(_)), "duplicates must refuse, got {result:?}");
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
    // K4 FINDING PIN (pre-repair): empty narrower approves with no grants.
    // Invert when zero-grant approval refuses and stays Pending.
    assert!(
        result.is_ok() && request.state == JoinState::Approved,
        "K4 PIN FLIPPED: zero-grant approval now refused — invert this pin (result={result:?} state={:?})",
        request.state
    );
}
