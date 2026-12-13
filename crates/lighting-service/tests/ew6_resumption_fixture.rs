//! LK-EW6 preparation — compact project resumption envelope (client-only).
//!
//! Builds a whitelist-closed resume envelope from the EXISTING native
//! Context Compiler output (`EpistemicService::compile_context`) over the
//! synthetic scenario in `fixtures/ew6-resume/corpus.json`. Production code is
//! untouched: the envelope transform lives in this test, so this slice is
//! preparation evidence for later productisation, not a shipped surface.
//!
//! What it proves (structural gates FAIL the run):
//! 1. the envelope exposes exactly the contract fields — goal, verified state,
//!    next legitimate action, provenance, stale status — as a CLOSED key set,
//!    so agent-availability language cannot appear by construction;
//! 2. corpus AND envelope contain none of the fixture's availability terms
//!    ("never infer live agent availability");
//! 3. the superseded belief is reported under stale status, never as current;
//! 4. provenance resolves to the seeded source handles and outline sections;
//! 5. the envelope is strictly smaller than the baseline context by the
//!    compiler's own token estimate (`chars/4` ceiling — same formula as
//!    `epistemic_ops::estimate_tokens`); numbers print with `--nocapture`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use lighting_core::{
    Belief, BeliefState, EpistemicRepository, MemoryItemKind, NewBelief, NewSource, Scope, Source,
    SourceContent, SourceKind, SourceRepository, SourceTitle, StoreSourceResult, TrustClass,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::ContextCompileRequest;
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

const CORPUS: &str = include_str!("../../../fixtures/ew6-resume/corpus.json");
const NAMESPACE: &str = "ew6_resumption";
/// Ranked cap for verified state: the envelope keeps the top entries plus an
/// honest suppressed count, so its size stays bounded as the corpus grows.
const VERIFIED_STATE_CAP: usize = 6;

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!("lantern-keeper-ew6-{}", Uuid::new_v4().simple()))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = NAMESPACE.to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn fixture_scope() -> Scope {
    BTreeMap::from([(String::from("project"), String::from("ew6-fixture"))])
}

fn request(query: &str) -> ContextCompileRequest {
    ContextCompileRequest {
        query: query.to_owned(),
        task_context: None,
        actor: Some("ew6-fixture".to_owned()),
        project_hints: Vec::new(),
        scope: fixture_scope(),
        intent: None,
        item_budget: 64,
        token_budget: 4_000,
    }
}

/// Same formula as `lighting_service::epistemic_ops::estimate_tokens`
/// (chars/4, rounded up, minimum 1) so both sides of the comparison speak
/// the compiler's token dialect.
fn estimate_tokens(value: &str) -> usize {
    value.chars().count().div_ceil(4).max(1)
}

struct Seeded {
    source_db_id: BTreeMap<String, String>,
    belief_db_id: BTreeMap<String, String>,
}

