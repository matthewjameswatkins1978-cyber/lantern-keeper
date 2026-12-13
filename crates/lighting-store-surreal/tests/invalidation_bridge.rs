//! Consumer side of the LK-R2 ChangeSet → invalidation contract.
//!
//! The producer (`diff_snapshots`) names which ids changed between two
//! content-verified exports; the bridge classifies every changed table and
//! builds per-family `ChangeBatch` values. These tests prove the properties
//! the contract promises:
//!
//! - oracle equality: reusing a cache through the bridge's batch matches
//!   full recomputation over the same snapshot pair (the falsifiable test
//!   from the Mission D shortlist), and it is not vacuous — the answer
//!   actually moves.
//! - `truncated`, unknown families, unmapped content, authority changes and
//!   rule changes refuse globally; receipts and other non-epistemic state do
//!   not poison key-based reuse.
//! - a stale or unauthorized stamp refuses reuse even with an empty delta.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use lighting_core::{
    Belief, BeliefId, ChangeBatch, EpistemicRepository, GroupAnswer, NewBelief, QueryStamp, Row,
    Scope, SemanticKey, TrustClass, full_recompute, materialize, reuse,
};
use lighting_store_surreal::invalidation_bridge::{
    BridgeError, GlobalRefusal, TableClass, bridge, classify,
};
use lighting_store_surreal::{
    ChangeSet, StoreConfig, SurrealEpistemicRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
    diff_snapshots,
};
use uuid::Uuid;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-bridge-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "invalidation_bridge".to_owned();
    config.database = database.to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn open_store(
    path: PathBuf,
    database: &str,
) -> Result<SurrealStore, Box<dyn std::error::Error>> {
    let store = SurrealStore::connect(&embedded_config(path, database)).await?;
    store.initialise_schema().await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    Ok(store)
}

fn belief(id: &str, subject: &str, predicate: &str, value: &str) -> Belief {
    let now = Utc::now();
    let mut belief = Belief::new(NewBelief {
        holder_key: "reader".to_owned(),
        subject_key: subject.to_owned(),
        predicate_key: predicate.to_owned(),
        current_value: value.to_owned(),
        scope: Scope::new(),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: now,
        valid_from: None,
        created_at: now,
    })
    .expect("bridge fixture belief is valid");
    belief.id = BeliefId::new(id.to_owned()).expect("readable fixture id");
    belief
}

/// The row shape the bridge would build for this belief: record ids carry
/// the `table:key` form the change report uses, so refs stay traceable.
fn row_of(belief: &Belief) -> Row {
    Row {
        record_id: format!("belief:{}", belief.id.as_str()),
        key: SemanticKey::new(&belief.subject_key, &belief.predicate_key).expect("fixture key"),
        value: belief.current_value.clone(),
        state: belief.state,
    }
}

fn stamp(snapshot: &str) -> QueryStamp {
    QueryStamp {
        snapshot: snapshot.to_owned(),
        scope: Scope::new(),
        holder: "reader".to_owned(),
        permissions: "rights-1".to_owned(),
        rule_revision: "rule-1".to_owned(),
    }
}

fn synthetic_change_set(added: BTreeMap<String, Vec<String>>, truncated: bool) -> ChangeSet {
    ChangeSet {
        from: "synthetic-from".to_owned(),
        to: "synthetic-to".to_owned(),
        added,
        removed: BTreeMap::new(),
        changed: BTreeMap::new(),
        truncated,
    }
}

/// Refusal paths return before any snapshot is read, so nonexistent
/// directories are safe sentinels: touching them would be a test failure
/// of a different kind.
async fn refusal_of(changes: &ChangeSet) -> Result<Vec<GlobalRefusal>, BridgeError> {
    let stamp = stamp(&changes.from);
    let outcome = bridge(
        changes,
        Path::new("/nonexistent-bridge-from"),
        Path::new("/nonexistent-bridge-to"),
        &stamp,
    )
    .await?;
    Ok(outcome.refusals)
}

