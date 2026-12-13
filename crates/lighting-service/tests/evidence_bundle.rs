//! LK-MIMO Phase D rung 3: dependency-aware evidence bundles.
//!
//! Three questions:
//!   1. does a selected belief render its supporting claim - value and
//!      provenance - directly beneath the belief line, with trace and lane
//!      disclosure?
//!   2. does the per-belief bound hold, with the overflow disclosed as a
//!      "+N" note rather than silently dropped?
//!   3. does the pack-wide bound hold, with an exact trailing disclosure of
//!      how many supporting claims stayed hidden?
//!
//! The public capture path collapses identical values onto one claim
//! (dedupe_key = subject|predicate|scope|value), so an active belief never
//! carries more than a couple of supporting claims through the API. The
//! bound tests therefore inject claims and a belief directly through the
//! repository - the store is the authority, and the bound is a mechanism of
//! the compiler, not of the capture path.
//!
//! Embedded SurrealKV only. No production contact, no network, no private
//! data: synthetic records over a synthetic predicate.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use chrono::{Duration, Utc};
use lighting_core::{
    Belief, Claim, EpistemicRepository, NewBelief, NewClaim, PredicateStatus, Stance, TrustClass,
};
use lighting_service::{
    EpistemicService,
    epistemic_dto::{
        ClaimRequest, ContextCompileRequest, PredicateDefinitionRequest, ReconcileClaimRequest,
    },
};
use lighting_store_surreal::{StoreConfig, SurrealEpistemicRepository, SurrealStore};
use uuid::Uuid;

const PREDICATE: &str = "preferred_editor";

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "evidence_bundle".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-evidence-bundle-{}",
        Uuid::new_v4().simple()
    ))
}

async fn service_with_repository()
-> Result<(EpistemicService, SurrealEpistemicRepository), Box<dyn std::error::Error>> {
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
    Ok((service, repository))
}

