//! LK-MIMO Phase E — door reopening (experiment, client-only).
//!
//! A rejected approach becomes a reconsideration CANDIDATE when the
//! condition it depended on has changed. Nothing here revives anything:
//! the mechanism only surfaces a bounded, provenance-bearing suggestion,
//! and silence is the correct answer whenever the premise still holds.
//!
//! Mechanism under test (deliberately cheap and deterministic, no model
//! call): a `RejectedPath` soft memory is linked to a premise belief when
//! the belief's predicate tokens appear in the rejected path's content
//! (shared lexical authority, `lighting_core::lexical::context_tokens`).
//! If that linked belief is no longer active (superseded or stale), the
//! pair becomes a reconsideration candidate naming BOTH the retired value
//! and the current one. An active premise, an unknown premise, or an
//! unlinked rejection all stay silent.
//!
//! Lives in the test as experiment evidence for later productisation —
//! production code is untouched, matching the envelope experiment
//! (`continuation_envelope_v2`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{Duration, Utc};
use lighting_core::{
    Belief, BeliefState, MemoryItem, MemoryItemKind, Stance, lexical::context_tokens,
};
use lighting_service::{
    EpistemicService,
    epistemic_dto::{
        ClaimRequest, ContextCompileRequest, PredicateDefinitionRequest, ReconcileClaimRequest,
    },
};
use lighting_store_surreal::{StoreConfig, SurrealEpistemicRepository, SurrealStore};
use uuid::Uuid;

/// Presentation bound: at most this many reconsideration candidates per
/// pack, with the overflow disclosed rather than dropped.
const MAX_CANDIDATES: usize = 4;

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "door_reopening".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-door-reopening-{}",
        Uuid::new_v4().simple()
    ))
}

async fn service() -> Result<EpistemicService, Box<dyn std::error::Error>> {
    let path = test_path();
    let store = SurrealStore::connect(&embedded_config(path)).await?;
    store.initialise_schema().await?;
    let repository = SurrealEpistemicRepository::new(store);
    repository.migrate().await?;
    let service = EpistemicService::new(Arc::new(repository.clone()));
    for key in ["deadline", PREDICATE] {
        service
            .create_predicate_definition(PredicateDefinitionRequest {
                key: key.to_owned(),
                aliases: Vec::new(),
                value_type: "text".to_owned(),
                allowed_dimensions: vec!["os".to_owned()],
                description: "door-reopening fixture predicate".to_owned(),
                status: lighting_core::PredicateDefinitionStatus::Active,
                actor_id: "lucy".to_owned(),
            })
            .await?;
    }
    Ok(service)
}

const PREDICATE: &str = "preferred_editor";

fn claim_request(
    subject: &str,
    predicate: &str,
    value: &str,
    known_at: chrono::DateTime<Utc>,
) -> ClaimRequest {
    ClaimRequest {
        subject_key: subject.to_owned(),
        value: value.to_owned(),
        source_id: Some("source:door-reopening".to_owned()),
        episode_id: Some("episode:door-reopening".to_owned()),
        evidence_span: None,
        predicate_key: Some(predicate.to_owned()),
        predicate_candidate: None,
        predicate_status: None,
        scope: BTreeMap::from([(String::from("os"), String::from("Mac"))]),
        polarity: true,
        originator_actor_id: "matthew".to_owned(),
        speaker_actor_id: "matthew".to_owned(),
        transmitter_actor_id: None,
        holder_actor_id: Some("matthew".to_owned()),
        stance: Some(Stance::Endorsing),
        framing_path: Vec::new(),
        confidence: 0.95,
        known_at: Some(known_at),
        valid_from: Some(known_at),
        valid_to: None,
        extractor: "test".to_owned(),
        extractor_version: "1".to_owned(),
    }
}

async fn create_belief(
    service: &EpistemicService,
    subject: &str,
    predicate: &str,
    value: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let claim = service
        .capture_claim(claim_request(
            subject,
            predicate,
            value,
            Utc::now() - Duration::minutes(10),
        ))
        .await?;
    service
        .reconcile_claim(
            claim.id.as_str(),
            ReconcileClaimRequest {
                independent_evidence: false,
            },
        )
        .await?;
    Ok(())
}

async fn supersede_belief(
    service: &EpistemicService,
    subject: &str,
    predicate: &str,
    new_value: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let claim = service
        .capture_claim(claim_request(
            subject,
            predicate,
            new_value,
            Utc::now() - Duration::minutes(5),
        ))
        .await?;
    let result = service
        .reconcile_claim(
            claim.id.as_str(),
            ReconcileClaimRequest {
                independent_evidence: false,
            },
        )
        .await?;
    assert_eq!(
        result.decision.action,
        lighting_core::ReconciliationAction::Supersede,
        "direct holder evidence must supersede: {}",
        result.decision.reason
    );
    Ok(())
}

async fn remember_rejected(
    service: &EpistemicService,
    content: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    service
        .remember_soft(lighting_service::epistemic_dto::MemoryItemRequest {
            kind: MemoryItemKind::RejectedPath,
            content: content.to_owned(),
            source_id: None,
            episode_id: None,
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some("shared:matthew-lucy".to_owned()),
            scope: None,
            visible_to_holders: Vec::new(),
            salience: 0.7,
            lesson_applicability: None,
        })
        .await?;
    Ok(())
}

fn compile_request(query: &str) -> ContextCompileRequest {
    ContextCompileRequest {
        query: query.to_owned(),
        actor: Some("door-reopening".to_owned()),
        project_hints: Vec::new(),
        scope: BTreeMap::from([(String::from("os"), String::from("Mac"))]),
        intent: None,
        item_budget: 32,
        token_budget: 4_096,
        task_context: None,
    }
}

