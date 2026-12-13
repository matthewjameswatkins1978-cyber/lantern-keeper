//! LK-R3-M task 2, additional arm: continuity across a persistence migration.
//!
//! Task 2 asks for measured demonstrations that an agent returning to work keeps its knowledge across
//! **migration between persistence environments**, not only across interruption. The existing
//! `ew6_heldout_resumption` harness covers frozen handover versus bounded resumption; this arm covers
//! the other half with the cheapest honest instrument: build a store, export it, restore it into a
//! *fresh* store, and assert the materialised answers are identical.
//!
//! Why this level rather than a full service journey: a context pack is a function of Rows, and Rows
//! are a function of belief payloads. If the restored store materialises to the same answers, any pack
//! compiled from it is the same pack, and the extra plumbing would test the compiler rather than the
//! migration. Where that reasoning could fail is a scope or state difference that materialisation
//! ignores but a compiler filters on, so the test asserts both explicitly.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use lighting_core::epistemic::BeliefState;
use lighting_core::{
    Belief, BeliefId, EpistemicRepository, GroupAnswer, NewBelief, Row, Scope, SemanticKey,
    TrustClass, materialize,
};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealLedgerRepository, SurrealMemoryPathRepository,
    SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-r3m-migration-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf, database: &str) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "r3m".to_owned();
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

fn scope() -> Scope {
    BTreeMap::from([("project".to_owned(), "lantern".to_owned())])
}

fn belief(id: &str, predicate: &str, value: &str) -> Belief {
    let now = Utc::now();
    let mut belief = Belief::new(NewBelief {
        holder_key: "reader".to_owned(),
        subject_key: "workshop".to_owned(),
        predicate_key: predicate.to_owned(),
        current_value: value.to_owned(),
        scope: scope(),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: now,
        valid_from: None,
        created_at: now,
    })
    .expect("migration fixture belief is valid");
    belief.id = BeliefId::new(id.to_owned()).expect("readable fixture id");
    belief
}

fn row_of(belief: &Belief) -> Row {
    Row {
        record_id: format!("belief:{}", belief.id.as_str()),
        key: SemanticKey::new(&belief.subject_key, &belief.predicate_key).expect("fixture key"),
        value: belief.current_value.clone(),
        state: belief.state,
    }
}

#[tokio::test]
async fn a_restored_store_materialises_to_the_same_answers()
-> Result<(), Box<dyn std::error::Error>> {
    let source_path = test_path("source");
    let restore_path = test_path("restored");
    let export_dir = test_path("export");

    // Source: two active beliefs and one superseded, so state survives the trip too.
    let source = open_store(source_path.clone(), "source").await?;
    let source_repo = SurrealEpistemicRepository::new(source.clone());
    let gate = belief("gate", "gate-state", "green at 5c65dd7");
    let deploy = belief("deploy", "deploy-window", "before friday");
    let mut retired = belief("retired", "retired-gate", "red");
    retired.state = BeliefState::Superseded;
    for record in [&gate, &deploy, &retired] {
        source_repo.store_belief(record.clone()).await?;
    }
    source.export_to(&export_dir).await?;

    let before: Vec<Row> = [&gate, &deploy, &retired]
        .iter()
        .map(|b| row_of(b))
        .collect();
    let query = vec![
        SemanticKey::new("workshop", "gate-state").expect("key"),
        SemanticKey::new("workshop", "deploy-window").expect("key"),
        SemanticKey::new("workshop", "retired-gate").expect("key"),
    ];
    let answers_before: BTreeMap<SemanticKey, GroupAnswer> = query
        .iter()
        .map(|key| (key.clone(), materialize(&before, key)))
        .collect();

    // Migration: a brand new store, different path and database name.
    let restored = open_store(restore_path.clone(), "restored").await?;
    let summary = restored.restore_from(&export_dir).await?;
    assert!(
        summary.created > 0,
        "the migration must actually move records"
    );
    assert!(summary.verified, "the restore must verify what it wrote");

    let restored_repo = SurrealEpistemicRepository::new(restored.clone());
    let mut after: Vec<Row> = Vec::new();
    for (id, expected_state) in [
        ("gate", BeliefState::Active),
        ("deploy", BeliefState::Active),
        ("retired", BeliefState::Superseded),
    ] {
        let record = restored_repo
            .get_belief(&BeliefId::new(id.to_owned()).expect("id"))
            .await?
            .unwrap_or_else(|| panic!("belief {id} must survive the migration"));
        // Scope is what a context compiler filters on while materialisation ignores it: if the round
        // trip lost it, the answers would still match and the pack would silently disagree.
        assert_eq!(record.scope, scope(), "scope must survive the round trip");
        assert_eq!(record.state, expected_state, "belief state must survive");
        after.push(row_of(&record));
    }

    let answers_after: BTreeMap<SemanticKey, GroupAnswer> = query
        .iter()
        .map(|key| (key.clone(), materialize(&after, key)))
        .collect();

    // The falsifiable claim: migration does not change what the memory says.
    assert_eq!(
        answers_after, answers_before,
        "a restored store must materialise to identical answers"
    );
    // And it is not vacuous: the live key resolves to exactly one record, and the superseded key is
    // excluded from materialisation rather than being counted as a live contradiction.
    assert_eq!(
        answers_after[&query[0]].value.as_deref(),
        Some("green at 5c65dd7")
    );
    assert_eq!(
        answers_after[&query[0]].refs,
        vec!["belief:gate".to_owned()]
    );
    assert!(
        answers_after[&query[2]].refs.is_empty(),
        "a superseded belief must not appear in a materialised answer"
    );

    let _ = std::fs::remove_dir_all(source_path);
    let _ = std::fs::remove_dir_all(restore_path);
    let _ = std::fs::remove_dir_all(export_dir);
    Ok(())
}
