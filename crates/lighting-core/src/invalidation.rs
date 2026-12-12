//! Query-specific invalidation: when may a compiled answer be reused?
//!
//! LK-MIMO Phase M5 — an **experimental shadow** of Astra checkpoint 7's
//! before-and-after semantic-key mechanism, in Rust, compared in tests
//! against a strong full-recomputation oracle. Nothing here caches or
//! invalidates a production query yet.
//!
//! The contract:
//!
//! - Reuse is bound to an exact [`QueryStamp`]: snapshot, scope, holder,
//!   permission revision and rule revision. A batch produced under any
//!   other stamp is refused, not reconciled.
//! - A batch must be `complete` and start at the stamped snapshot. Lost or
//!   unknown change history refuses reuse ([`ChangeBatch::complete`] is a
//!   claim about an authoritative stream, never a model assertion — a
//!   falsely complete stream is indistinguishable from a complete one, and
//!   that boundary is documented, not detected).
//! - Only `Active` and `Superseded` rows may appear in edits; anything else
//!   refuses the whole batch.
//! - Dirty keys are exactly the semantic keys touched by any before/after
//!   pair — insertions, deletions, value changes, state flips and moves all
//!   touch their keys, so a moved record dirties both its old and new key.
//!   A group that is not touched cannot change (the invariant Astra
//!   measured: no element may enter or leave an untouched group).
//! - Every touched key is re-materialized from the after-state; untouched
//!   keys keep their cached [`GroupAnswer`] verbatim.
//!
//! Deliberately NOT implemented: ranking caches. Astra's top-k experiment
//! shows winners-alone watching misses changes and corpus-dependent
//! tie-breaks invalidate thresholds — the packet says not to build
//! elaborate ranking caches until a measured workload justifies one.
//!
//! Integration point: DeepSeek's D5 `ChangeSet` (added/removed/changed ids
//! between two fenced exports) is exactly the batch producer this shadow
//! expects; a `truncated` report must arrive here as `complete: false`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::epistemic::{BeliefState, Scope};
use crate::evidence_compatibility::SemanticKey;

/// The exact authority a reuse decision is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryStamp {
    /// The snapshot the cached answers were computed from.
    pub snapshot: String,
    pub scope: Scope,
    pub holder: String,
    /// Opaque permission revision (grant state as of the cache).
    pub permissions: String,
    /// Rule revision the query semantics were compiled under.
    pub rule_revision: String,
}

/// One record inside a change batch. Input is assumed pre-scoped by the
/// caller's access (Astra's fixture model); the stamp binds the scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub record_id: String,
    pub key: SemanticKey,
    pub value: String,
    pub state: BeliefState,
}

/// A before/after pair. `before: None` is an insertion; `after: None` is a
/// deletion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub before: Option<Row>,
    pub after: Option<Row>,
}

/// An ordered, atomic delta over one starting snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeBatch {
    /// The stamp this batch was produced under; must equal the requester's.
    pub contract: QueryStamp,
    /// The snapshot the batch starts from; must equal `contract.snapshot`.
    pub from: String,
    /// `false` means the stream is known-incomplete: reuse is refused.
    pub complete: bool,
    pub edits: Vec<Edit>,
}

/// The single-valued answer for one semantic key plus its exact supporting
/// references: `value` is `None` when active rows disagree — a conflict is
/// an answer, not an absence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAnswer {
    pub value: Option<String>,
    pub refs: Vec<String>,
}

/// Materialize one key's group: active rows only, unanimous value or
/// conflict-`None`, sorted refs. Identical semantics for the oracle and the
/// shadow, so comparisons test invalidation, not reader drift.
pub fn materialize(rows: &[Row], key: &SemanticKey) -> GroupAnswer {
    let mut refs: Vec<&Row> = rows
        .iter()
        .filter(|row| row.key == *key && row.state == BeliefState::Active)
        .collect();
    refs.sort_by(|left, right| left.record_id.cmp(&right.record_id));
    let unanimous = refs
        .first()
        .map(|first| refs.iter().all(|row| row.value == first.value))
        .unwrap_or(false);
    GroupAnswer {
        value: if unanimous {
            refs.first().map(|row| row.value.clone())
        } else {
            None
        },
        refs: refs.iter().map(|row| row.record_id.clone()).collect(),
    }
}