fn claim_request(value: &str, known_at: chrono::DateTime<Utc>) -> ClaimRequest {
    ClaimRequest {
        subject_key: "matthew".to_owned(),
        value: value.to_owned(),
        source_id: Some("source:editor-preference".to_owned()),
        episode_id: Some("episode:editor-preference".to_owned()),
        evidence_span: None,
        predicate_key: Some(PREDICATE.to_owned()),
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

/// Store `count` distinct-value claims and one belief whose lineage names
/// them all. Distinct values keep every dedupe_key unique; distinct subjects
/// keep the injected beliefs from contradicting each other under rung 2.
async fn inject_belief(
    repository: &SurrealEpistemicRepository,
    subject: &str,
    values: &[String],
) -> Result<Belief, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let mut claim_ids = Vec::new();
    for value in values {
        let claim = Claim::new(NewClaim {
            episode_id: Some("episode:bundle".to_owned()),
            source_id: Some("source:bundle".to_owned()),
            evidence_span: Some((0, value.len())),
            subject_key: subject.to_owned(),
            predicate_key: Some(PREDICATE.to_owned()),
            predicate_candidate: None,
            predicate_status: PredicateStatus::Resolved,
            value: value.clone(),
            scope: BTreeMap::from([(String::from("os"), String::from("Mac"))]),
            polarity: true,
            originator_actor_id: "matthew".to_owned(),
            speaker_actor_id: "matthew".to_owned(),
            transmitter_actor_id: None,
            holder_actor_id: Some("matthew".to_owned()),
            stance: Stance::Endorsing,
            framing_path: Vec::new(),
            confidence: 0.95,
            known_at: now,
            valid_from: Some(now),
            valid_to: None,
            extractor: "bundle-fixture".to_owned(),
            extractor_version: "1".to_owned(),
            created_at: now,
        })
        .map_err(|error| format!("claim fixture invalid: {error}"))?;
        let stored = repository.store_claim(claim).await?;
        claim_ids.push(stored.id.to_string());
    }
    let mut belief = Belief::new(NewBelief {
        holder_key: "matthew".to_owned(),
        subject_key: subject.to_owned(),
        predicate_key: PREDICATE.to_owned(),
        current_value: values[0].clone(),
        scope: BTreeMap::from([(String::from("os"), String::from("Mac"))]),
        confidence: 0.9,
        trust_class: TrustClass::Direct,
        known_from: now,
        valid_from: None,
        created_at: now,
    })
    .map_err(|error| format!("belief fixture invalid: {error}"))?;
    belief.lineage.supporting_claim_ids = claim_ids;
    let stored = repository.store_belief(belief).await?;
    Ok(stored)
}

fn evidence_line_count(rendered: &str) -> usize {
    rendered.matches("  - evidence claim ").count()
}

/// Happy path through the public capture API: one Create claim, one belief,
/// and the pack renders the evidence directly beneath the belief with full
/// provenance plus trace and lane disclosure.
#[tokio::test]
async fn selected_belief_renders_its_supporting_claim() -> Result<(), Box<dyn std::error::Error>> {
    let (service, _repository) = service_with_repository().await?;
    let claim = service
        .capture_claim(claim_request("Zed", Utc::now() - Duration::minutes(5)))
        .await?;
    service
        .reconcile_claim(
            claim.id.as_str(),
            ReconcileClaimRequest {
                independent_evidence: false,
            },
        )
        .await?;

    let pack = service
        .compile_context(compile_request("preferred editor zed"))
        .await?;

    let rendered = &pack.generated_context;
    let belief_line = rendered
        .lines()
        .find(|line| line.starts_with("- [belief "))
        .expect("a belief is selected");
    let evidence = rendered
        .lines()
        .find(|line| line.starts_with("  - evidence claim "))
        .expect("the supporting claim renders beneath the belief");
    // The bundle is adjacent: the evidence line directly follows its belief.
    let belief_index = rendered.find(belief_line).expect("belief line located");
    let evidence_index = rendered.find(evidence).expect("evidence line located");
    assert!(
        evidence_index > belief_index,
        "evidence must render after its belief"
    );
    assert!(
        evidence.contains(claim.id.as_str()),
        "evidence line carries the claim id: {evidence}"
    );
    assert!(evidence.contains("Zed"), "evidence line carries the value");
    assert!(
        evidence.contains("from matthew"),
        "evidence line carries provenance: {evidence}"
    );
    assert!(
        pack.retrieval_trace
            .lanes
            .iter()
            .any(|lane| lane == "evidence-bundle"),
        "evidence lane not disclosed: {:?}",
        pack.retrieval_trace.lanes
    );
    let belief_id = belief_line
        .split_whitespace()
        .nth(2)
        .expect("belief id is the third field")
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let reasons = pack
        .retrieval_trace
        .candidate_reasons
        .get(&belief_id)
        .expect("selected belief carries reasons");
    assert!(
        reasons
            .iter()
            .any(|reason| reason == "supporting-evidence:1"),
        "evidence tag missing from trace: {reasons:?}"
    );
    Ok(())
}

/// Per-belief bound: six supporting claims render three lines plus a "+N"
/// note - the overflow is disclosed, never silent.
#[tokio::test]
async fn per_belief_bound_discloses_overflow() -> Result<(), Box<dyn std::error::Error>> {
    let (service, repository) = service_with_repository().await?;
    let values: Vec<String> = (0..6).map(|index| format!("Zed-{index}")).collect();
    let belief = inject_belief(&repository, "bundle-per-belief", &values).await?;

    let pack = service
        .compile_context(compile_request("preferred editor"))
        .await?;

    let rendered = &pack.generated_context;
    let belief_block = rendered
        .split(&format!("- [belief {}]", belief.id))
        .nth(1)
        .expect("injected belief is selected")
        .split("\n- [belief")
        .next()
        .expect("belief block");
    let claim_lines = belief_block
        .lines()
        .filter(|line| line.starts_with("  - evidence claim "))
        .count();
    assert_eq!(claim_lines, 3, "per-belief bound of 3:\n{belief_block}");
    assert!(
        belief_block.contains("(+3 further supporting claims not shown)"),
        "overflow must be disclosed:\n{belief_block}"
    );
    assert!(
        !rendered.contains("Evidence bound reached"),
        "pack-wide bound is untouched by a per-belief overflow"
    );
    Ok(())
}

/// Pack-wide bound: nine beliefs with three claims each offer 27 lines; the
/// pack renders exactly 24 and the trailing disclosure names the 3 hidden.
#[tokio::test]
async fn pack_wide_bound_discloses_exact_hidden_count() -> Result<(), Box<dyn std::error::Error>> {
    let (service, repository) = service_with_repository().await?;
    for index in 0..9 {
        let values: Vec<String> = (0..3).map(|c| format!("V-{index}-{c}")).collect();
        inject_belief(&repository, &format!("bundle-wide-{index}"), &values).await?;
    }

    let pack = service
        .compile_context(compile_request("preferred editor"))
        .await?;

    let rendered = &pack.generated_context;
    let rendered_lines = evidence_line_count(rendered);
    assert_eq!(
        rendered_lines, 24,
        "pack-wide bound of 24 rendered evidence lines:\n{rendered}"
    );
    assert!(
        rendered.contains("Evidence bound reached: 3 supporting claims not shown."),
        "hidden count must be exact and disclosed:\n{rendered}"
    );
    assert!(
        pack.retrieval_trace
            .lanes
            .iter()
            .any(|lane| lane == "evidence-bundle"),
        "evidence lane disclosed even when cut"
    );
    Ok(())
}
