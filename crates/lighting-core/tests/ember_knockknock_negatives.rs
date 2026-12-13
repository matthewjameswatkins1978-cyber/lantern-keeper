//! LK-R2-E Knockknock negative probes, part 2 — atomicity, replay, interrupted
//! binding and recovery edges of DeepSeek's domain slice @3530d74, per
//! draft.2 §§4-7. Characterisation pins: each asserts OBSERVED behaviour so a
//! facade/durable-layer repair flips the pin deliberately.

use lighting_core::Scope;
use lighting_core::identity::{PrincipalState, ScopeGrant};
use lighting_core::knockknock::{
    Decision, JoinRequest, JoinState, VerifiedChannel, VerifiedRecipient, enroller_may_modify,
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

fn open() -> JoinRequest {
    JoinRequest::open(
        "req-neg",
        "Muse",
        &recipient(),
        vec![grant("lantern", true, true)],
        "vault:binding-1",
        1_000,
    )
    .expect("opens")
}

fn ceiling() -> Vec<ScopeGrant> {
    vec![grant("lantern", true, true)]
}

/// Atomic approval: a refused decision must leave NO partial mutation behind.
/// The ceiling-refusal path already behaves (DeepSeek's own pin); the expiry
/// path is the asymmetric one — decide() returns Err(Expired) yet HAS mutated
/// state and revision. A facade persisting only on Ok() would then disagree
/// with the in-memory object it holds.
#[test]
fn n1_expired_decide_mutates_before_erroring() {
    let mut request = open();
    let late = request.expires_at + 1;
    let result = request.decide(
        Decision::Approve { narrower: None },
        None,
        &ceiling(),
        0,
        "principal:lucy",
        late,
    );
    // PIN (observed): Err(Expired) AND state/revision moved.
    assert!(matches!(
        result,
        Err(lighting_core::knockknock::KnockknockError::Expired)
    ));
    assert_eq!(
        request.state,
        JoinState::Expired,
        "N1 PIN: expiry-on-error mutates state"
    );
    assert_eq!(
        request.revision, 1,
        "N1 PIN: expiry-on-error bumps revision"
    );
}

/// Replay: re-deciding an approved request with the ORIGINAL expected revision
/// returns Conflict (an Ok outcome), not the original Applied receipt. The
/// durable facade must translate this — a retrying client cannot distinguish
/// "already approved by me" from "someone else approved first" at this layer.
#[test]
fn n2_replay_after_approval_conflicts_instead_of_replaying() {
    let mut request = open();
    let first = request
        .decide(
            Decision::Approve { narrower: None },
            None,
            &ceiling(),
            0,
            "principal:lucy",
            1_010,
        )
        .expect("approves");
    let replay = request.decide(
        Decision::Approve { narrower: None },
        None,
        &ceiling(),
        0,
        "principal:lucy",
        1_020,
    );
    // PIN (observed): Ok(Conflict), revision untouched.
    assert_eq!(
        replay.expect("conflict is an outcome, not an error"),
        lighting_core::knockknock::JoinOutcome::Conflict {
            expected: 0,
            actual: 1
        }
    );
    assert_eq!(request.revision, 1);
    let _ = first;
}

/// Interrupted binding: approval is recorded against a binding_ref string the
/// domain never validates beyond non-blank at open. Nothing in the domain
/// models "binding preparation failed after approval" — effective_grants stays
/// populated. PIN: the domain cannot express this interruption; the facade
/// MUST (doctor must report binding_status separately, per spec §5 receipt).
#[test]
fn n3_binding_state_is_invisible_to_the_domain() {
    let mut request = open();
    request
        .decide(
            Decision::Approve { narrower: None },
            None,
            &ceiling(),
            0,
            "principal:lucy",
            1_010,
        )
        .expect("approves");
    // There is deliberately no API to mark the binding failed/revoked here.
    assert_eq!(request.effective_grants().len(), 1);
    assert_eq!(request.binding_ref, "vault:binding-1");
    // PIN: whatever the vault does next, the domain still claims full grants.
}

/// Owner recovery / enroller limits: enroller_may_modify refuses state changes
/// only for EXISTING principals. A brand-new principal requested WITH a state
/// (e.g. Revoked) passes the domain check — the facade must not let an
/// enroller mint pre-revoked or pre-elevated rows by smuggling state.
#[test]
fn n4_enroller_state_smuggling_on_create_passes_the_domain() {
    // PIN (observed): no existing principal + a state change requested -> Ok.
    assert!(
        enroller_may_modify(None, Some(PrincipalState::Retired)).is_ok(),
        "N4 PIN: enroller create-with-state passes enroller_may_modify"
    );
    assert!(enroller_may_modify(None, Some(PrincipalState::Active)).is_ok());
    // The existing-principal half refuses (DeepSeek's ordering pin stands).
    assert!(enroller_may_modify(Some("principal:x"), Some(PrincipalState::Active)).is_err());
    assert!(enroller_may_modify(Some("principal:x"), None).is_err());
    assert!(enroller_may_modify(None, None).is_ok());
}

/// Denial has no ceiling and no actor verification at this layer: any string
/// may deny any pending join. PIN: decided_by is caller-asserted here; the
/// facade derives actor from authenticated transport (spec §3), and a denial
/// by a non-steward must be impossible THERE, not here.
#[test]
fn n5_any_caller_string_can_deny() {
    let mut request = open();
    let outcome = request
        .decide(
            Decision::Deny {
                reason: "drive-by".to_owned(),
            },
            None,
            &[], // empty ceiling: deny does not consult it
            0,
            "totally-unverified",
            1_010,
        )
        .expect("denies");
    assert!(matches!(
        outcome,
        lighting_core::knockknock::JoinOutcome::Applied {
            state: JoinState::Denied,
            ..
        }
    ));
    assert_eq!(request.decided_by.as_deref(), Some("totally-unverified"));
}