/// Full recomputation over the after-state: the strong oracle the shadow is
/// measured against.
pub fn full_recompute(
    base: &[Row],
    batch: &ChangeBatch,
    query: &[SemanticKey],
) -> Option<BTreeMap<SemanticKey, GroupAnswer>> {
    let rows = apply_edits(base, batch)?;
    Some(
        query
            .iter()
            .map(|key| (key.clone(), materialize(&rows, key)))
            .collect(),
    )
}

fn admissible(stamp: &QueryStamp, batch: &ChangeBatch, base_snapshot: &str) -> bool {
    if batch.contract != *stamp {
        return false;
    }
    if !batch.complete || batch.from != stamp.snapshot {
        return false;
    }
    if base_snapshot != stamp.snapshot {
        return false;
    }
    batch.edits.iter().all(|edit| {
        [&edit.before, &edit.after]
            .into_iter()
            .flatten()
            .all(|row| matches!(row.state, BeliefState::Active | BeliefState::Superseded))
    })
}

/// Apply the batch to the base rows, or `None` when the batch is refused
/// (contract mismatch, lost history, wrong snapshot, unexpected state, or
/// duplicate record ids in the result).
pub fn apply_edits(base: &[Row], batch: &ChangeBatch) -> Option<Vec<Row>> {
    // The snapshot binding needs the caller's stamp; overloads of trust are
    // resolved by requiring the batch's own contract to be self-consistent
    // here and by `refresh` checking the external stamp.
    if !batch.complete || batch.from != batch.contract.snapshot {
        return None;
    }
    if !batch.edits.iter().all(|edit| {
        [&edit.before, &edit.after]
            .into_iter()
            .flatten()
            .all(|row| matches!(row.state, BeliefState::Active | BeliefState::Superseded))
    }) {
        return None;
    }
    let removed: BTreeSet<&String> = batch
        .edits
        .iter()
        .filter_map(|edit| edit.before.as_ref())
        .map(|row| &row.record_id)
        .collect();
    let mut rows: Vec<Row> = base
        .iter()
        .filter(|row| !removed.contains(&row.record_id))
        .cloned()
        .collect();
    for after in batch.edits.iter().filter_map(|edit| edit.after.as_ref()) {
        rows.push(after.clone());
    }
    let mut seen: BTreeSet<&String> = BTreeSet::new();
    for row in &rows {
        if !seen.insert(&row.record_id) {
            return None;
        }
    }
    Some(rows)
}

/// The shadow: which of the queried keys must be re-materialized?
///
/// `None` means reuse is refused outright (caller must full-recompute or
/// fail closed). `Some(dirty)` lists, in query order, the keys whose cached
/// [`GroupAnswer`] is no longer trustworthy; every other queried key may be
/// reused verbatim.
///
/// Well-formedness of the after-state (for example duplicate record ids)
/// is enforced by [`apply_edits`] and [`reuse`]; this function answers only
/// which keys are touched.
pub fn refresh(
    stamp: &QueryStamp,
    batch: &ChangeBatch,
    base_snapshot: &str,
    query: &[SemanticKey],
) -> Option<Vec<SemanticKey>> {
    if !admissible(stamp, batch, base_snapshot) {
        return None;
    }
    let touched: BTreeSet<&SemanticKey> = batch
        .edits
        .iter()
        .flat_map(|edit| [&edit.before, &edit.after])
        .flatten()
        .map(|row| &row.key)
        .collect();
    Some(
        query
            .iter()
            .filter(|key| touched.contains(key))
            .cloned()
            .collect(),
    )
}