#[tokio::test]
async fn oracle_equality_over_a_store_produced_pair() -> Result<(), Box<dyn std::error::Error>> {
    let store_a_path = test_path("oracle-store-a");
    let store_b_path = test_path("oracle-store-b");
    let dir_a = test_path("oracle-snap-a");
    let dir_b = test_path("oracle-snap-b");

    // Snapshot A: two beliefs.
    let store_a = open_store(store_a_path.clone(), "oracle-a").await?;
    let repo_a = SurrealEpistemicRepository::new(store_a.clone());
    let g1 = belief("g1", "p", "goal", "ship it");
    let g2 = belief("g2", "p", "gate", "green at 5c65dd7");
    repo_a.store_belief(g1.clone()).await?;
    repo_a.store_belief(g2.clone()).await?;
    store_a.export_to(&dir_a).await?;

    // Snapshot B, produced independently: g1 with a changed value (same id),
    // no g2, and a new g3 — one pair exercising added, removed and changed
    // without needing update or delete APIs.
    let store_b = open_store(store_b_path.clone(), "oracle-b").await?;
    let repo_b = SurrealEpistemicRepository::new(store_b.clone());
    let mut g1_changed = g1.clone();
    g1_changed.current_value = "ship it by friday".to_owned();
    let g3 = belief("g3", "p", "new", "fresh arrival");
    repo_b.store_belief(g1_changed.clone()).await?;
    repo_b.store_belief(g3.clone()).await?;
    store_b.export_to(&dir_b).await?;

    let changes = diff_snapshots(&dir_a, &dir_b).await?;
    assert_eq!(
        changes.changed.get("belief"),
        Some(&vec!["belief:g1".to_owned()])
    );
    assert_eq!(
        changes.removed.get("belief"),
        Some(&vec!["belief:g2".to_owned()])
    );
    assert_eq!(
        changes.added.get("belief"),
        Some(&vec!["belief:g3".to_owned()])
    );

    let stamp = stamp(&changes.from);
    let outcome = bridge(&changes, &dir_a, &dir_b, &stamp).await?;
    assert!(!outcome.refuses(), "clean content diff must not refuse");
    assert_eq!(outcome.batches.len(), 1);
    assert_eq!(outcome.batches[0].family, "belief");
    let batch = &outcome.batches[0].batch;
    assert!(batch.complete);
    assert_eq!(batch.from, stamp.snapshot);
    assert_eq!(batch.edits.len(), 3);

    let query = vec![
        SemanticKey::new("p", "goal").expect("goal key"),
        SemanticKey::new("p", "gate").expect("gate key"),
        SemanticKey::new("p", "new").expect("new key"),
    ];
    let base = vec![row_of(&g1), row_of(&g2)];
    let cached: BTreeMap<SemanticKey, GroupAnswer> = query
        .iter()
        .map(|key| (key.clone(), materialize(&base, key)))
        .collect();

    let reused = reuse(&stamp, batch, &base, &cached, &query).expect("reuse is admissible");
    let oracle = full_recompute(&base, batch, &query).expect("oracle computes");

    // The falsifiable claim: reuse through the bridge equals full recomputation.
    assert_eq!(reused, oracle);
    // And it is not vacuous — every key moved exactly as the pair says.
    assert_eq!(
        reused[&query[0]].value.as_deref(),
        Some("ship it by friday")
    );
    assert_eq!(reused[&query[1]].value, None, "removed key empties");
    assert_eq!(
        reused[&query[2]].value.as_deref(),
        Some("fresh arrival"),
        "added key appears"
    );
    assert_ne!(
        reused[&query[0]], cached[&query[0]],
        "the changed key must differ from the cache"
    );

    // Before/after payloads are real, not synthesised: the changed edit
    // carries both states and the removed edit carries its last content.
    let g1_edit = batch
        .edits
        .iter()
        .find(|edit| {
            edit.after
                .as_ref()
                .map(|row| row.record_id == "belief:g1")
                .unwrap_or(false)
                || edit
                    .before
                    .as_ref()
                    .map(|row| row.record_id == "belief:g1")
                    .unwrap_or(false)
        })
        .expect("g1 edit exists");
    assert_eq!(
        g1_edit.before.as_ref().expect("changed has before").value,
        "ship it"
    );
    assert_eq!(
        g1_edit.after.as_ref().expect("changed has after").value,
        "ship it by friday"
    );
    let g2_edit = batch
        .edits
        .iter()
        .find(|edit| {
            edit.before
                .as_ref()
                .map(|row| row.record_id == "belief:g2")
                .unwrap_or(false)
        })
        .expect("g2 removal edit exists");
    assert!(
        g2_edit.after.is_none(),
        "the removed edit carries no after state"
    );
    assert_eq!(
        g2_edit
            .before
            .as_ref()
            .expect("removed edit keeps its last content")
            .value,
        "green at 5c65dd7"
    );

    let _ = std::fs::remove_dir_all(store_a_path);
    let _ = std::fs::remove_dir_all(store_b_path);
    let _ = std::fs::remove_dir_all(dir_a);
    let _ = std::fs::remove_dir_all(dir_b);
    Ok(())
}

