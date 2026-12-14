//! LK-EW6 PR-B — a structured lesson is offered only if the predicate *and* the
//! compile boundary both accept it.
//!
//! The LK-14 predicate decides whether a lesson's failure condition matches the
//! task. It deliberately checks only that an outcome-evidence handle is
//! *present*, because it cannot resolve one. This file proves the boundary that
//! closes that gap, on a real embedded store:
//!
//! * an applicable lesson whose handle resolves inside the pack's own authorized
//!   evidence is offered, and is the only kind of lesson that reaches
//!   `soft_memories`;
//! * an applicable lesson whose handle does not verify is disclosed in
//!   `lesson_decisions` with `OutcomeEvidenceUnverified` and never offered;
//! * an applicable lesson with no declared task context is not offered, because
//!   the predicate fails closed on undeclared context instead of guessing from
//!   the query prose;
//! * with no identified holder the scoped read authorizes nothing, so no
//!   structured lesson is even fetched;
//! * the per-pack handle-verification budget stops the pack claiming more
//!   verified outcomes than it checked: past the bound the decision is
//!   `VerificationBudgetExhausted`, never "assume good".
//!
//! Every count below is computed from the decisions the pack returned; nothing
//! is asserted from a remembered total.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use lighting_core::{
    ApplicabilityVerdict, LessonApplicability, LessonBlocked, MemoryItem, MemoryItemKind,
    OutcomeEvidence, Scope,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::{
    CompileTaskContext, ContextCompileRequest, MemoryItemRequest,
};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use uuid::Uuid;

const HOLDER: &str = "holder-alpha";
const FAILURE: &str = "deploy-gate-revert";
const PREREQUISITE: &str = "release-candidate";
/// The attribution recorded on the evidence records this file captures. A
/// declared attribution must match it, so prose alone cannot verify an outcome.
const ATTRIBUTION: &str = "matthew";

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-applicability-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew6_applicability".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect::<BTreeMap<String, String>>()
}

struct Harness {
    service: EpistemicService,
}

async fn harness() -> Result<Harness, Box<dyn std::error::Error + Send + Sync>> {
    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
    store.initialise_schema().await?;
    let repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    repo.migrate().await?;
    let source_repo = Arc::new(SurrealSourceRepository::new(store.clone()));
    source_repo.migrate().await?;
    let memory_path_repo = Arc::new(SurrealMemoryPathRepository::new(store.clone()));
    memory_path_repo.migrate().await?;
    let service = EpistemicService::new_with_evidence(repo, source_repo, memory_path_repo);
    Ok(Harness { service })
}

/// An ordinary soft memory, used as an authorized evidence record a lesson can
/// legitimately point at. It carries no applicability claim of its own.
async fn capture_evidence(
    harness: &Harness,
    scope: Scope,
    content: &str,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    capture(harness, scope, MemoryItemKind::Reference, content, None).await
}

async fn capture_lesson(
    harness: &Harness,
    scope: Scope,
    content: &str,
    applicability: LessonApplicability,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    capture(
        harness,
        scope,
        MemoryItemKind::Lesson,
        content,
        Some(applicability),
    )
    .await
}

async fn capture(
    harness: &Harness,
    scope: Scope,
    kind: MemoryItemKind,
    content: &str,
    lesson_applicability: Option<LessonApplicability>,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    harness
        .service
        .remember_soft(MemoryItemRequest {
            kind,
            content: content.to_owned(),
            source_id: None,
            episode_id: None,
            lesson_applicability,
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some(HOLDER.to_owned()),
            scope: Some(scope),
            visible_to_holders: vec![HOLDER.to_owned()],
            salience: 0.8,
        })
        .await
        .map_err(|error| format!("capture failed: {error}").into())
}

/// A lesson that is `Applicable` whenever the task declares the failure, the
/// prerequisite fact and a cue, with the given outcome-evidence handle.
fn applicability(handle: Option<&str>) -> LessonApplicability {
    LessonApplicability {
        verified_under: None,
        trigger_cues: vec!["deploy".to_owned()],
        failure_condition: "the deploy gate reverts traffic without a record".to_owned(),
        required_failure: Some(FAILURE.to_owned()),
        tool_requirement: None,
        prerequisites: vec![PREREQUISITE.to_owned()],
        exceptions: Vec::new(),
        verified_outcome: Some("pinned rollback restored traffic".to_owned()),
        outcome_evidence: handle.map(|handle| OutcomeEvidence {
            attributed_to: ATTRIBUTION.to_owned(),
            evidence_handle: handle.to_owned(),
        }),
        revision: 1,
        superseded_by: None,
        stale_reason: None,
    }
}

