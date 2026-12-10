//! LK-EW6 held-out comparison — full handover versus bounded resumption.
//!
//! The existing `ew6_resumption_fixture.rs` proves the envelope is
//! whitelist-closed, complete and smaller than one baseline pack. This test
//! asks the held-out question instead: **when the world changes after the
//! handover was written, which artefact still tells the truth, and what does the
//! current resumption path still lack?**
//!
//! Two synthetic states of the same project are seeded in isolated stores:
//!
//! * `snapshot_state` — what a full handover document would have been compiled
//!   from, including a bulk body so the size comparison is not micro;
//! * `live_state` — the same project after a tool upgrade and an endpoint
//!   change, retired claims retained as superseded history, plus a **foreign
//!   project** that contributes a belief, a source note, an open loop and a
//!   lesson.
//!
//! Three arms are compiled through the existing context compiler. Production
//! code is untouched: the envelope transform lives in this test.
//!
//! * **A. frozen handover** — `compile_context` over the snapshot state, replayed
//!   as text. Still asserts the retired values as current.
//! * **B. scope-aware resumption** — `compile_context_scoped` over live state.
//!   Correct scope discipline and stale reporting, but the scoped entry point
//!   passes `memories: Vec::new()`, so it carries no lessons, prerequisites or
//!   next action.
//! * **C. unscoped resumption** — `compile_context` over live state. Carries the
//!   soft-memory lane, but scope only *boosts* a match, so foreign beliefs reach
//!   the pack.
//!
//! The bounded envelope is composed in this harness: beliefs from B, the
//! soft-memory lane from C. **The composition is measured, NOT safe and NOT
//! productised.** `MemoryItem` and `Source` carry no scope, and `Episode` links
//! to a `Project` only through `list_project_episode_links`, so the unscoped
//! soft-memory lane has no scope mapping available today. This fixture therefore
//! seeds foreign soft-memory, open-loop and source distractors and REPORTS
//! whether they leak rather than pretending the composition closes the gap.
//!
//! Gated claims:
//! 1. the frozen handover still asserts the retired values as current;
//! 2. the envelope carries the corrected values and never the retired ones;
//! 3. identity is subject **and** predicate — no predicate appears twice with
//!    two values, even across different subjects;
//! 4. exactly the seeded retired records are reported as stale — both of them,
//!    and no invented id;
//! 5. prerequisites and the next legitimate action are present;
//! 6. every seeded source handle for this project appears in provenance and
//!    resolves;
//! 7. the envelope key set is exactly the contract whitelist;
//! 8. the envelope is smaller than the frozen handover by the recorded ratio.
//!
//! Reported, never required (so a future fix cannot fail this run): the two arm
//! defects above, and whether foreign soft-memory/source terms currently leak
//! into the composed envelope.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use lighting_core::{
    Belief, BeliefState, ContextPack, EpistemicRepository, MemoryItem, MemoryItemKind, NewBelief,
    NewSource, Scope, Source, SourceContent, SourceKind, SourceRepository, SourceTitle,
    StoreSourceResult, TrustClass,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::ContextCompileRequest;
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../fixtures/ew6-resume/heldout-changed-state.json");
const VERIFIED_STATE_CAP: usize = 6;

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-ew6-heldout-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew6_heldout".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope_for(project: &str) -> Scope {
    BTreeMap::from([(String::from("project"), project.to_owned())])
}

/// Same formula as `lighting_service::epistemic_ops::estimate_tokens`
/// (chars/4, rounded up, minimum 1): every arm speaks the compiler's dialect.
fn estimate_tokens(value: &str) -> usize {
    value.chars().count().div_ceil(4).max(1)
}

fn request(state: &Value) -> ContextCompileRequest {
    ContextCompileRequest {
        query: state["query"].as_str().expect("query").to_owned(),
        actor: Some("ew6-heldout".to_owned()),
        project_hints: Vec::new(),
        scope: scope_for("ew6-fixture"),
        intent: None,
        item_budget: state["item_budget"].as_u64().unwrap_or(32) as usize,
        token_budget: state["token_budget"].as_u64().unwrap_or(3000) as usize,
    }
}