#[tokio::test]
async fn stamp_must_name_the_diffs_starting_snapshot() {
    let changes = synthetic_change_set(
        BTreeMap::from([("belief".to_owned(), vec!["belief:g1".to_owned()])]),
        false,
    );
    let wrong = stamp("some-other-snapshot");
    let error = bridge(
        &changes,
        Path::new("/nonexistent-from"),
        Path::new("/nonexistent-to"),
        &wrong,
    )
    .await
    .expect_err("a stamp from another snapshot must be refused");
    assert!(matches!(error, BridgeError::StampMismatch { .. }));
}

#[tokio::test]
async fn truncated_diff_is_unknown_not_small() {
    let changes = synthetic_change_set(
        BTreeMap::from([("belief".to_owned(), vec!["belief:g1".to_owned()])]),
        true,
    );
    let refusals = refusal_of(&changes)
        .await
        .expect("truncated is a refusal, not an error");
    assert_eq!(refusals, vec![GlobalRefusal::Truncated]);
}

#[tokio::test]
async fn unknown_family_refuses_rather_than_passing_through() {
    let changes = synthetic_change_set(
        BTreeMap::from([("future_table".to_owned(), vec!["future_table:x".to_owned()])]),
        false,
    );
    let refusals = refusal_of(&changes)
        .await
        .expect("unknown family is a refusal");
    assert_eq!(
        refusals,
        vec![GlobalRefusal::UnknownFamily {
            table: "future_table".to_owned()
        }]
    );
}

#[tokio::test]
async fn claim_churn_no_longer_refuses_because_it_cannot_change_a_row() {
    // This test used to assert a GLOBAL refusal. The refusal was correct while "may a claim become
    // a Row?" was undecided; it became over-broad once the answer for this consumer was "never",
    // because a claim-only diff made every cached belief answer unusable for no measured reason.
    //
    // The evidence is structural rather than a preference: `Row` is (record_id, key, value,
    // BeliefState) and the bridge builds rows only from `belief`. A claim change cannot alter any
    // answer `materialize`/`reuse` can produce.
    let changes = synthetic_change_set(
        BTreeMap::from([(
            "epistemic_claim".to_owned(),
            vec!["epistemic_claim:c1".to_owned()],
        )]),
        false,
    );
    let stamp = stamp(&changes.from);
    let outcome = bridge(
        &changes,
        Path::new("/nonexistent-claim-from"),
        Path::new("/nonexistent-claim-to"),
        &stamp,
    )
    .await
    .expect("a claim-only diff is not an error");
    assert!(
        outcome.refusals.is_empty(),
        "a claim-only diff must not refuse globally, got {:?}",
        outcome.refusals
    );
    assert!(
        outcome.batches.is_empty(),
        "a claim-only diff produces no belief edits, got {:?}",
        outcome.batches
    );
}