async fn seed() -> Result<(EpistemicService, Seeded), Box<dyn std::error::Error>> {
    let corpus: Value = serde_json::from_str(CORPUS)?;
    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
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

    let mut source_db_id = BTreeMap::new();
    for note in corpus["sources"].as_array().expect("sources array") {
        let seeded = source_repo
            .store(Source::create(NewSource {
                kind: SourceKind::Markdown,
                title: SourceTitle::new(note["title"].as_str().expect("title").to_owned())
                    .map_err(|error| format!("bad title: {error}"))?,
                content: SourceContent::new(note["content"].as_str().expect("content").to_owned())
                    .map_err(|error| format!("bad content: {error}"))?,
            }))
            .await?;
        match seeded {
            StoreSourceResult::Stored(source) => {
                source_db_id.insert(
                    note["id"].as_str().expect("id").to_owned(),
                    source.id().as_str().to_owned(),
                );
            }
            StoreSourceResult::Duplicate { existing_id, .. } => {
                source_db_id.insert(
                    note["id"].as_str().expect("id").to_owned(),
                    existing_id.as_str().to_owned(),
                );
            }
        }
    }

    let now = Utc::now();
    let scope = fixture_scope();
    let mut belief_db_id = BTreeMap::new();
    for (index, entry) in corpus["beliefs"]
        .as_array()
        .expect("beliefs array")
        .iter()
        .enumerate()
    {
        let at = now + chrono::Duration::milliseconds(index as i64);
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
        })?;
        belief.updated_at = at;
        if entry["state"].as_str() == Some("Superseded") {
            // Mirror what an actual supersession writes: state AND the stale
            // flag. The compiler keys omission reporting on `stale`
            // (epistemic_ops: omitted_stale_ids = candidates where belief.stale).
            belief.state = BeliefState::Superseded;
            belief.stale = true;
        }
        let stored = epistemic_repo.store_belief(belief).await?;
        belief_db_id.insert(
            entry["reference"].as_str().expect("reference").to_owned(),
            stored.id.to_string(),
        );
    }

    for item in corpus["memory_items"].as_array().expect("items array") {
        let kind: MemoryItemKind = serde_json::from_value(item["kind"].clone())
            .map_err(|error| format!("bad memory kind: {error}"))?;
        let source_id = item["source_id"]
            .as_str()
            .and_then(|raw| source_db_id.get(raw).cloned());
        service
            .remember_soft(lighting_service::epistemic_dto::MemoryItemRequest {
                kind,
                lesson_applicability: None,
                content: item["content"].as_str().expect("content").to_owned(),
                source_id,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some("shared:matthew-lucy".to_owned()),
                scope: None,
                visible_to_holders: Vec::new(),
                salience: item["salience"].as_f64().unwrap_or(0.5) as f32,
            })
            .await?;
    }

    // Bulk records: make the baseline-vs-envelope measurement non-micro. Bulk
    // text carries ONE query cue ("retrieval") so it ranks BELOW the labelled
    // two-cue beliefs under compile_select ordering, and bulk items avoid
    // open_loop so next_actions stays the labelled action only.
    let bulk = &corpus["bulk"];
    let bulk_beliefs = bulk["beliefs"].as_u64().unwrap_or(0) as usize;
    let seed_text = bulk["content_seed"].as_str().unwrap_or("retrieval");
    for index in 0..bulk_beliefs {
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
        })?;
        belief.updated_at = at;
        epistemic_repo.store_belief(belief).await?;
    }
    let bulk_items = bulk["items"].as_u64().unwrap_or(0) as usize;
    let bulk_kinds = [
        MemoryItemKind::Lesson,
        MemoryItemKind::Idea,
        MemoryItemKind::Fragment,
        MemoryItemKind::Quote,
    ];
    for index in 0..bulk_items {
        service
            .remember_soft(lighting_service::epistemic_dto::MemoryItemRequest {
                kind: bulk_kinds[index % bulk_kinds.len()],
                lesson_applicability: None,
                content: format!("{seed_text} follow-up {index}"),
                source_id: None,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some("shared:matthew-lucy".to_owned()),
                scope: None,
                visible_to_holders: Vec::new(),
                salience: 0.4,
            })
            .await?;
    }
    Ok((
        service,
        Seeded {
            source_db_id,
            belief_db_id,
        },
    ))
}