struct SeededState {
    service: EpistemicService,
    source_ids: BTreeMap<String, String>,
    belief_ids: BTreeMap<String, String>,
    /// Sources that belong to the OTHER project, seeded into the same store so a
    /// missing scope mapping has something real to leak.
    foreign_source_ids: BTreeMap<String, String>,
}

/// Seeds one state of the project into its own isolated embedded store.
///
/// `extra_sources` / `extra_items` belong to a different project and exist to
/// probe the scope gap, not to be resumed.
async fn seed_state(
    label: &str,
    state: &Value,
    extra_beliefs: &[Value],
    extra_sources: &[Value],
    extra_items: &[Value],
) -> Result<SeededState, Box<dyn std::error::Error + Send + Sync>> {
    let store = SurrealStore::connect(&embedded_config(test_path(label))).await?;
    store.initialise_schema().await?;
    let epistemic_repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    epistemic_repo.migrate().await?;
    let source_repo = Arc::new(SurrealSourceRepository::new(store.clone()));
    source_repo.migrate().await?;
    let memory_path_repo = Arc::new(SurrealMemoryPathRepository::new(store.clone()));
    memory_path_repo.migrate().await?;
    let service = EpistemicService::new_with_evidence(
        epistemic_repo.clone(),
        source_repo.clone(),
        memory_path_repo,
    );

    let mut source_ids = BTreeMap::new();
    for note in state["sources"].as_array().expect("sources array") {
        let id = store_source(&source_repo, note).await?;
        source_ids.insert(note["id"].as_str().expect("id").to_owned(), id);
    }
    let mut foreign_source_ids = BTreeMap::new();
    for note in extra_sources {
        let id = store_source(&source_repo, note).await?;
        foreign_source_ids.insert(note["id"].as_str().expect("id").to_owned(), id);
    }

    let now = Utc::now();
    let scope = scope_for("ew6-fixture");
    let mut belief_ids = BTreeMap::new();
    for (index, entry) in state["beliefs"]
        .as_array()
        .expect("beliefs array")
        .iter()
        .enumerate()
    {
        let stored = store_belief(
            &epistemic_repo,
            entry,
            &scope,
            now + chrono::Duration::milliseconds(index as i64),
        )
        .await?;
        belief_ids.insert(
            entry["reference"].as_str().expect("reference").to_owned(),
            stored.id.to_string(),
        );
    }
    for entry in extra_beliefs {
        store_belief(
            &epistemic_repo,
            entry,
            &scope_for("ew6-other-project"),
            now + chrono::Duration::seconds(1),
        )
        .await?;
    }

    for item in state["memory_items"].as_array().expect("items array") {
        let source_id = item["source_id"]
            .as_str()
            .and_then(|raw| source_ids.get(raw).cloned());
        store_memory_item(&service, item, source_id).await?;
    }
    for item in extra_items {
        let source_id = item["source_id"]
            .as_str()
            .and_then(|raw| foreign_source_ids.get(raw).cloned());
        store_memory_item(&service, item, source_id).await?;
    }

    // Bulk records make the frozen handover a realistic size: one shared cue so
    // they rank below the labelled beliefs, and no open_loop so next_actions
    // stays the labelled action.
    if let Some(bulk) = state.get("bulk") {
        let count = bulk["beliefs"].as_u64().unwrap_or(0) as usize;
        let seed_text = bulk["content_seed"].as_str().unwrap_or("bounded retrieval");
        for index in 0..count {
            let at = now + chrono::Duration::milliseconds(1000 + index as i64);
            let mut belief = Belief::new(NewBelief {
                holder_key: "matthew".to_owned(),
                subject_key: format!("ew6.bulk.{index}"),
                predicate_key: format!("bulk_k{index}"),
                current_value: format!("{seed_text} item {index}"),
                scope: scope.clone(),
                confidence: 0.6,
                trust_class: TrustClass::Direct,
                known_from: at,
                valid_from: Some(at),
                created_at: at,
            })
            .map_err(|error| format!("bulk belief {index}: {error}"))?;
            belief.updated_at = at;
            epistemic_repo.store_belief(belief).await?;
        }
    }

    Ok(SeededState {
        service,
        source_ids,
        belief_ids,
        foreign_source_ids,
    })
}