#[test]
fn claim_and_belief_are_classified_differently_and_deliberately() {
    // The distinction is the whole point: only a table that can change a Row may be Content.
    assert_eq!(classify("belief"), Some(TableClass::Content));
    assert_eq!(classify("epistemic_claim"), Some(TableClass::NonEpistemic));
    // A claim-as-Row consumer must reclassify for itself; the class remains available for it and
    // for any future content table whose significance is genuinely unsettled.
    assert!(matches!(
        TableClass::UnmappedContent,
        TableClass::UnmappedContent
    ));
}

#[test]
fn no_current_table_is_unmapped() {
    // Drift guard. If a future export table is added and silently classified as unmapped content,
    // reuse refuses globally and nobody notices except through a slowdown. If UnmappedContent is
    // retired from the enum without this test being updated, that is a deliberate decision and
    // should fail here rather than pass silently.
    let known = [
        "belief",
        "epistemic_claim",
        "authority_grant",
        "authority_revocation",
        "access_principal",
        "access_credential",
        "access_grant",
        "predicate_definition",
        "dimension_definition",
        "source",
        "episode",
        "marker",
        "ledger_event",
        "receipt",
        "project",
        "episode_project_relation",
        "episode_marker_relation",
        "belief_revision",
        "memory_item",
        "memory_relation",
        "trace",
        "proposal",
        "context_pack",
        "correction_idempotency",
        "bounded_receipt",
        "bounded_cas",
        "bridge_intent",
        "memory",
    ];
    for table in known {
        let class = classify(table).unwrap_or_else(|| panic!("{table} must be classified"));
        assert_ne!(
            class,
            TableClass::UnmappedContent,
            "{table} is classified as unmapped content; if that is intended, say so here"
        );
    }
}

#[tokio::test]
async fn claim_only_change_reuses_without_rematerialisation() {
    // Task 3 measured rather than argued: a diff that names only a claim must not refuse, must
    // produce no belief edits, and must leave cached answers reusable WITHOUT recomputation.
    //
    // The claim rows are named in the diff rather than written to a store: the claim write API is
    // not part of this fixture, and a store-produced pair would add nothing to what is under test,
    // which is the classification (claims are outside the Row input space). Saying that plainly is
    // better than implying a stronger fixture than exists.
    let changes = synthetic_change_set(
        BTreeMap::from([(
            "epistemic_claim".to_owned(),
            vec!["epistemic_claim:c1".to_owned()],
        )]),
        false,
    );
    let stamp = stamp(&changes.from);
    let outcome = bridge(
        &changes,
        Path::new("/nonexistent-claim-only-from"),
        Path::new("/nonexistent-claim-only-to"),
        &stamp,
    )
    .await
    .expect("a claim-only diff is not an error");
    assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
    assert!(
        outcome.batches.is_empty(),
        "no belief edits may be produced, got {:?}",
        outcome.batches
    );

    // Zero batches means zero rematerialisation: the consumer's cached answers are still admissible
    // and identical to full recomputation over the (unchanged) rows. Before this change the same
    // diff refused globally, so every cached answer had to be thrown away and rebuilt.
    let key = SemanticKey::new("p", "goal").expect("key");
    let query = vec![key.clone()];
    let base = vec![row_of(&belief("g1", "p", "goal", "ship it"))];
    let cached: BTreeMap<SemanticKey, GroupAnswer> = query
        .iter()
        .map(|known| (known.clone(), materialize(&base, known)))
        .collect();

    let empty = lighting_core::ChangeBatch {
        contract: stamp.clone(),
        from: stamp.snapshot.clone(),
        complete: true,
        edits: Vec::new(),
    };
    let reused = reuse(&stamp, &empty, &base, &cached, &query).expect("empty delta is admissible");
    assert_eq!(reused, cached, "cached answers survive a claim-only change");
    let oracle = full_recompute(&base, &empty, &query).expect("oracle computes");
    assert_eq!(reused, oracle, "reuse still equals the strong oracle");
}