/// The mechanism: link rejected paths to premise beliefs by predicate-token
/// overlap, and reopen only when the premise is no longer active. Returns
/// bounded candidates plus the number the cap suppressed.
fn reconsideration_candidates(
    rejected: &[MemoryItem],
    all_beliefs: &[Belief],
) -> (Vec<String>, usize) {
    let mut candidates = Vec::new();
    for item in rejected {
        let content_tokens = context_tokens(&item.content);
        for belief in all_beliefs {
            if belief.state == BeliefState::Active && !belief.stale {
                continue;
            }
            let premise_tokens = context_tokens(&belief.predicate_key);
            let linked = premise_tokens
                .iter()
                .any(|token| content_tokens.contains(token));
            if !linked {
                continue;
            }
            // The current value: an active successor on the same key, when
            // one exists, so the candidate shows where the world moved to.
            let successor = all_beliefs.iter().find(|other| {
                other.state == BeliefState::Active
                    && !other.stale
                    && other.predicate_key == belief.predicate_key
                    && other.subject_key == belief.subject_key
                    && other.current_value != belief.current_value
            });
            let now = successor
                .map(|belief| belief.current_value.as_str())
                .unwrap_or("(no active successor)");
            candidates.push(format!(
                "reconsider \"{}\" - premise {} retired (was \"{}\"), now {} [belief {}]",
                item.content, belief.predicate_key, belief.current_value, now, belief.id
            ));
        }
    }
    let suppressed = candidates.len().saturating_sub(MAX_CANDIDATES);
    candidates.truncate(MAX_CANDIDATES);
    (candidates, suppressed)
}

async fn compile_and_collect(
    service: &EpistemicService,
) -> Result<(Vec<String>, usize), Box<dyn std::error::Error>> {
    let pack = service
        .compile_context(compile_request("retrieval handover deadline"))
        .await?;
    let rejected: Vec<MemoryItem> = pack
        .soft_memories
        .iter()
        .filter(|item| item.kind == MemoryItemKind::RejectedPath)
        .cloned()
        .collect();
    let all_beliefs = service.list_beliefs(true).await?;
    Ok(reconsideration_candidates(&rejected, &all_beliefs))
}

/// Changed premise: the deadline belief was superseded, so the rejected
/// handover reopens as a candidate naming the retired AND current values.
#[tokio::test]
async fn changed_premise_reopens_the_rejected_path() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    create_belief(&service, "release", "deadline", "november ship date").await?;
    supersede_belief(&service, "release", "deadline", "december ship date").await?;
    remember_rejected(
        &service,
        "rejected path: full-context handover while deadline said november",
    )
    .await?;

    let (candidates, suppressed) = compile_and_collect(&service).await?;

    assert_eq!(suppressed, 0, "one candidate, nothing suppressed");
    assert_eq!(candidates.len(), 1, "exactly one candidate: {candidates:?}");
    let candidate = &candidates[0];
    assert!(
        candidate.starts_with("reconsider \"rejected path: full-context handover"),
        "candidate quotes the rejection: {candidate}"
    );
    assert!(
        candidate.contains("november ship date"),
        "the RETIRED value is named: {candidate}"
    );
    assert!(
        candidate.contains("december ship date"),
        "the CURRENT value is named: {candidate}"
    );
    assert!(
        candidate.contains("premise deadline retired"),
        "the premise is named: {candidate}"
    );
    Ok(())
}

/// Stable premise: the deadline belief still holds, so nothing reopens.
/// Silence is the correct answer — no speculative suggestions.
#[tokio::test]
async fn stable_premise_stays_silent() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    create_belief(&service, "release", "deadline", "november ship date").await?;
    remember_rejected(
        &service,
        "rejected path: full-context handover while deadline said november",
    )
    .await?;

    let (candidates, suppressed) = compile_and_collect(&service).await?;

    assert!(
        candidates.is_empty(),
        "an active premise must not reopen anything: {candidates:?}"
    );
    assert_eq!(suppressed, 0);
    Ok(())
}

/// Unknown premise: the rejection mentions a condition no belief speaks to.
/// No link, no candidate — the door stays shut rather than guessing.
#[tokio::test]
async fn unknown_premise_stays_silent() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    create_belief(&service, "release", "deadline", "november ship date").await?;
    remember_rejected(
        &service,
        "rejected path: full-context handover under moonlight",
    )
    .await?;

    let (candidates, suppressed) = compile_and_collect(&service).await?;

    assert!(
        candidates.is_empty(),
        "an unlinked rejection must stay silent: {candidates:?}"
    );
    assert_eq!(suppressed, 0);
    Ok(())
}

/// Bound: many reopened rejections render at most MAX_CANDIDATES and the
/// overflow is disclosed, never silently dropped.
#[tokio::test]
async fn candidate_count_is_bounded_and_disclosed() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    create_belief(&service, "release", "deadline", "november ship date").await?;
    supersede_belief(&service, "release", "deadline", "december ship date").await?;
    for index in 0..6 {
        remember_rejected(
            &service,
            &format!("rejected path {index}: full-context handover while deadline said november"),
        )
        .await?;
    }

    let (candidates, suppressed) = compile_and_collect(&service).await?;

    assert_eq!(
        candidates.len(),
        MAX_CANDIDATES,
        "presentation bound holds: {:?}",
        candidates.len()
    );
    assert_eq!(
        suppressed,
        6 - MAX_CANDIDATES,
        "the overflow count is exact: {suppressed}"
    );
    Ok(())
}