async fn store_source(
    source_repo: &Arc<SurrealSourceRepository>,
    note: &Value,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let seeded = source_repo
        .store(Source::create(NewSource {
            kind: SourceKind::Markdown,
            title: SourceTitle::new(note["title"].as_str().expect("title").to_owned())
                .map_err(|error| format!("bad title: {error}"))?,
            content: SourceContent::new(note["content"].as_str().expect("content").to_owned())
                .map_err(|error| format!("bad content: {error}"))?,
        }))
        .await?;
    Ok(match seeded {
        StoreSourceResult::Stored(source) => source.id().as_str().to_owned(),
        StoreSourceResult::Duplicate { existing_id, .. } => existing_id.as_str().to_owned(),
    })
}

async fn store_memory_item(
    service: &EpistemicService,
    item: &Value,
    source_id: Option<String>,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    let kind: MemoryItemKind = serde_json::from_value(item["kind"].clone())
        .map_err(|error| format!("bad memory kind: {error}"))?;
    Ok(service
        .remember_soft(lighting_service::epistemic_dto::MemoryItemRequest {
            kind,
            content: item["content"].as_str().expect("content").to_owned(),
            source_id,
            episode_id: None,
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some("shared:matthew-lucy".to_owned()),
            salience: item["salience"].as_f64().unwrap_or(0.5) as f32,
        })
        .await?)
}

async fn store_belief(
    repo: &Arc<SurrealEpistemicRepository>,
    entry: &Value,
    scope: &Scope,
    at: chrono::DateTime<Utc>,
) -> Result<Belief, Box<dyn std::error::Error + Send + Sync>> {
    let mut belief = Belief::new(NewBelief {
        holder_key: "matthew".to_owned(),
        subject_key: entry["subject_key"].as_str().expect("subject").to_owned(),
        predicate_key: entry["predicate_key"]
            .as_str()
            .expect("predicate")
            .to_owned(),
        current_value: entry["current_value"].as_str().expect("value").to_owned(),
        scope: scope.clone(),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: at,
        valid_from: Some(at),
        created_at: at,
    })
    .map_err(|error| {
        format!(
            "belief {}: {error}",
            entry["reference"].as_str().unwrap_or("?")
        )
    })?;
    belief.updated_at = at;
    if entry["state"].as_str() == Some("Superseded") {
        // Mirror a real supersession: state AND the stale flag the compiler
        // keys omission reporting on (epistemic_ops::omitted_stale_ids).
        belief.state = BeliefState::Superseded;
        belief.stale = true;
    }
    Ok(repo.store_belief(belief).await?)
}

/// Bounded resumption envelope. WHITELIST-CLOSED over the six contract fields.
///
/// `beliefs_pack` supplies scope-disciplined current beliefs and stale
/// reporting; `memory_pack` supplies the soft-memory lane (lessons, open loops,
/// source references) that the scope-aware entry point does not populate. The
/// soft-memory half is UNSCOPED: see the module docs.
fn resume_envelope(beliefs_pack: &ContextPack, memory_pack: &ContextPack) -> Value {
    let goal = beliefs_pack
        .current_beliefs
        .iter()
        .find(|belief| belief.predicate_key == "goal")
        .map(|belief| belief.current_value.clone());
    let mut verified_all: Vec<Value> = Vec::new();
    let mut prerequisites: Vec<String> = Vec::new();
    for belief in beliefs_pack
        .current_beliefs
        .iter()
        .filter(|belief| belief.predicate_key != "goal")
    {
        if belief.predicate_key == "prerequisite" {
            prerequisites.push(belief.current_value.clone());
            continue;
        }
        verified_all.push(json!({
            "subject": belief.subject_key,
            "predicate": belief.predicate_key,
            "value": belief.current_value,
        }));
    }
    let suppressed = verified_all.len().saturating_sub(VERIFIED_STATE_CAP);
    let verified_state = json!({
        "items": verified_all
            .into_iter()
            .take(VERIFIED_STATE_CAP)
            .collect::<Vec<_>>(),
        "suppressed": suppressed,
    });
    let next_actions: Vec<&str> = memory_pack
        .soft_memories
        .iter()
        .filter(|item| item.kind == MemoryItemKind::OpenLoop)
        .map(|item| item.content.as_str())
        .collect();
    let mut sources: Vec<String> = memory_pack
        .soft_memories
        .iter()
        .filter_map(|item| item.source_id.clone())
        .collect();
    sources.extend(memory_pack.source_refs.iter().cloned());
    sources.sort();
    sources.dedup();
    let sections: Vec<Value> = memory_pack
        .sections
        .iter()
        .map(|section| {
            json!({
                "source_id": section.source_id,
                "title": section.title,
                "start_byte": section.start_byte,
                "end_byte": section.end_byte,
            })
        })
        .collect();
    let mut stale_ids = beliefs_pack.omitted_stale_ids.clone();
    stale_ids.extend(
        beliefs_pack
            .retrieval_trace
            .excluded_stale_ids
            .iter()
            .cloned(),
    );
    stale_ids.sort();
    stale_ids.dedup();

    json!({
        "goal": goal,
        "verified_state": verified_state,
        "next_actions": next_actions,
        "provenance": { "sources": sources, "sections": sections },
        "prerequisites": prerequisites,
        "stale": { "reported_ids": stale_ids },
    })
}