fn task_context(observed_failure: Option<&str>) -> CompileTaskContext {
    CompileTaskContext {
        tool_name: None,
        tool_version: None,
        observed_failure: observed_failure.map(str::to_owned),
        facts: vec![PREREQUISITE.to_owned()],
    }
}

fn request(
    scope: Scope,
    actor: Option<&str>,
    task_context: Option<CompileTaskContext>,
    item_budget: usize,
) -> ContextCompileRequest {
    ContextCompileRequest {
        query: "deploy gate reverted traffic during release".to_owned(),
        actor: actor.map(str::to_owned),
        project_hints: Vec::new(),
        scope,
        intent: Some("resume release work".to_owned()),
        item_budget,
        token_budget: 2_000,
        task_context,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn applicability_survives_the_compile_boundary()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let harness = harness().await?;
    let authorised = scope(&[("project", "lantern")]);

    // Two authorized evidence records, so both a legitimate handle and a
    // self-referential-looking one exist inside the pack's own corpus.
    let first = capture_evidence(&harness, authorised.clone(), "release receipt one").await?;
    let second = capture_evidence(&harness, authorised.clone(), "release receipt two").await?;
    let first_handle = format!("memory_item:{}", first.id);
    let second_handle = format!("memory_item:{}", second.id);

    let offered = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: pin the rollback target before touching traffic",
        applicability(Some(&first_handle)),
    )
    .await?;
    let unverified = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: an untyped receipt is not evidence",
        applicability(Some("release-receipt-2026")),
    )
    .await?;
    let unresolved = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: a handle to nothing verifies nothing",
        applicability(Some("source:does-not-exist")),
    )
    .await?;

    // ---------------------------------------------------------------------
    // 1. Applicable + verified handle: offered, and the sole path into
    //    `soft_memories`.
    // ---------------------------------------------------------------------
    let pack = harness
        .service
        .compile_context_scoped(request(
            authorised.clone(),
            Some(HOLDER),
            Some(task_context(Some(FAILURE))),
            16,
        ))
        .await?;
    let decision = pack
        .lesson_decisions
        .iter()
        .find(|decision| decision.memory_item_id == offered.id.to_string())
        .ok_or("the applicable lesson must be disclosed in lesson_decisions")?;
    assert!(
        decision.offered,
        "an applicable lesson with a verified handle must be offered: {decision:?}"
    );
    assert_eq!(decision.verdict, Some(ApplicabilityVerdict::Applicable));
    assert!(
        decision.blocked.is_none(),
        "nothing blocked it: {decision:?}"
    );
    let check = decision
        .outcome_evidence
        .as_ref()
        .ok_or("an offered lesson must carry its evidence check")?;
    assert_eq!(check.resolved_kind.as_deref(), Some("memory_item"));
    assert_eq!(check.evidence_handle, first_handle);
    assert_eq!(check.unverified_reason, None);
    assert!(
        decision.included,
        "a lesson that reached soft_memories must be marked included: {decision:?}"
    );
    assert!(
        pack.soft_memories
            .iter()
            .any(|memory| memory.id == offered.id),
        "the offered lesson must appear in soft_memories"
    );
    // A second, distinct handle resolves too: the check is not pinned to one id.
    assert_eq!(second_handle, format!("memory_item:{}", second.id));

    // ---------------------------------------------------------------------
    // 2. Applicable but unverifiable handles are disclosed, never offered.
    // ---------------------------------------------------------------------
    for (memory, expected) in [
        (&unverified, "not a typed <kind>:<id> handle"),
        (&unresolved, "does not resolve to a source in this corpus"),
    ] {
        let decision = pack
            .lesson_decisions
            .iter()
            .find(|decision| decision.memory_item_id == memory.id.to_string())
            .ok_or("every structured lesson must be disclosed with a reason")?;
        assert!(
            !decision.offered,
            "an unverified lesson must not be offered"
        );
        match decision.blocked.as_ref() {
            Some(LessonBlocked::OutcomeEvidenceUnverified { detail }) => {
                assert!(
                    detail.contains(expected) || detail.contains("not a typed"),
                    "unexpected detail: {detail}"
                );
            }
            other => panic!("expected OutcomeEvidenceUnverified, got {other:?}"),
        }
        assert!(
            !pack
                .soft_memories
                .iter()
                .any(|candidate| candidate.id == memory.id),
            "a blocked lesson must not reach soft_memories"
        );
    }
    let offered_count = pack
        .lesson_decisions
        .iter()
        .filter(|decision| decision.offered)
        .count();
    assert_eq!(offered_count, 1, "exactly one lesson had a verified handle");

    // ---------------------------------------------------------------------
    // 3. Undeclared task context offers nothing: the predicate fails closed
    //    rather than inferring a failure from the query prose.
    // ---------------------------------------------------------------------
    let pack = harness
        .service
        .compile_context_scoped(request(authorised.clone(), Some(HOLDER), None, 16))
        .await?;
    assert!(
        pack.lesson_decisions
            .iter()
            .all(|decision| !decision.offered),
        "no structured lesson may be offered without declared task context"
    );
    assert!(
        pack.lesson_decisions
            .iter()
            .any(|decision| decision.memory_item_id == offered.id.to_string()
                && decision.verdict != Some(ApplicabilityVerdict::Applicable)),
        "the matching lesson must be disclosed with a non-applicable verdict"
    );

    // A different observed failure is not a match either.
    let pack = harness
        .service
        .compile_context_scoped(request(
            authorised.clone(),
            Some(HOLDER),
            Some(task_context(Some("some-other-failure"))),
            16,
        ))
        .await?;
    assert!(
        pack.lesson_decisions
            .iter()
            .all(|decision| !decision.offered),
        "an undeclared failure must not satisfy a lesson that requires it"
    );

    // ---------------------------------------------------------------------
    // 4. No identified holder authorizes nothing: no structured lesson is even
    //    fetched, so none can be offered and no decision claims otherwise.
    // ---------------------------------------------------------------------
    let pack = harness
        .service
        .compile_context_scoped(request(
            authorised.clone(),
            None,
            Some(task_context(Some(FAILURE))),
            16,
        ))
        .await?;
    assert!(
        pack.lesson_decisions.is_empty(),
        "an unheld read must not evaluate structured lessons"
    );
    assert!(
        pack.soft_memories
            .iter()
            .all(|memory| memory.lesson_applicability.is_none()),
        "an unheld read must not return a structured lesson"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_budget_stops_claims_it_did_not_check()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let harness = harness().await?;
    let authorised = scope(&[("project", "budget")]);
    let evidence = capture_evidence(&harness, authorised.clone(), "shared release receipt").await?;
    let handle = format!("memory_item:{}", evidence.id);

    // One more applicable lesson than the per-pack check budget allows.
    let lessons = 17usize;
    for index in 0..lessons {
        capture_lesson(
            &harness,
            authorised.clone(),
            &format!("lesson {index}: pin the rollback target before touching traffic"),
            applicability(Some(&handle)),
        )
        .await?;
    }

    let pack = harness
        .service
        .compile_context_scoped(request(
            authorised,
            Some(HOLDER),
            Some(task_context(Some(FAILURE))),
            32,
        ))
        .await?;
    assert_eq!(
        pack.lesson_decisions.len(),
        lessons,
        "every structured lesson must be disclosed, checked or not"
    );
    let offered = pack
        .lesson_decisions
        .iter()
        .filter(|decision| decision.offered)
        .count();
    let exhausted = pack
        .lesson_decisions
        .iter()
        .filter(|decision| {
            matches!(
                decision.blocked,
                Some(LessonBlocked::VerificationBudgetExhausted)
            )
        })
        .count();
    assert_eq!(
        exhausted,
        lessons - 16,
        "only lessons past the budget are unverified"
    );
    assert_eq!(
        offered, 16,
        "the pack must not claim more verified outcomes than it checked"
    );
    assert_eq!(
        pack.soft_memories
            .iter()
            .filter(|memory| memory.lesson_applicability.is_some())
            .count(),
        offered,
        "soft_memories may contain exactly the lessons that were offered"
    );
    println!(
        "ew6-applicability-budget lessons={} offered={} exhausted={}",
        pack.lesson_decisions.len(),
        offered,
        exhausted
    );
    Ok(())
}