/// Reuse an answer cache under a refresh decision: dirty keys are
/// re-materialized from the after-state, untouched keys pass through
/// unchanged. `None` mirrors [`refresh`]'s refusal.
pub fn reuse(
    stamp: &QueryStamp,
    batch: &ChangeBatch,
    base: &[Row],
    cached: &BTreeMap<SemanticKey, GroupAnswer>,
    query: &[SemanticKey],
) -> Option<BTreeMap<SemanticKey, GroupAnswer>> {
    let dirty = refresh(stamp, batch, &stamp.snapshot, query)?;
    let rows = apply_edits(base, batch)?;
    let mut result = cached.clone();
    for key in dirty {
        result.insert(key.clone(), materialize(&rows, &key));
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(subject: &str, predicate: &str) -> SemanticKey {
        SemanticKey::new(subject, predicate).expect("key")
    }

    fn row(id: &str, key: SemanticKey, value: &str, state: BeliefState) -> Row {
        Row {
            record_id: id.to_owned(),
            key,
            value: value.to_owned(),
            state,
        }
    }

    fn stamp() -> QueryStamp {
        QueryStamp {
            snapshot: "s9".to_owned(),
            scope: BTreeMap::from([("project".to_owned(), "ew6-fixture".to_owned())]),
            holder: "reader".to_owned(),
            permissions: "rights-3".to_owned(),
            rule_revision: "rule-1".to_owned(),
        }
    }

    fn batch(edits: Vec<Edit>) -> ChangeBatch {
        ChangeBatch {
            contract: stamp(),
            from: "s9".to_owned(),
            complete: true,
            edits,
        }
    }

    /// Two keys: `goal` single-valued, `gate` single-valued. Base rows are
    /// all Active.
    fn base_rows() -> Vec<Row> {
        vec![
            row("g1", key("p", "goal"), "ship it", BeliefState::Active),
            row(
                "t1",
                key("p", "gate"),
                "green at 5c65dd7",
                BeliefState::Active,
            ),
        ]
    }

    fn query() -> Vec<SemanticKey> {
        vec![key("p", "goal"), key("p", "gate")]
    }

    fn cached(base: &[Row]) -> BTreeMap<SemanticKey, GroupAnswer> {
        query()
            .iter()
            .map(|key| (key.clone(), materialize(base, key)))
            .collect()
    }

    /// The core property: shadow reuse equals full recomputation, or the
    /// batch is refused outright.
    fn assert_reuse_matches_oracle(base: &[Row], batch: &ChangeBatch) {
        let stamp = stamp();
        let query = query();
        let cached = cached(base);
        match reuse(&stamp, batch, base, &cached, &query) {
            None => {
                // Refused: the oracle is allowed to compute, but the shadow
                // promised nothing.
                assert!(full_recompute(base, batch, &query).is_some() || !batch.complete);
            }
            Some(shadow) => {
                let oracle = full_recompute(base, batch, &query).expect("oracle computes");
                assert_eq!(shadow, oracle, "shadow reuse must equal full recomputation");
            }
        }
    }

    #[test]
    fn inserted_conflicting_evidence_changes_the_answer() {
        let base = base_rows();
        let conflicting = row("g2", key("p", "goal"), "ship nothing", BeliefState::Active);
        let batch = batch(vec![Edit {
            before: None,
            after: Some(conflicting),
        }]);
        assert_reuse_matches_oracle(&base, &batch);

        let stamp = stamp();
        let dirty = refresh(&stamp, &batch, "s9", &query()).expect("admissible");
        assert_eq!(dirty, vec![key("p", "goal")]);
        let shadow = reuse(&stamp, &batch, &base, &cached(&base), &query()).expect("admissible");
        // The conflict is an answer: value collapses to None, refs grow.
        assert_eq!(shadow[&key("p", "goal")].value, None);
        assert_eq!(shadow[&key("p", "goal")].refs, vec!["g1", "g2"]);
        // The untouched group is reused verbatim.
        assert_eq!(shadow[&key("p", "gate")], cached(&base)[&key("p", "gate")]);
    }

    #[test]
    fn corroborating_evidence_refreshes_refs_even_when_the_value_holds() {
        let base = base_rows();
        let corroborating = row("g3", key("p", "goal"), "ship it", BeliefState::Active);
        let batch = batch(vec![Edit {
            before: None,
            after: Some(corroborating),
        }]);
        assert_reuse_matches_oracle(&base, &batch);

        let shadow = reuse(&stamp(), &batch, &base, &cached(&base), &query()).expect("admissible");
        assert_eq!(shadow[&key("p", "goal")].value, Some("ship it".to_owned()));
        assert_eq!(shadow[&key("p", "goal")].refs, vec!["g1", "g3"]);
    }

    #[test]
    fn moved_record_dirties_both_keys() {
        let base = base_rows();
        // g1 moves from goal to a different predicate.
        let moved = row("g1", key("p", "next"), "ship it", BeliefState::Active);
        let batch = batch(vec![Edit {
            before: Some(row("g1", key("p", "goal"), "ship it", BeliefState::Active)),
            after: Some(moved),
        }]);
        assert_reuse_matches_oracle(&base, &batch);

        let dirty = refresh(&stamp(), &batch, "s9", &query()).expect("admissible");
        // The old key is in the query and touched; the new key is outside
        // this query and correctly not requested.
        assert_eq!(dirty, vec![key("p", "goal")]);
        let shadow = reuse(&stamp(), &batch, &base, &cached(&base), &query()).expect("admissible");
        assert_eq!(shadow[&key("p", "goal")].value, None);
        assert_eq!(shadow[&key("p", "goal")].refs, Vec::<String>::new());
    }

    #[test]
    fn deletion_and_reactivation_round_trip() {
        let base = base_rows();
        let deleted = batch(vec![Edit {
            before: Some(row(
                "t1",
                key("p", "gate"),
                "green at 5c65dd7",
                BeliefState::Active,
            )),
            after: None,
        }]);
        assert_reuse_matches_oracle(&base, &deleted);
        let shadow =
            reuse(&stamp(), &deleted, &base, &cached(&base), &query()).expect("admissible");
        assert_eq!(shadow[&key("p", "gate")].value, None);
        assert_eq!(shadow[&key("p", "gate")].refs, Vec::<String>::new());

        // Reactivation: a Superseded row returns to Active.
        let mut base = base_rows();
        base[1].state = BeliefState::Superseded;
        let reactivated = batch(vec![Edit {
            before: Some(row(
                "t1",
                key("p", "gate"),
                "green at 5c65dd7",
                BeliefState::Superseded,
            )),
            after: Some(row(
                "t1",
                key("p", "gate"),
                "green at 5c65dd7",
                BeliefState::Active,
            )),
        }]);
        assert_reuse_matches_oracle(&base, &reactivated);
        let cached_superseded = cached(&base);
        assert_eq!(cached_superseded[&key("p", "gate")].value, None);
        let shadow =
            reuse(&stamp(), &reactivated, &base, &cached_superseded, &query()).expect("admissible");
        assert_eq!(
            shadow[&key("p", "gate")].value,
            Some("green at 5c65dd7".to_owned())
        );
    }

    #[test]
    fn newly_available_prerequisite_enters_the_answer() {
        let base = base_rows();
        // A key with no prior rows gains its first active record.
        let fresh = row(
            "n1",
            key("p", "prerequisite"),
            "cargo fmt",
            BeliefState::Active,
        );
        let mut query = query();
        query.push(key("p", "prerequisite"));
        let batch = batch(vec![Edit {
            before: None,
            after: Some(fresh),
        }]);
        let stamp = stamp();
        let dirty = refresh(&stamp, &batch, "s9", &query).expect("admissible");
        assert_eq!(dirty, vec![key("p", "prerequisite")]);
        let cached = cached(&base_rows_with_gap());
        let shadow = reuse(&stamp, &batch, &base, &cached, &query).expect("admissible");
        let oracle = full_recompute(&base, &batch, &query).expect("oracle");
        assert_eq!(shadow, oracle);
        assert_eq!(
            shadow[&key("p", "prerequisite")].value,
            Some("cargo fmt".to_owned())
        );
    }

    fn base_rows_with_gap() -> Vec<Row> {
        let mut rows = base_rows();
        // The cache was computed before the prerequisite row existed.
        rows.retain(|row| row.record_id != "n1");
        rows
    }

    #[test]
    fn authorization_and_snapshot_mismatches_refuse_reuse() {
        let base = base_rows();
        let empty = batch(Vec::new());

        let mut wrong_scope = stamp();
        wrong_scope.scope = BTreeMap::from([("project".to_owned(), "other".to_owned())]);
        assert!(refresh(&wrong_scope, &empty, "s9", &query()).is_none());

        let mut wrong_permissions = stamp();
        wrong_permissions.permissions = "rights-4".to_owned();
        assert!(refresh(&wrong_permissions, &empty, "s9", &query()).is_none());

        let mut wrong_holder = stamp();
        wrong_holder.holder = "intruder".to_owned();
        assert!(refresh(&wrong_holder, &empty, "s9", &query()).is_none());

        let mut wrong_rule = stamp();
        wrong_rule.rule_revision = "rule-2".to_owned();
        assert!(refresh(&wrong_rule, &empty, "s9", &query()).is_none());

        let mut wrong_snapshot = stamp();
        wrong_snapshot.snapshot = "s8".to_owned();
        assert!(refresh(&wrong_snapshot, &empty, "s9", &query()).is_none());

        // The cached answers' snapshot must be the stamped one.
        assert!(refresh(&stamp(), &empty, "s8", &query()).is_none());

        // A batch from another snapshot never mixes in.
        let mut other_from = batch(Vec::new());
        other_from.from = "s8".to_owned();
        assert!(refresh(&stamp(), &other_from, "s9", &query()).is_none());
        let _ = base;
    }

    #[test]
    fn lost_change_history_refuses_reuse() {
        let base = base_rows();
        let mut incomplete = batch(vec![Edit {
            before: None,
            after: Some(row("g2", key("p", "goal"), "other", BeliefState::Active)),
        }]);
        incomplete.complete = false;
        assert!(refresh(&stamp(), &incomplete, "s9", &query()).is_none());
        assert!(reuse(&stamp(), &incomplete, &base, &cached(&base), &query()).is_none());

        // The boundary, stated honestly: completeness is a claim about the
        // authoritative stream. A batch that LIES about completeness is
        // indistinguishable from an honest one — reuse is only as honest as
        // the stream it binds to.
        let lying = batch(Vec::new());
        assert!(lying.complete);
        assert!(refresh(&stamp(), &lying, "s9", &query()).is_some());
    }

    #[test]
    fn unexpected_states_refuse_the_whole_batch() {
        let base = base_rows();
        let mut disputed = batch(vec![Edit {
            before: None,
            after: Some(row("g2", key("p", "goal"), "v", BeliefState::Disputed)),
        }]);
        assert!(refresh(&stamp(), &disputed, "s9", &query()).is_none());
        disputed = batch(vec![Edit {
            before: Some(row("g1", key("p", "goal"), "v", BeliefState::Archived)),
            after: None,
        }]);
        assert!(refresh(&stamp(), &disputed, "s9", &query()).is_none());
        let _ = base;
    }

    #[test]
    fn sparse_edits_reread_less_than_full_recomputation() {
        // 40 groups, one edit: the shadow re-reads one group; the oracle
        // re-materializes every queried key.
        let mut base = Vec::new();
        for index in 0..40 {
            base.push(row(
                &format!("r{index}"),
                key("p", &format!("k{index}")),
                "v",
                BeliefState::Active,
            ));
        }
        let query: Vec<SemanticKey> = (0..40)
            .map(|index| key("p", &format!("k{index}")))
            .collect();
        let cached: BTreeMap<SemanticKey, GroupAnswer> = query
            .iter()
            .map(|key| (key.clone(), materialize(&base, key)))
            .collect();
        let batch = batch(vec![Edit {
            before: None,
            after: Some(row("r41", key("p", "k7"), "w", BeliefState::Active)),
        }]);
        let dirty = refresh(&stamp(), &batch, "s9", &query).expect("admissible");
        assert_eq!(dirty.len(), 1);
        let reread: usize = dirty
            .iter()
            .map(|key| materialize(&base, key).refs.len() + 1)
            .sum();
        assert!(reread < query.len(), "shadow must beat full recomputation");
        assert_reuse_matches_oracle_many(&base, &batch, &query, &cached);
    }

    fn assert_reuse_matches_oracle_many(
        base: &[Row],
        batch: &ChangeBatch,
        query: &[SemanticKey],
        cached: &BTreeMap<SemanticKey, GroupAnswer>,
    ) {
        let shadow = reuse(&stamp(), batch, base, cached, query).expect("admissible");
        let oracle = full_recompute(base, batch, query).expect("oracle");
        assert_eq!(shadow, oracle);
    }

    #[test]
    fn duplicate_record_ids_refuse_the_cache_mutation() {
        let base = base_rows();
        // An insertion whose id already exists in the base: the stream is
        // malformed, so no cache may be written.
        let dup = batch(vec![Edit {
            before: None,
            after: Some(row("g1", key("p", "goal"), "again", BeliefState::Active)),
        }]);
        assert!(apply_edits(&base, &dup).is_none());
        assert!(reuse(&stamp(), &dup, &base, &cached(&base), &query()).is_none());
    }
}
