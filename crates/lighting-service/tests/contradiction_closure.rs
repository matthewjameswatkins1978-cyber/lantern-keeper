//! LK-MIMO Phase D rung 2: contradiction closure over context compilation.
//!
//! Four questions, answered with negatives as well as positives:
//!   1. does a selected belief disclose its author-declared contradictory
//!      claims (lineage closure) in the rendered pack and the trace?
//!   2. does an active sibling holding a different value on the same
//!      canonical key surface as a value conflict - and a different scope
//!      never surface as one?
//!   3. does a disputed sibling on the same key surface as disputed?
//!   4. does a clean pack pay zero attention cost, and is the closure bound
//!      disclosed rather than silently applied?
//!
//! Embedded SurrealKV only. No production contact, no network, no private
//! data: synthetic claims over a synthetic predicate.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use chrono::{Duration, Utc};
use lighting_core::Stance;
use lighting_service::{
    EpistemicService,
    epistemic_dto::{
        ClaimRequest, ContextCompileRequest, PredicateDefinitionRequest, ReconcileClaimRequest,
    },
};
use lighting_store_surreal::{StoreConfig, SurrealEpistemicRepository, SurrealStore};
use uuid::Uuid;

const PREDICATE: &str = "preferred_editor";
const SUBJECT: &str = "matthew";

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "contradiction_closure".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-contradiction-closure-{}",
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
    service
        .create_predicate_definition(PredicateDefinitionRequest {
            key: PREDICATE.to_owned(),
            aliases: vec!["editor".to_owned()],
            value_type: "text".to_owned(),
            allowed_dimensions: vec!["os".to_owned()],
            description: "Matthew's preferred editor".to_owned(),
            status: lighting_core::PredicateDefinitionStatus::Active,
            actor_id: "lucy".to_owned(),
        })
        .await?;
    Ok(service)
}

#[allow(clippy::too_many_arguments)]
fn claim_request(
    holder: &str,
    originator: &str,
    speaker: &str,
    value: &str,
    os: &str,
    polarity: bool,
    known_at: chrono::DateTime<Utc>,
) -> ClaimRequest {
    ClaimRequest {
        subject_key: SUBJECT.to_owned(),
        value: value.to_owned(),
        source_id: Some("source:editor-preference".to_owned()),
        episode_id: Some("episode:editor-preference".to_owned()),
        evidence_span: None,
        predicate_key: Some(PREDICATE.to_owned()),
        predicate_candidate: None,
        predicate_status: None,
        scope: BTreeMap::from([(String::from("os"), os.to_owned())]),
        polarity,
        originator_actor_id: originator.to_owned(),
        speaker_actor_id: speaker.to_owned(),
        transmitter_actor_id: None,
        holder_actor_id: Some(holder.to_owned()),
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

async fn capture_and_reconcile(
    service: &EpistemicService,
    request: ClaimRequest,
) -> Result<lighting_core::Claim, Box<dyn std::error::Error>> {
    let claim = service.capture_claim(request).await?;
    service
        .reconcile_claim(
            claim.id.as_str(),
            ReconcileClaimRequest {
                independent_evidence: false,
            },
        )
        .await?;
    Ok(claim)
}

fn compile_request(query: &str) -> ContextCompileRequest {
    ContextCompileRequest {
        query: query.to_owned(),
        actor: None,
        project_hints: Vec::new(),
        scope: BTreeMap::from([(String::from("os"), String::from("Mac"))]),
        intent: None,
        item_budget: 32,
        token_budget: 4_096,
        task_context: None,
    }
}

/// Lineage closure: a transmitted claim with a different value contradicts
/// the active belief (no direct holder authority -> Contradict, not
/// Supersede), and the pack must disclose that contradiction with provenance.
#[tokio::test]
async fn lineage_contradiction_is_disclosed_in_pack_and_trace()
-> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    let direct = capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    let contradicting = capture_and_reconcile(
        &service,
        claim_request(
            "matthew",
            "lucy",
            "lucy",
            "Cursor",
            "Mac",
            true,
            base + Duration::minutes(1),
        ),
    )
    .await?;

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        rendered.contains("## Contradictions & conflicts"),
        "closure section missing:\n{rendered}"
    );
    assert!(
        rendered.contains("lineage-contradiction"),
        "lineage kind missing:\n{rendered}"
    );
    assert!(
        rendered.contains(contradicting.id.as_str()),
        "contradicting claim id missing:\n{rendered}"
    );
    assert!(rendered.contains("Cursor"), "contradicting value missing");
    assert!(
        pack.retrieval_trace
            .lanes
            .iter()
            .any(|lane| lane == "contradiction-closure"),
        "closure lane not disclosed: {:?}",
        pack.retrieval_trace.lanes
    );
    let belief_id = pack
        .current_beliefs
        .first()
        .map(|belief| belief.id.to_string())
        .expect("the direct belief is selected as current context");
    let reasons = pack
        .retrieval_trace
        .candidate_reasons
        .get(&belief_id)
        .expect("selected belief carries reasons");
    assert!(
        reasons
            .iter()
            .any(|reason| reason == &format!("lineage-contradiction:{}", contradicting.id)),
        "lineage tag missing from trace: {reasons:?}"
    );
    // The belief itself remains active: closure discloses, it does not mutate.
    let belief = service.get_belief(&belief_id).await?;
    assert!(
        belief
            .lineage
            .contradictory_claim_ids
            .iter()
            .any(|id| id == direct.id.as_str() || id == contradicting.id.as_str()),
        "lineage should hold the contradicting claim"
    );
    Ok(())
}