/// The candidate resume envelope. WHITELIST-CLOSED: exactly the five contract
/// fields, built from the compiler pack only. Because the key set is closed
/// and fixed at compile time here, no availability/status field can appear
/// even if a future record contained one — and this fixture proves the corpus
/// side too (asserted below).
fn resume_envelope(pack: &lighting_core::ContextPack) -> Value {
    let goal = pack
        .current_beliefs
        .iter()
        .find(|belief| belief.predicate_key == "goal")
        .map(|belief| belief.current_value.clone());
    // Ranked cap with honest disclosure: top entries plus a suppressed count,
    // so envelope size stays bounded while the baseline grows with the corpus.
    let verified_all: Vec<Value> = pack
        .current_beliefs
        .iter()
        .filter(|belief| belief.predicate_key != "goal")
        .map(|belief| {
            json!({
                "predicate": belief.predicate_key,
                "value": belief.current_value,
            })
        })
        .collect();
    let suppressed = verified_all.len().saturating_sub(VERIFIED_STATE_CAP);
    let verified_state = json!({
        "items": verified_all
            .into_iter()
            .take(VERIFIED_STATE_CAP)
            .collect::<Vec<_>>(),
        "suppressed": suppressed,
    });
    let next_actions: Vec<&str> = pack
        .soft_memories
        .iter()
        .filter(|item| item.kind == MemoryItemKind::OpenLoop)
        .map(|item| item.content.as_str())
        .collect();
    let mut sources: Vec<String> = pack
        .soft_memories
        .iter()
        .filter_map(|item| item.source_id.clone())
        .collect();
    sources.extend(pack.source_refs.iter().cloned());
    sources.sort();
    sources.dedup();
    let sections: Vec<Value> = pack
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
    let mut stale_ids = pack.omitted_stale_ids.clone();
    stale_ids.extend(pack.retrieval_trace.excluded_stale_ids.iter().cloned());
    stale_ids.sort();
    stale_ids.dedup();

    json!({
        "goal": goal,
        "verified_state": verified_state,
        "next_actions": next_actions,
        "provenance": { "sources": sources, "sections": sections },
        "stale": { "reported_ids": stale_ids },
    })
}

/// Debug builds of the embedded store need more than the default thread stack.
/// The gates run on an explicitly sized thread (the same convention as
/// `ew6_heldout_resumption`), so a green run does not depend on `RUST_MIN_STACK`.
/// This overflow reproduces on the pre-EW6 baseline `bb6d31a`, so it is a test
/// harness bound rather than a scoped-soft-memory regression.
#[test]
fn resume_envelope_is_whitelisted_complete_and_smaller_than_baseline()
-> Result<(), Box<dyn std::error::Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), String> {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => return Err(format!("runtime: {error}")),
            };
            runtime
                .block_on(run_resume_envelope_gates())
                .map_err(|error| error.to_string())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.into()),
        Err(_) => Err("ew6 resumption fixture thread panicked".into()),
    }
}

