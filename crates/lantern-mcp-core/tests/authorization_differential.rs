//! Differential test: do the native and hosted surfaces make the same authorization
//! decision for the same request?
//!
//! Mission 3 exists because three surfaces drifted. The name-and-shape contract
//! (`lighting_core::mcp_contract`) stops catalogue drift; this test addresses the
//! divergence that actually changes behaviour: **scope authorization**.
//!
//! Both sides are exercised through their real decision functions — hosted
//! `lantern_mcp_core::authorize`, native `lighting_core::identity::authorize` — over
//! the same matrix of (requested scope, grant set, read vs write). The comparison is
//! on **outcome class**, not on payloads or error strings, because the two surfaces
//! legitimately word refusals differently.
//!
//! Where the models genuinely differ, the divergence is *pinned* rather than papered
//! over: hosted has a credential-level read/write ceiling in addition to per-scope
//! grants, and native has per-scope grants only. That case is asserted explicitly, so
//! neither side can change it silently.

use std::collections::BTreeMap;

use lantern_mcp_core::{
    CoreError, Principal, ScopeGrant as HostedGrant, Tool, authorize as hosted_authorize,
};
use lighting_core::PrincipalId;
use lighting_core::identity::{
    Access, Caller, IdentityError, ScopeGrant as NativeGrant, authorize as native_authorize,
};

type Scope = BTreeMap<String, String>;

#[derive(Debug, PartialEq, Eq)]
enum Class {
    Allow,
    Deny,
    Other(String),
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn hosted(
    granted: &[(&Scope, &[&str])],
    can_read: bool,
    can_write: bool,
    tool: Tool,
    requested: &Scope,
) -> Class {
    let principal = Principal {
        principal: "alice".to_owned(),
        scopes: granted.iter().map(|(scope, _)| (*scope).clone()).collect(),
        workshop_steward: false,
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
    match hosted_authorize(&principal, tool, Some(requested)) {
        Ok(()) => Class::Allow,
        Err(CoreError::Forbidden(_)) => Class::Deny,
        Err(other) => Class::Other(format!("{other:?}")),
    }
}

fn native(granted: &[(&Scope, bool, bool)], access: Access, requested: &Scope) -> Class {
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
        Ok(()) => Class::Allow,
        Err(IdentityError::Forbidden { .. }) => Class::Deny,
        Err(other) => Class::Other(format!("{other}")),
    }
}

#[test]
fn both_surfaces_allow_a_granted_scope_for_the_granted_access_kind() {
    let lantern = scope(&[("workshop", "lantern")]);

    assert_eq!(
        hosted(
            &[(&lantern, &["read", "write"])],
            true,
            true,
            Tool::Search,
            &lantern
        ),
        Class::Allow
    );
    assert_eq!(
        native(&[(&lantern, true, true)], Access::Read, &lantern),
        Class::Allow
    );

    assert_eq!(
        hosted(
            &[(&lantern, &["read", "write"])],
            true,
            true,
            Tool::Correct,
            &lantern
        ),
        Class::Allow
    );
    assert_eq!(
        native(&[(&lantern, true, true)], Access::Write, &lantern),
        Class::Allow
    );
}

#[test]
fn both_surfaces_refuse_a_scope_that_was_never_granted() {
    let granted = scope(&[("workshop", "lantern")]);
    let requested = scope(&[("workshop", "other")]);

    assert_eq!(
        hosted(
            &[(&granted, &["read", "write"])],
            true,
            true,
            Tool::Search,
            &requested
        ),
        Class::Deny
    );
    assert_eq!(
        native(&[(&granted, true, true)], Access::Read, &requested),
        Class::Deny
    );
}

#[test]
fn both_surfaces_refuse_a_write_when_only_read_was_granted() {
    let lantern = scope(&[("workshop", "lantern")]);

    assert_eq!(
        hosted(
            &[(&lantern, &["read"])],
            true,
            true,
            Tool::Correct,
            &lantern
        ),
        Class::Deny
    );
    assert_eq!(
        native(&[(&lantern, true, false)], Access::Write, &lantern),
        Class::Deny
    );
}

#[test]
fn both_surfaces_refuse_a_wider_requested_scope_than_was_granted() {
    let granted = scope(&[("workshop", "lantern")]);
    let requested = scope(&[("workshop", "lantern"), ("tenant", "x")]);

    assert_eq!(
        hosted(
            &[(&granted, &["read", "write"])],
            true,
            true,
            Tool::Search,
            &requested
        ),
        Class::Deny
    );
    assert_eq!(
        native(&[(&granted, true, true)], Access::Read, &requested),
        Class::Deny
    );
}

/// Pinned divergence, not a bug to fix here.
///
/// The two models differ in what happens when a credential has **no per-scope
/// grants**. Hosted falls back to the credential's own scope list plus its
/// read/write ceiling — so a permitted scope with no grants is allowed. Native has
/// only per-scope grants, so the same caller is refused. Both are internally
/// consistent and fail closed within their own model; making them agree is an
/// identity-model decision for Lucy, not a test tweak. The difference is asserted so
/// it cannot drift into silence.
///
/// Note the ordering this pins: when grants *are* present, hosted checks them and
/// returns without consulting the credential ceiling, which is why the divergence
/// only appears in the no-grants case.
#[test]
fn the_no_grants_fallback_divergence_is_pinned() {
    let lantern = scope(&[("workshop", "lantern")]);

    // Built explicitly: "scope on the credential, no per-scope grants, ceiling
    // permits it" is the state the shared helper cannot express, because that helper
    // derives the credential scope list from the grants it is given.
    let principal = Principal {
        principal: "alice".to_owned(),
        scopes: vec![lantern.clone()],
        workshop_steward: false,
        can_read: true,
        can_write: true,
        grants: Vec::new(),
    };
    let hosted_decision = match hosted_authorize(&principal, Tool::Correct, Some(&lantern)) {
        Ok(()) => Class::Allow,
        Err(CoreError::Forbidden(_)) => Class::Deny,
        Err(other) => Class::Other(format!("{other:?}")),
    };
    let native_decision = native(&[], Access::Write, &lantern);

    assert_eq!(
        hosted_decision,
        Class::Allow,
        "hosted falls back to the credential scope list and ceiling when no grants exist"
    );
    assert_eq!(
        native_decision,
        Class::Deny,
        "native has only per-scope grants, so no grant is a refusal"
    );
    assert_ne!(
        hosted_decision, native_decision,
        "if these ever agree, the identity models converged and this pin should be removed \
         deliberately rather than left stale"
    );
}

/// The hosted steward rule has no native counterpart at all.
///
/// Access management requires the workshop-steward flag on the principal itself,
/// never implied by scopes or grants. The native surface has no control-plane routes
/// yet, so there is nothing to compare — recorded so the asymmetry is deliberate.
#[test]
fn hosted_steward_requirement_has_no_native_counterpart() {
    let principal = Principal {
        principal: "alice".to_owned(),
        scopes: vec![scope(&[("project", "lantern")])],
        workshop_steward: false,
        can_read: true,
        can_write: true,
        grants: Vec::new(),
    };
    let decision = match hosted_authorize(
        &principal,
        Tool::AccessSet,
        Some(&scope(&[("project", "lantern")])),
    ) {
        Ok(()) => Class::Allow,
        Err(CoreError::Forbidden(_)) => Class::Deny,
        Err(other) => Class::Other(format!("{other:?}")),
    };
    assert_eq!(
        decision,
        Class::Deny,
        "access management must fail closed for a non-steward"
    );
}