/// Value conflict: two active beliefs on the same canonical key with
/// different values must be disclosed to the reader of the selected one.
#[tokio::test]
async fn cross_holder_value_conflict_is_disclosed() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    capture_and_reconcile(
        &service,
        claim_request(
            "lucy",
            "lucy",
            "lucy",
            "Cursor",
            "Mac",
            true,
            base + Duration::minutes(1),
        ),
    )
    .await?;

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        rendered.contains("## Contradictions & conflicts"),
        "closure section missing:\n{rendered}"
    );
    assert!(
        rendered.contains("value-conflict"),
        "value-conflict kind missing:\n{rendered}"
    );
    let other_belief = service
        .list_beliefs(true)
        .await?
        .into_iter()
        .find(|belief| belief.holder_key == "lucy")
        .expect("lucy belief exists");
    assert!(
        rendered.contains(other_belief.id.as_str()),
        "conflicting belief id missing:\n{rendered}"
    );
    assert!(
        pack.retrieval_trace
            .lanes
            .iter()
            .any(|lane| lane == "contradiction-closure"),
        "closure lane not disclosed"
    );
    Ok(())
}

/// Disputed sibling: a rejecting claim disputes lucy's belief; matthew's
/// active belief on the same key must surface it as disputed, not hide it.
#[tokio::test]
async fn disputed_sibling_is_disclosed() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    capture_and_reconcile(
        &service,
        claim_request(
            "lucy",
            "lucy",
            "lucy",
            "Cursor",
            "Mac",
            true,
            base + Duration::minutes(1),
        ),
    )
    .await?;
    capture_and_reconcile(
        &service,
        claim_request(
            "lucy",
            "lucy",
            "lucy",
            "Vim",
            "Mac",
            false,
            base + Duration::minutes(2),
        ),
    )
    .await?;

    let disputed = service
        .list_beliefs(true)
        .await?
        .into_iter()
        .find(|belief| belief.holder_key == "lucy")
        .expect("lucy belief exists");
    assert_eq!(
        disputed.state,
        lighting_core::BeliefState::Disputed,
        "the rejecting claim must dispute lucy's belief"
    );

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        rendered.contains("disputed-sibling"),
        "disputed-sibling kind missing:\n{rendered}"
    );
    assert!(
        rendered.contains(disputed.id.as_str()),
        "disputed belief id missing:\n{rendered}"
    );
    Ok(())
}

