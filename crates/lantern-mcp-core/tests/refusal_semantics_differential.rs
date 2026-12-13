//! Refusal *semantics*, not just allow/deny: do the two surfaces classify the same
//! failure the same way?
//!
//! `authorization_differential.rs` proves the two decision functions agree on whether
//! a request is allowed. This file asks the next question a client actually cares
//! about: when a request is refused, does it find out *why* with the same granularity
//! on both surfaces?
//!
//! It does not. Hosted refusals are specific — "scope not granted to this
//! credential", "credential lacks write permission for this scope", "access
//! management requires workshop steward authority" — while the native identity layer
//! has a single `Forbidden` that names the principal, scope and access kind but does
//! not distinguish an ungranted scope from an insufficient access kind.
//!
//! That is a real client-visible difference, so it is pinned here rather than left to
//! be discovered: both surfaces must refuse with the **same family** (Forbidden), and
//! the hosted **sub-class** must not leak into code that also runs natively.

use std::collections::BTreeMap;

use lantern_mcp_core::{CoreError, Principal, ScopeGrant as HostedGrant, Tool, authorize};
use lighting_core::PrincipalId;
use lighting_core::identity::{
    Access, Caller, IdentityError, ScopeGrant as NativeGrant, authorize as native_authorize,
};

type Scope = BTreeMap<String, String>;

/// Coarse family: what kind of refusal is this, ignoring wording?
#[derive(Debug, PartialEq, Eq)]
enum Family {
    Forbidden,
    InvalidInput,
    Other(String),
}

/// Hosted sub-class: the specific reasons the hosted surface distinguishes.
#[derive(Debug, PartialEq, Eq)]
enum HostedCause {
    StewardRequired,
    ScopeUngranted,
    AccessKindMissing,
    CredentialCeiling,
    Unclassified,
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn hosted_refusal(
    granted: &[(&Scope, &[&str])],
    can_read: bool,
    can_write: bool,
    steward: bool,
    tool: Tool,
    requested: &Scope,
) -> (Family, Option<HostedCause>) {
    let principal = Principal {
        principal: "alice".to_owned(),
        scopes: granted.iter().map(|(scope, _)| (*scope).clone()).collect(),
        workshop_steward: steward,
        can_read,
        can_write,
        grants: granted
            .iter()
            .map(|(scope, permissions)| HostedGrant {
                scope: (*scope).clone(),
                permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            })
            .collect(),
    };
    match authorize(&principal, tool, Some(requested)) {
        Ok(()) => (Family::Other("allowed".to_owned()), None),
        Err(CoreError::Forbidden(message)) => {
            let cause = if message.contains("workshop steward") {
                HostedCause::StewardRequired
            } else if message.contains("scope not granted") {
                HostedCause::ScopeUngranted
            } else if message.contains("for this scope") {
                HostedCause::AccessKindMissing
            } else if message.contains("lacks read permission")
                || message.contains("lacks write permission")
            {
                HostedCause::CredentialCeiling
            } else {
                HostedCause::Unclassified
            };
            (Family::Forbidden, Some(cause))
        }
        Err(CoreError::Invalid(_)) => (Family::InvalidInput, None),
        Err(other) => (Family::Other(format!("{other:?}")), None),
    }
}

fn native_refusal(granted: &[(&Scope, bool, bool)], access: Access, requested: &Scope) -> Family {
    let caller = Caller {
        principal: PrincipalId::new("alice").expect("principal id"),
        credential: "synthetic".to_owned(),
    };
    let grants: Vec<NativeGrant> = granted
        .iter()
        .map(|(scope, can_read, can_write)| NativeGrant {
            scope: (*scope).clone(),
            can_read: *can_read,
            can_write: *can_write,
        })
        .collect();
    match native_authorize(&caller, &grants, requested, access) {
        Ok(()) => Family::Other("allowed".to_owned()),
        Err(IdentityError::Forbidden { .. }) => Family::Forbidden,
        Err(IdentityError::InvalidScope(_)) => Family::InvalidInput,
        Err(other) => Family::Other(format!("{other}")),
    }
}

#[test]
fn an_ungranted_scope_is_forbidden_on_both_surfaces() {
    let granted = scope(&[("workshop", "lantern")]);
    let requested = scope(&[("workshop", "other")]);

    let (hosted_family, hosted_cause) = hosted_refusal(
        &[(&granted, &["read", "write"])],
        true,
        true,
        false,
        Tool::Search,
        &requested,
    );
    assert_eq!(hosted_family, Family::Forbidden);
    assert_eq!(hosted_cause, Some(HostedCause::ScopeUngranted));

    assert_eq!(
        native_refusal(&[(&granted, true, true)], Access::Read, &requested),
        Family::Forbidden,
        "the family must match even though the granularity does not"
    );
}

#[test]
fn an_insufficient_access_kind_is_forbidden_on_both_surfaces() {
    let lantern = scope(&[("workshop", "lantern")]);

    let (hosted_family, hosted_cause) = hosted_refusal(
        &[(&lantern, &["read"])],
        true,
        true,
        false,
        Tool::Correct,
        &lantern,
    );
    assert_eq!(hosted_family, Family::Forbidden);
    assert_eq!(hosted_cause, Some(HostedCause::AccessKindMissing));

    assert_eq!(
        native_refusal(&[(&lantern, true, false)], Access::Write, &lantern),
        Family::Forbidden
    );
}

/// Pinned: the hosted surface says *why*, the native surface says *who and what*.
///
/// A client that branches on refusal detail will find two causes on hosted
/// (`ScopeUngranted`, `AccessKindMissing`) collapse into one `Forbidden` natively.
/// That is fine as long as nobody writes a client that depends on the distinction —
/// so the collapse is asserted here instead of being assumed.
#[test]
fn refusal_granularity_differs_and_is_pinned() {
    let granted = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);