#[tokio::test]
async fn authority_change_refuses_even_with_identical_content() {
    let changes = synthetic_change_set(
        BTreeMap::from([(
            "access_grant".to_owned(),
            vec!["access_grant:grant-1".to_owned()],
        )]),
        false,
    );
    let refusals = refusal_of(&changes)
        .await
        .expect("authority change is a refusal");
    assert_eq!(
        refusals,
        vec![GlobalRefusal::AuthorityChanged {
            tables: vec!["access_grant".to_owned()]
        }]
    );
}

#[tokio::test]
async fn rule_definition_change_refuses_for_re_derivation() {
    let changes = synthetic_change_set(
        BTreeMap::from([(
            "predicate_definition".to_owned(),
            vec!["predicate_definition:age".to_owned()],
        )]),
        false,
    );
    let refusals = refusal_of(&changes)
        .await
        .expect("rule change is a refusal");
    assert_eq!(
        refusals,
        vec![GlobalRefusal::RulesChanged {
            tables: vec!["predicate_definition".to_owned()]
        }]
    );
}

#[tokio::test]
async fn receipt_churn_is_not_dirty_for_key_queries() {
    // Receipts change on every write by design. They cannot reach
    // materialize/reuse (only Rows do), so they must not poison reuse —
    // otherwise the bridge refuses on every store operation and is dead
    // on arrival.
    let changes = synthetic_change_set(
        BTreeMap::from([("receipt".to_owned(), vec!["receipt:r-1".to_owned()])]),
        false,
    );
    let stamp = stamp(&changes.from);
    let outcome = bridge(
        &changes,
        Path::new("/nonexistent-from"),
        Path::new("/nonexistent-to"),
        &stamp,
    )
    .await
    .expect("non-epistemic churn is not an error");
    assert!(!outcome.refuses());
    assert!(outcome.batches.is_empty(), "no content rows moved");
}

#[tokio::test]
async fn stale_or_unauthorized_stamp_refuses_reuse() {
    // Even a perfectly formed batch is inadmissible against a stamp that
    // no longer matches: permissions moved (stale) or scope/holder moved
    // (unauthorized). Empty edits are enough — the stamp is checked first.
    let base = vec![row_of(&belief("g1", "p", "goal", "ship it"))];
    let query = vec![SemanticKey::new("p", "goal").expect("goal key")];
    let cached: BTreeMap<SemanticKey, GroupAnswer> = query
        .iter()
        .map(|key| (key.clone(), materialize(&base, key)))
        .collect();

    let authorizing = stamp("s9");
    let batch = ChangeBatch {
        contract: authorizing.clone(),
        from: "s9".to_owned(),
        complete: true,
        edits: Vec::new(),
    };

    let mut stale = authorizing.clone();
    stale.permissions = "rights-2".to_owned();
    assert!(
        reuse(&stale, &batch, &base, &cached, &query).is_none(),
        "a permission change must refuse reuse"
    );

    let mut foreign_holder = authorizing.clone();
    foreign_holder.holder = "intruder".to_owned();
    assert!(
        reuse(&foreign_holder, &batch, &base, &cached, &query).is_none(),
        "a different holder must refuse reuse"
    );

    let mut foreign_scope = authorizing.clone();
    foreign_scope
        .scope
        .insert("project".to_owned(), "other".to_owned());
    assert!(
        reuse(&foreign_scope, &batch, &base, &cached, &query).is_none(),
        "a different scope must refuse reuse"
    );

    // Control: the matching stamp still admits the empty batch.
    assert!(reuse(&authorizing, &batch, &base, &cached, &query).is_some());
}