/// Debug builds of the embedded store need more than the default thread stack.
/// The comparison runs on an explicitly sized thread so a green run does not
/// depend on the caller setting `RUST_MIN_STACK`.
#[test]
fn frozen_handover_versus_bounded_resumption_after_live_change()
-> Result<(), Box<dyn std::error::Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run_heldout_comparison())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string().into()),
        Err(_) => Err("ew6 held-out comparison thread panicked".into()),
    }
}

async fn run_heldout_comparison() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    assert_eq!(
        fixture["schema"].as_str(),
        Some("lantern-ew6-heldout-changed-state-v1"),
        "unexpected fixture schema"
    );
    let expect = &fixture["expect"];
    let snapshot_state = &fixture["snapshot_state"];
    let live_state = &fixture["live_state"];
    let foreign_beliefs: Vec<Value> = fixture["out_of_scope_beliefs"]
        .as_array()
        .expect("out-of-scope beliefs")
        .clone();
    let foreign_sources: Vec<Value> = fixture["out_of_scope_sources"]
        .as_array()
        .expect("out-of-scope sources")
        .clone();
    let foreign_items: Vec<Value> = fixture["out_of_scope_memory_items"]
        .as_array()
        .expect("out-of-scope memory items")
        .clone();
    assert!(
        !foreign_sources.is_empty() && !foreign_items.is_empty() && !foreign_beliefs.is_empty(),
        "the fixture must carry foreign belief, source and soft-memory distractors"
    );

    // --- Arm A: the handover document, frozen at snapshot time.
    let snapshot = seed_state("snapshot", snapshot_state, &[], &[], &[]).await?;
    let snapshot_pack = snapshot
        .service
        .compile_context(request(snapshot_state))
        .await
        .map_err(|error| format!("snapshot compile failed: {error}"))?;
    assert!(
        snapshot_pack.current_beliefs.len() >= 40,
        "snapshot bulk must make the handover realistic: {} current beliefs",
        snapshot_pack.current_beliefs.len()
    );
    let handover_text = snapshot_pack.generated_context.clone();
    let handover_tokens = estimate_tokens(&handover_text);

    // --- Arm B: scope-aware resumption over live state.
    let live = seed_state(
        "live",
        live_state,
        &foreign_beliefs,
        &foreign_sources,
        &foreign_items,
    )
    .await?;
    let scoped_pack = live
        .service
        .compile_context_scoped(request(live_state))
        .await
        .map_err(|error| format!("scoped compile failed: {error}"))?;
    assert!(
        !scoped_pack.current_beliefs.is_empty(),
        "live state must reach the scoped pack"
    );
    assert!(
        scoped_pack
            .current_beliefs
            .iter()
            .any(|belief| belief.predicate_key == "goal"),
        "scoped pack must carry the goal"
    );

    // --- Arm C: unscoped resumption over live state (soft-memory lane).
    let unscoped_pack = live
        .service
        .compile_context(request(live_state))
        .await
        .map_err(|error| format!("unscoped compile failed: {error}"))?;
    assert!(
        !unscoped_pack.soft_memories.is_empty(),
        "unscoped pack must carry the soft-memory lane"
    );

    // The composed envelope: beliefs from the scoped pack, memory lane from the
    // unscoped pack. NOT a safe scope mapping — see the module docs.
    let envelope = resume_envelope(&scoped_pack, &unscoped_pack);
    let envelope_text = envelope.to_string();
    let envelope_tokens = estimate_tokens(&envelope_text);

    // --- Gate 1: the closed whitelist, asserted exactly.
    let mut observed_fields: Vec<String> = envelope
        .as_object()
        .expect("envelope is an object")
        .keys()
        .cloned()
        .collect();
    observed_fields.sort();
    let mut expected_fields: Vec<String> = expect["whitelisted_fields"]
        .as_array()
        .expect("whitelist")
        .iter()
        .map(|value| value.as_str().expect("field").to_owned())
        .collect();
    expected_fields.sort();
    assert_eq!(
        observed_fields, expected_fields,
        "envelope keys must equal the contract whitelist exactly"
    );

    // --- Gate 2: the frozen handover still asserts the retired values.
    let stale_values: Vec<String> = expect["stale_values_in_frozen_handover"]
        .as_array()
        .expect("stale values")
        .iter()
        .map(|value| value.as_str().expect("value").to_owned())
        .collect();
    for value in &stale_values {
        assert!(
            handover_text.contains(value.as_str()),
            "handover no longer carries {value}; the comparison would be vacuous"
        );
    }

    // --- Gate 3: corrected values present, retired values absent.
    let corrected: Vec<String> = expect["corrected_values_in_live_state"]
        .as_array()
        .expect("corrected values")
        .iter()
        .map(|value| value.as_str().expect("value").to_owned())
        .collect();
    let verified_text = envelope["verified_state"]["items"].to_string();
    for value in &corrected {
        assert!(
            verified_text.contains(value.as_str()),
            "envelope verified state must carry the corrected value {value}: {verified_text}"
        );
    }
    for value in &stale_values {
        assert!(
            !verified_text.contains(value.as_str()),
            "envelope verified state still asserts the retired value {value}: {verified_text}"
        );
    }

    // --- Gate 4: identity is subject AND predicate.
    let mut identities: BTreeSet<(String, String)> = BTreeSet::new();
    for item in envelope["verified_state"]["items"]
        .as_array()
        .expect("items array")
    {
        let identity = (
            item["subject"].as_str().expect("subject").to_owned(),
            item["predicate"].as_str().expect("predicate").to_owned(),
        );
        assert!(
            identities.insert(identity.clone()),
            "identity {identity:?} appears twice in verified state"
        );
    }

    // --- Gate 5: exactly the seeded retired records are reported as stale.
    let reported = envelope["stale"]["reported_ids"]
        .as_array()
        .expect("reported ids");
    let reported_ids: BTreeSet<&str> = reported.iter().filter_map(|id| id.as_str()).collect();
    let expected_stale_refs: Vec<String> = expect["reported_stale_refs"]
        .as_array()
        .expect("stale refs")
        .iter()
        .map(|value| value.as_str().expect("ref").to_owned())
        .collect();
    assert!(
        !expected_stale_refs.is_empty(),
        "fixture must name the retired records it expects to be reported"
    );
    let mut expected_stale_ids: BTreeSet<String> = BTreeSet::new();
    for reference in &expected_stale_refs {
        let id = live
            .belief_ids
            .get(reference)
            .unwrap_or_else(|| panic!("fixture ref {reference} was never seeded"));
        expected_stale_ids.insert(id.clone());
    }
    let reported_owned: BTreeSet<String> = reported_ids.iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(
        reported_owned, expected_stale_ids,
        "stale reporting must name exactly the seeded retired records"
    );

    // --- Gate 6: prerequisites and the next legitimate action are present.
    let prerequisites = envelope["prerequisites"].to_string();
    for term in expect["required_prerequisite_terms"]
        .as_array()
        .expect("prerequisite terms")
    {
        let term = term.as_str().expect("term");
        assert!(
            prerequisites.contains(term),
            "prerequisite {term} missing from the envelope: {prerequisites}"
        );
    }
    let next_actions = envelope["next_actions"].to_string().to_ascii_lowercase();
    for term in expect["required_next_action_terms"]
        .as_array()
        .expect("next action terms")
    {
        let term = term.as_str().expect("term").to_ascii_lowercase();
        assert!(
            next_actions.contains(&term),
            "next action term {term} missing from the envelope: {next_actions}"
        );
    }

    // --- Gate 7: EVERY seeded source handle for this project is present.
    let provenance_sources: Vec<String> = envelope["provenance"]["sources"]
        .as_array()
        .expect("sources array")
        .iter()
        .filter_map(|value| value.as_str())
        .map(str::to_owned)
        .collect();
    for reference in expect["provenance_all_sources"]
        .as_array()
        .expect("provenance refs")
    {
        let reference = reference.as_str().expect("ref");
        let id = live
            .source_ids
            .get(reference)
            .unwrap_or_else(|| panic!("fixture source {reference} was never seeded"));
        assert!(
            provenance_sources.iter().any(|value| value == id),
            "provenance is missing the seeded handle for {reference}"
        );
    }
    let sections = envelope["provenance"]["sections"]
        .as_array()
        .expect("sections array");
    assert!(
        !sections.is_empty(),
        "provenance must carry at least one source section"
    );
    for section in sections {
        let source_id = section["source_id"].as_str().expect("section source");
        assert!(
            live.source_ids.values().any(|seeded| seeded == source_id)
                || live
                    .foreign_source_ids
                    .values()
                    .any(|seeded| seeded == source_id),
            "provenance section {source_id} does not resolve to a seeded source"
        );
    }

    // --- Gate 8: foreign BELIEFS never enter the belief lane.
    for term in expect["out_of_scope_terms"]
        .as_array()
        .expect("out-of-scope terms")
    {
        let term = term.as_str().expect("term");
        assert!(
            !verified_text.contains(term),
            "foreign belief leaked into verified state: {term}"
        );
        assert!(
            !scoped_pack.generated_context.contains(term),
            "foreign belief leaked into the scoped pack: {term}"
        );
    }

    // --- Gate 9: the bounded envelope is smaller than the frozen handover.
    let min_ratio = expect["min_token_reduction_ratio"].as_u64().expect("ratio") as usize;
    assert!(
        handover_tokens >= envelope_tokens.saturating_mul(min_ratio),
        "envelope must be at least {min_ratio}x smaller: handover {handover_tokens} tokens, envelope {envelope_tokens} tokens"
    );

    // --- Reported, never gated: the defects that block productisation.
    let scoped_actions = scoped_pack
        .soft_memories
        .iter()
        .filter(|item| item.kind == MemoryItemKind::OpenLoop)
        .count();
    let leaked_terms: Vec<&str> = expect["out_of_scope_terms"]
        .as_array()
        .expect("out-of-scope terms")
        .iter()
        .filter_map(|term| term.as_str())
        .filter(|term| envelope_text.contains(term))
        .collect();
    let foreign_handles_in_provenance = provenance_sources
        .iter()
        .filter(|id| live.foreign_source_ids.values().any(|seeded| seeded == *id))
        .count();
    println!(
        "ew6-heldout armA_frozen_handover tokens={handover_tokens} asserts_retired_values={}",
        stale_values
            .iter()
            .filter(|value| handover_text.contains(value.as_str()))
            .count()
    );
    println!(
        "ew6-heldout armB_scoped current_beliefs={} soft_memories={} open_loops={} (scoped entry point passes memories: Vec::new())",
        scoped_pack.current_beliefs.len(),
        scoped_pack.soft_memories.len(),
        scoped_actions
    );
    println!(
        "ew6-heldout armC_unscoped current_beliefs={} soft_memories={}",
        unscoped_pack.current_beliefs.len(),
        unscoped_pack.soft_memories.len()
    );
    println!(
        "ew6-heldout composed_envelope tokens={envelope_tokens} ratio={:.2} verified_items={} stale_reported={} prerequisites={} next_actions={}",
        handover_tokens as f64 / envelope_tokens as f64,
        envelope["verified_state"]["items"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0),
        reported.len(),
        envelope["prerequisites"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0),
        envelope["next_actions"]
            .as_array()
            .map(|items| items.len())
            .unwrap_or(0)
    );
    println!(
        "ew6-heldout composed_envelope_scope_safe={} leaked_foreign_terms={:?} foreign_handles_in_provenance={} (soft-memory lane is UNSCOPED: MemoryItem and Source carry no scope)",
        leaked_terms.is_empty() && foreign_handles_in_provenance == 0,
        leaked_terms,
        foreign_handles_in_provenance
    );
    Ok(())
}