/// Zero attention cost on a clean corpus: no section, no lane, no tags.
#[tokio::test]
async fn clean_pack_pays_no_closure_cost() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    capture_and_reconcile(
        &service,
        claim_request(
            "matthew",
            "matthew",
            "matthew",
            "Zed",
            "Mac",
            true,
            Utc::now() - Duration::minutes(5),
        ),
    )
    .await?;

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        !rendered.contains("## Contradictions & conflicts"),
        "clean pack must not render a closure section:\n{rendered}"
    );
    assert!(
        !pack
            .retrieval_trace
            .lanes
            .iter()
            .any(|lane| lane == "contradiction-closure"),
        "clean pack must not claim the closure lane: {:?}",
        pack.retrieval_trace.lanes
    );
    for reasons in pack.retrieval_trace.candidate_reasons.values() {
        for reason in reasons {
            assert!(
                !reason.starts_with("lineage-contradiction:")
                    && !reason.starts_with("value-conflict:")
                    && !reason.starts_with("disputed-sibling:"),
                "clean pack must not carry closure tags: {reason}"
            );
        }
    }
    Ok(())
}

/// The presentation bound holds and the omission is disclosed, never silent.
#[tokio::test]
async fn closure_is_bounded_and_omission_is_disclosed() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    for index in 0..10 {
        let holder = format!("agent-{index}");
        capture_and_reconcile(
            &service,
            claim_request(
                &holder,
                &holder,
                &holder,
                &format!("Value-{index}"),
                "Mac",
                true,
                base + Duration::minutes(1 + index as i64),
            ),
        )
        .await?;
    }

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    let section = rendered
        .split("## Contradictions & conflicts\n")
        .nth(1)
        .expect("closure section present")
        .split("\n## ")
        .next()
        .expect("section body");
    let closure_lines = section
        .lines()
        .filter(|line| line.starts_with("- [belief "))
        .count();
    assert!(
        closure_lines <= 8,
        "closure exceeded its presentation bound: {closure_lines}\n{section}"
    );
    assert!(
        section.contains("further entries omitted (bound 8)"),
        "omission must be disclosed:\n{section}"
    );
    Ok(())
}

/// Conditional knowledge: the same key under a different scope is not a
/// conflict - different conditions may legitimately hold different values.
#[tokio::test]
async fn different_scope_is_not_a_conflict() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    capture_and_reconcile(
        &service,
        claim_request(
            "lucy",
            "lucy",
            "lucy",
            "Cursor",
            "Linux",
            true,
            base + Duration::minutes(1),
        ),
    )
    .await?;

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        !rendered.contains("value-conflict"),
        "different scopes must not conflict:\n{rendered}"
    );
    assert!(
        !rendered.contains("## Contradictions & conflicts"),
        "no closure section for scope-separated values:\n{rendered}"
    );
    Ok(())
}

/// The scoped compile path shares compile_select, so closure must survive
/// its bounded fetches (scoped candidate limit + hydrated lineage claims).
#[tokio::test]
async fn scoped_compile_discloses_closure() -> Result<(), Box<dyn std::error::Error>> {
    let service = service().await?;
    let base = Utc::now() - Duration::minutes(5);
    capture_and_reconcile(
        &service,
        claim_request("matthew", "matthew", "matthew", "Zed", "Mac", true, base),
    )
    .await?;
    let contradicting = capture_and_reconcile(
        &service,
        claim_request(
            "matthew",
            "lucy",
            "lucy",
            "Cursor",
            "Mac",
            true,
            base + Duration::minutes(1),
        ),
    )
    .await?;

    let pack = service
        .compile_context_scoped(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    assert!(
        rendered.contains("## Contradictions & conflicts"),
        "scoped pack must disclose closure:\n{rendered}"
    );
    assert!(
        rendered.contains(contradicting.id.as_str()),
        "scoped pack must carry the contradicting claim id:\n{rendered}"
    );
    Ok(())
}