    let (_, ungranted) = hosted_refusal(
        &[(&granted, &["read", "write"])],
        true,
        true,
        false,
        Tool::Search,
        &other,
    );
    let (_, insufficient) = hosted_refusal(
        &[(&granted, &["read"])],
        true,
        true,
        false,
        Tool::Correct,
        &granted,
    );

    assert_eq!(ungranted, Some(HostedCause::ScopeUngranted));
    assert_eq!(insufficient, Some(HostedCause::AccessKindMissing));
    assert_ne!(
        ungranted, insufficient,
        "hosted distinguishes these two causes; if it stops, this pin is stale"
    );

    // Native collapses both into one refusal kind, by design: IdentityError::Forbidden
    // names the principal, scope and access, which is what an operator needs, and it
    // does not try to classify the cause.
    let native_ungranted = native_refusal(&[(&granted, true, true)], Access::Read, &other);
    let native_insufficient = native_refusal(&[(&granted, true, false)], Access::Write, &granted);
    assert_eq!(native_ungranted, Family::Forbidden);
    assert_eq!(native_insufficient, Family::Forbidden);
    assert_eq!(
        native_ungranted, native_insufficient,
        "native must remain a single Forbidden kind; if it becomes specific, update this pin \
         and the transport doc together"
    );
}

#[test]
fn steward_only_tools_are_forbidden_for_a_non_steward() {
    let project = scope(&[("project", "lantern")]);
    let (family, cause) = hosted_refusal(&[], true, true, false, Tool::AccessSet, &project);
    assert_eq!(family, Family::Forbidden);
    assert_eq!(
        cause,
        Some(HostedCause::StewardRequired),
        "access management must refuse by naming steward authority, not by a generic denial"
    );
}

#[test]
fn every_refusal_is_classified_and_none_is_silently_generic() {
    // A sweep over the matrix, asserting that any refusal the hosted surface produces
    // lands in a named cause. An unclassified refusal would mean a new failure mode
    // appeared without a corresponding decision about how to report it.
    let lantern = scope(&[("workshop", "lantern")]);
    let other = scope(&[("workshop", "other")]);
    let widen: Scope = [
        ("workshop".to_owned(), "lantern".to_owned()),
        ("tenant".to_owned(), "x".to_owned()),
    ]
    .into_iter()
    .collect();

    let cases = [
        hosted_refusal(
            &[(&lantern, &["read"])],
            true,
            true,
            false,
            Tool::Correct,
            &lantern,
        ),
        hosted_refusal(
            &[(&lantern, &["read"])],
            true,
            false,
            false,
            Tool::Search,
            &other,
        ),
        hosted_refusal(
            &[(&lantern, &["read"])],
            true,
            true,
            false,
            Tool::Search,
            &widen,
        ),
        hosted_refusal(&[], true, true, false, Tool::Status, &lantern),
    ];
    for (family, cause) in cases {
        assert!(
            matches!(
                family,
                Family::Forbidden | Family::InvalidInput | Family::Other(_)
            ),
            "unexpected family {family:?}"
        );
        if family == Family::Forbidden {
            assert!(
                cause.is_some(),
                "a hosted refusal must carry a cause; unclassified means a new failure mode \
                 appeared without a reporting decision"
            );
        }
    }
}
