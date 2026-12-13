//! Pins for the migrated-lineage policy recommendation (LK-R2-M).
//!
//! The fixture `crates/lighting-migrate/tests/fixtures/d1-export-synthetic.sql`
//! proves the hosted `memory_item` table has NO holder column and its
//! payloads carry only content/kind/scope — a migrated item's holder is
//! structurally absent in D1, not lost by conversion. These tests pin the
//! native authority's answer to that shape (`memory_item_authorized`):
//!
//! - a holder-less, scope-bound item authorizes for NO caller — nobody
//!   infers a holder, not even the workshop owner;
//! - the ONLY thing that changes that is a recorded holder, so any future
//!   "helpful" default (holder = caller, holder = scope owner) fails here;
//! - an unbound scope never authorizes, holder or not;
//! - an explicit `visible_to_holders` grant is the one legitimate path
//!   that does not require `holder_actor_id`.

use chrono::Utc;
use lighting_core::{
    MemoryItem, MemoryItemKind, NewMemoryItem, Scope, ScopedMemoryAccess, memory_item_authorized,
};

fn scope() -> Scope {
    Scope::from([("workshop".to_owned(), "lantern".to_owned())])
}

/// The migrated shape: scope bound (post F-A3), holder structurally
/// absent (the D1 table has no such column), no explicit visible holders.
fn migrated_item(holder: Option<&str>, visible: Vec<String>, scope: Option<Scope>) -> MemoryItem {
    MemoryItem::new(NewMemoryItem {
        episode_id: None,
        source_id: None,
        kind: MemoryItemKind::Lesson,
        content: "Lesson: verify restore, not backup".to_owned(),
        originator_actor_id: None,
        transmitter_actor_id: None,
        holder_actor_id: holder.map(str::to_owned),
        scope,
        visible_to_holders: visible,
        salience: 0.7,
        created_at: Utc::now(),
    })
    .expect("fixture memory item is valid")
}

fn access(holder: &str) -> ScopedMemoryAccess {
    ScopedMemoryAccess::new(scope(), holder).expect("fixture access is valid")
}

#[test]
fn holderless_migrated_item_authorizes_for_no_caller() {
    // The policy recommendation's core claim: exclusion is structural,
    // not a bug to patch with an inferred holder.
    let item = migrated_item(None, Vec::new(), Some(scope()));

    assert!(
        !memory_item_authorized(&item, &access("matthew")),
        "even the workshop owner must not receive a holder-less item \
         through a scoped read — holder is never inferred"
    );
    assert!(
        !memory_item_authorized(&item, &access("agent:other")),
        "an arbitrary caller receives nothing either"
    );
}

#[test]
fn a_recorded_holder_is_the_only_difference() {
    // Contrast pair: identical item, one recorded holder. This is the
    // exact change any owner-stamp policy would make — and nothing else
    // about visibility may move.
    let item = migrated_item(Some("matthew"), Vec::new(), Some(scope()));

    assert!(memory_item_authorized(&item, &access("matthew")));
    assert!(!memory_item_authorized(&item, &access("agent:other")));
}

#[test]
fn unbound_scope_never_authorizes_regardless_of_holder() {
    // Native rule 1: a record predating scope binding stays out of scoped
    // reads even when a holder is recorded — fail closed first.
    let item = migrated_item(Some("matthew"), Vec::new(), None);

    assert!(!memory_item_authorized(&item, &access("matthew")));
}

#[test]
fn explicit_visible_holder_is_the_holderless_path_that_works() {
    // Native rule 3, second arm: an explicit grant in visible_to_holders
    // is recorded authority — the legitimate way a holder-less item can
    // reach a named reader without inventing an owner.
    let item = migrated_item(None, vec!["agent:reviewer".to_owned()], Some(scope()));

    assert!(memory_item_authorized(&item, &access("agent:reviewer")));
    assert!(!memory_item_authorized(&item, &access("matthew")));
}