async fn run_resume_envelope_gates() -> Result<(), Box<dyn std::error::Error>> {
    let corpus: Value = serde_json::from_str(CORPUS)?;
    let expect = &corpus["expect"];
    let (service, seeded) = seed().await?;

    let pack = service
        .compile_context(request(corpus["query"].as_str().expect("query")))
        .await
        .map_err(|error| format!("compile failed: {error}"))?;

    // --- Gate 0: the scenario actually compiled (not an empty-pack pass).
    assert!(
        !pack.current_beliefs.is_empty(),
        "fixture beliefs must reach the current pack"
    );
    assert!(
        !pack.soft_memories.is_empty(),
        "fixture memory items must reach the pack's soft lane"
    );

    assert!(
        pack.current_beliefs.len() >= 40,
        "bulk must make the measurement non-micro: {} current beliefs",
        pack.current_beliefs.len()
    );

    // --- Gate 1: closed whitelist exactly equal to the contract field set.
    let envelope = resume_envelope(&pack);
    let mut observed: Vec<String> = envelope
        .as_object()
        .expect("envelope is an object")
        .keys()
        .cloned()
        .collect();
    observed.sort();
    let mut expected: Vec<String> = expect["whitelisted_fields"]
        .as_array()
        .expect("whitelist array")
        .iter()
        .map(|value| value.as_str().expect("field").to_owned())
        .collect();
    expected.sort();
    assert_eq!(
        observed, expected,
        "envelope keys must equal the contract whitelist exactly"
    );

    // --- Gate 2: no availability language in corpus OR envelope.
    let availability: Vec<String> = expect["availability_terms"]
        .as_array()
        .expect("terms array")
        .iter()
        .map(|value| value.as_str().expect("term").to_ascii_lowercase())
        .collect();
    // Scan only CONTENT fields: the expect block legitimately CONTAINS the
    // availability terms as labels, and scanning it would trip on itself.
    let mut corpus_blob = String::new();
    for key in ["sources", "beliefs", "memory_items"] {
        corpus_blob.push_str(&corpus[key].to_string().to_lowercase());
    }
    for term in &availability {
        assert!(
            !corpus_blob.contains(term),
            "corpus must not contain availability term {term}"
        );
        assert!(
            !envelope.to_string().to_ascii_lowercase().contains(term),
            "envelope must not contain availability term {term}"
        );
    }

    // --- Gate 3: goal, verified state, stale status.
    assert_eq!(
        envelope["goal"].as_str(),
        Some("finish the bounded retrieval slice with measured evidence"),
        "goal belief must surface as the compact goal"
    );
    let verified = envelope["verified_state"].to_string();
    for predicate in expect["verified_predicates"]
        .as_array()
        .expect("predicates")
    {
        assert!(
            verified.contains(predicate.as_str().expect("predicate")),
            "verified state must include {predicate}"
        );
    }
    let stale_pred = expect["stale_predicate"].as_str().expect("stale predicate");
    assert!(
        !verified.contains(stale_pred),
        "superseded predicate must never appear as verified state"
    );
    let stale_id = seeded
        .belief_db_id
        .get("b-stale-deadline")
        .expect("stale belief seeded");
    assert!(
        envelope["stale"]["reported_ids"]
            .as_array()
            .expect("stale ids")
            .iter()
            .any(|value| value.as_str() == Some(stale_id.as_str())),
        "the superseded belief id must be reported under stale status"
    );

    assert!(
        envelope["verified_state"]["suppressed"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "cap inactive: vs={:?} state={:?} current_beliefs={}",
        envelope["verified_state"]["suppressed"],
        envelope["verified_state"],
        pack.current_beliefs.len()
    );

    // --- Gate 4: next legitimate action + provenance handles.
    let next = envelope["next_actions"].to_string();
    assert!(
        next.contains(expect["next_marker"].as_str().expect("marker")),
        "next_actions must carry the labelled open loop verbatim"
    );
    let goal_source = seeded
        .source_db_id
        .get(expect["provenance_source"].as_str().expect("source"))
        .expect("source seeded");
    assert!(
        envelope["provenance"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .any(|value| value.as_str() == Some(goal_source.as_str())),
        "provenance must resolve the labelled source handle"
    );

    // --- Gate 5: measurement — envelope strictly smaller than baseline.
    // Baseline speaks the SERVICE'S unit: retrieval_trace.estimated_token_usage
    // is the compiler's own count of the rendered pack (chars/4, ceiling,
    // floor 1, header included). The envelope uses the identical formula on
    // its serialized text, so the two numbers are directly comparable.
    let service_count = pack.retrieval_trace.estimated_token_usage;
    let rendered_count = estimate_tokens(&pack.generated_context);
    let baseline_tokens = if service_count > 0 {
        service_count
    } else {
        rendered_count
    };
    assert!(
        baseline_tokens <= 4_000,
        "compiler count must respect the request token budget: {baseline_tokens}"
    );
    let envelope_tokens = estimate_tokens(&envelope.to_string());
    println!(
        "measure: baseline_tokens={baseline_tokens} envelope_tokens={envelope_tokens} saved={} ({}%) | verified_items={} suppressed={} next={} sections={} stale_ids={}",
        baseline_tokens.saturating_sub(envelope_tokens),
        100usize
            .checked_mul(baseline_tokens.saturating_sub(envelope_tokens))
            .and_then(|numerator| numerator.checked_div(baseline_tokens))
            .unwrap_or(0),
        envelope["verified_state"]["items"]
            .as_array()
            .map_or(0, |v| v.len()),
        envelope["verified_state"]["suppressed"]
            .as_u64()
            .unwrap_or(0),
        envelope["next_actions"].as_array().map_or(0, |v| v.len()),
        envelope["provenance"]["sections"]
            .as_array()
            .map_or(0, |v| v.len()),
        envelope["stale"]["reported_ids"]
            .as_array()
            .map_or(0, |v| v.len()),
    );
    assert!(
        envelope_tokens < baseline_tokens,
        "envelope must be strictly smaller than the baseline context \
         (baseline {baseline_tokens}, envelope {envelope_tokens})"
    );

    assert!(
        envelope_tokens * 10 <= baseline_tokens * 6,
        "on the bulk fixture the envelope must be at most 60% of the \
         baseline (baseline {baseline_tokens}, envelope {envelope_tokens})"
    );

    Ok(())
}
