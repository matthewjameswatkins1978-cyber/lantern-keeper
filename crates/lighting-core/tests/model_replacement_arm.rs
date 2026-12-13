//! LK-R3-M task 2, third arm: model replacement.
//!
//! Task 2 asks what an agent keeps when it returns to work after a **model replacement**. The honest
//! instrument is not a new harness but the existing authorization predicate: what a replacement agent
//! can read is exactly what `memory_item_authorized` admits for its holder.
//!
//! This arm deliberately measures a LOSS rather than demonstrating continuity, because the doctrine
//! says holder-bound knowledge belongs to its holder. Naming that boundary is the point: a replacement
//! agent inherits the *shared* part of a memory and not the holder-bound part, and a benchmark that
//! reported "continuity preserved" by quietly widening visibility would be breaking the isolation the
//! same mission forbids weakening.
//!
//! What the numbers mean for a real handover:
//! - holder-bound lesson: NOT available to the replacement (needs explicit re-binding or re-teaching)
//! - explicitly shared lesson: available
//! - holder-less lesson: NOT available (fail-closed; no inferred holder)

use std::collections::BTreeMap;

use chrono::Utc;
use lighting_core::Scope;
use lighting_core::epistemic::{
    MemoryItem, MemoryItemKind, NewMemoryItem, ScopedMemoryAccess, memory_item_authorized,
};

const ORIGINAL: &str = "agent:muse";
const REPLACEMENT: &str = "agent:gpt";

fn scope() -> Scope {
    BTreeMap::from([
        ("project".to_owned(), "lantern".to_owned()),
        ("os".to_owned(), "windows".to_owned()),
    ])
}

fn item(content: &str, holder: Option<&str>, visible: &[&str]) -> MemoryItem {
    MemoryItem::new(NewMemoryItem {
        episode_id: None,
        source_id: None,
        kind: MemoryItemKind::Lesson,
        content: content.to_owned(),
        originator_actor_id: None,
        transmitter_actor_id: None,
        holder_actor_id: holder.map(str::to_owned),
        scope: Some(scope()),
        visible_to_holders: visible.iter().map(|holder| (*holder).to_owned()).collect(),
        salience: 0.5,
        created_at: Utc::now(),
    })
    .expect("fixture item is valid")
}

fn access_for(holder: &str) -> ScopedMemoryAccess {
    ScopedMemoryAccess::new(scope(), holder).expect("access is valid")
}

#[test]
fn a_model_replacement_inherits_shared_knowledge_but_not_holder_bound_knowledge() {
    let bound = item("holder-bound lesson", Some(ORIGINAL), &[]);
    let shared = item("explicitly shared lesson", Some(ORIGINAL), &[REPLACEMENT]);
    let unbound = item("lesson with no holder", None, &[]);
    let all = [&bound, &shared, &unbound];

    let original_access = access_for(ORIGINAL);
    let replacement_access = access_for(REPLACEMENT);

    // Control: the original holder sees its own knowledge, including the unbound item? No - an
    // unbound item is authorized only through visible_to_holders, so it is invisible to everyone.
    // Stating that as an assertion keeps the negative case honest rather than assuming symmetry.
    let original_visible: Vec<&str> = all
        .iter()
        .filter(|item| memory_item_authorized(item, &original_access))
        .map(|item| item.content.as_str())
        .collect();
    // The original holder sees its own item AND the one it shared (both are holder-attributed to it);`n    // the unbound item is still invisible, which is the fail-closed property, not symmetry.`n    assert_eq!(`n        original_visible,`n        vec!["holder-bound lesson", "explicitly shared lesson"]`n    );

    let replacement_visible: Vec<&str> = all
        .iter()
        .filter(|item| memory_item_authorized(item, &replacement_access))
        .map(|item| item.content.as_str())
        .collect();

    // The measured result: 1 of 3 survives a model replacement, and it is the shared one.
    assert_eq!(
        replacement_visible,
        vec!["explicitly shared lesson"],
        "a replacement agent inherits shared knowledge only"
    );
    assert!(
        !replacement_visible.contains(&"holder-bound lesson"),
        "holder-bound knowledge must NOT leak to a replacement agent"
    );
    assert!(
        !replacement_visible.contains(&"lesson with no holder"),
        "an unbound lesson fails closed: no holder is inferred, not even for a replacement"
    );
}

#[test]
fn scope_isolation_is_not_weakened_by_replacement() {
    // The tempting way to make replacement look seamless is to widen visibility. This asserts the
    // isolation that widening would break: same holder, different scope, still unauthorized.
    let shared = item("explicitly shared lesson", Some(ORIGINAL), &[REPLACEMENT]);
    let other_scope = BTreeMap::from([("project".to_owned(), "other-project".to_owned())]);
    let wrong_scope = ScopedMemoryAccess::new(other_scope, REPLACEMENT).expect("access");

    assert!(
        !memory_item_authorized(&shared, &wrong_scope),
        "a different scope must still be refused, even for a holder in visible_to_holders"
    );
}