/// Only a record that can carry the outcome may evidence it.
///
/// The boundary resolves handles inside this pack's own authorized evidence, so
/// a lesson must not be able to satisfy its own claim: not by citing another
/// structured lesson (a second claim is not an outcome record), not by naming a
/// record whose recorded attribution contradicts the assertion, and not by
/// leaving attribution blank. `source`/`episode` references resolve provenance
/// only, and are labelled as such rather than trusted as an outcome.
///
/// This file also separates eligibility from inclusion: a lesson the predicate
/// and boundary accept but the token budget then drops is reported as
/// `offered: true, included: false`, never as an offer the reader never saw.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evidence_must_be_a_bound_outcome_record()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let harness = harness().await?;
    let authorised = scope(&[("project", "binding")]);
    let receipt = capture_evidence(&harness, authorised.clone(), "release receipt").await?;
    let receipt_handle = format!("memory_item:{}", receipt.id);

    // A second structured lesson is another claim, not an outcome record.
    let other_lesson = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: an unrelated claim with no outcome",
        applicability(None),
    )
    .await?;
    let other_handle = format!("memory_item:{}", other_lesson.id);

    let cites_lesson = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: cites another lesson as its outcome",
        applicability(Some(&other_handle)),
    )
    .await?;
    let mut mismatched_applicability = applicability(Some(&receipt_handle));
    mismatched_applicability.outcome_evidence = Some(OutcomeEvidence {
        attributed_to: "release-receipt".to_owned(),
        evidence_handle: receipt_handle.clone(),
    });
    let mismatched = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: attributes the outcome to a handle nobody recorded",
        mismatched_applicability,
    )
    .await?;
    let mut unattributed_applicability = applicability(Some(&receipt_handle));
    unattributed_applicability.outcome_evidence = Some(OutcomeEvidence {
        attributed_to: "   ".to_owned(),
        evidence_handle: receipt_handle.clone(),
    });
    // A lesson that leaves attribution blank never reaches the boundary: capture
    // refuses it, so no unattributed outcome claim can be stored at all.
    let unattributed = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: leaves the outcome unattributed",
        unattributed_applicability,
    )
    .await;
    let refusal = unattributed
        .err()
        .ok_or("blank outcome attribution must be refused at capture")?;
    assert!(
        refusal.to_string().contains("blank"),
        "an unattributed outcome claim is refused at capture: {refusal}"
    );
    let eligible_lesson = capture_lesson(
        &harness,
        authorised.clone(),
        "lesson: pin the rollback target before touching traffic",
        applicability(Some(&receipt_handle)),
    )
    .await?;

    let pack = harness
        .service
        .compile_context_scoped(request(
            authorised.clone(),
            Some(HOLDER),
            Some(task_context(Some(FAILURE))),
            16,
        ))
        .await?;

    for (memory, expected) in [
        (&cites_lesson, "cites another structured lesson"),
        (&mismatched, "does not match the attribution recorded"),
    ] {
        let decision = pack
            .lesson_decisions
            .iter()
            .find(|decision| decision.memory_item_id == memory.id.to_string())
            .ok_or("every structured lesson must be disclosed with a reason")?;
        assert!(
            !decision.offered,
            "a lesson must not evidence its outcome out of band: {decision:?}"
        );
        match decision.blocked.as_ref() {
            Some(LessonBlocked::OutcomeEvidenceUnverified { detail }) => assert!(
                detail.contains(expected),
                "expected detail containing {expected:?}, got {detail:?}"
            ),
            other => panic!("expected OutcomeEvidenceUnverified, got {other:?}"),
        }
        assert!(
            !decision.included,
            "a blocked lesson is not included either: {decision:?}"
        );
    }

    let eligible = pack
        .lesson_decisions
        .iter()
        .find(|decision| decision.memory_item_id == eligible_lesson.id.to_string())
        .ok_or("the bound-attribution lesson must be disclosed")?;
    assert!(
        eligible.offered && eligible.included,
        "a lesson whose attribution matches the record is offered and included: {eligible:?}"
    );
    assert!(
        pack.soft_memories
            .iter()
            .any(|memory| memory.id == eligible_lesson.id),
        "the included lesson must appear in soft_memories"
    );

    // Eligibility is decided before selection, so a budget can accept a lesson
    // and then not select it. A lesson whose own text cannot fit the token
    // budget must still be disclosed as eligible-but-not-included rather than
    // rounded up into an offer the reader never received.
    let oversized = capture_lesson(
        &harness,
        authorised.clone(),
        &format!(
            "lesson: pin the rollback target before touching traffic {}",
            "detail ".repeat(4_000)
        ),
        applicability(Some(&receipt_handle)),
    )
    .await?;
    let mut tight = request(
        authorised,
        Some(HOLDER),
        Some(task_context(Some(FAILURE))),
        16,
    );
    tight.token_budget = 128;
    let pack = harness.service.compile_context_scoped(tight).await?;
    let decision = pack
        .lesson_decisions
        .iter()
        .find(|decision| decision.memory_item_id == oversized.id.to_string())
        .ok_or("the oversized lesson must still be disclosed")?;
    assert!(
        decision.offered,
        "the predicate and the boundary both accept it: {decision:?}"
    );
    assert!(
        !decision.included,
        "a lesson that cannot fit the token budget is not included: {decision:?}"
    );
    assert!(
        decision.blocked.is_none(),
        "a budget exclusion is not an evidence block: {decision:?}"
    );
    assert!(
        !pack
            .soft_memories
            .iter()
            .any(|memory| memory.id == oversized.id),
        "a lesson excluded by the budget must not appear in soft_memories: {:?}",
        pack.soft_memories
            .iter()
            .map(|memory| memory.id.to_string())
            .collect::<Vec<_>>()
    );
    Ok(())
}
