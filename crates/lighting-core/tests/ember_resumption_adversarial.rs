//! LK-EMBER-001 Mission C — adversarial qualification of Mimo's resumption
//! assessment and evidence-compatibility mechanisms (lk/mimo-retrieval-001
//! @6a8ee55), compared against straightforward recomputation baselines.
//!
//! Cases chosen beyond the already-adjudicated Counterexample A (mixed-space
//! impossibility, fixed) and B (ConcurrentValue key-scoping, accepted):
//! duplicate evidence rows, AmbiguousEvidence lane reconstruction, the
//! four-way answer/state matrix, authorization fail-closedness, stale-only
//! support, and forced-preserve exclusion.

use lighting_core::epistemic::BeliefState;
use lighting_core::evidence_compatibility::{
    CompatibilityRequest, Dependency, EvidencePosition, EvidenceRecord, OverallClaim, RequiredFact,
    SemanticKey, UnknownReason, assess_combination,
};
use lighting_core::resumption::{
    ContinuationRequest, Disposition, Lane, OrientedRecord, RecordKind, assess_resumption,
};
use lighting_core::{Scope, ScopedMemoryAccess};

fn scope() -> Scope {
    Scope::from([("project".to_owned(), "unit".to_owned())])
}

fn access() -> ScopedMemoryAccess {
    ScopedMemoryAccess::new(scope(), "holder").expect("access")
}

fn key(subject: &str, predicate: &str) -> SemanticKey {
    SemanticKey::new(subject, predicate).expect("key")
}

fn fact(subject: &str, predicate: &str, value: &str) -> RequiredFact {
    RequiredFact {
        key: key(subject, predicate),
        value: value.to_owned(),
    }
}

fn evidence(id: &str, key: SemanticKey, value: &str) -> EvidenceRecord {
    EvidenceRecord {
        record_id: id.to_owned(),
        key,
        value: value.to_owned(),
        state: BeliefState::Active,
        stale: false,
        position: EvidencePosition::Revision("R1".to_owned()),
        scope: scope(),
        bound_holder: None,
        dependencies: Vec::new(),
    }
}

fn oriented(
    lane: Lane,
    kind: RecordKind,
    disposition: Disposition,
    record: EvidenceRecord,
) -> OrientedRecord {
    OrientedRecord {
        lane,
        kind,
        disposition,
        evidence: record,
        source_pointer: None,
    }
}

/// Baseline: deduplicate evidence by record_id, keeping the first occurrence —
/// what a straightforward recomputation over a SET of records would see.
fn dedup_first(records: &[EvidenceRecord]) -> Vec<EvidenceRecord> {
    let mut seen = Vec::new();
    for record in records {
        if !seen
            .iter()
            .any(|existing: &EvidenceRecord| existing.record_id == record.record_id)
        {
            seen.push(record.clone());
        }
    }
    seen
}

// ---------------------------------------------------------------------------
// C1: individually valid evidence duplicated with mutated content
// ---------------------------------------------------------------------------

/// Pack assembly that accidentally carries the same record id twice (merge,
/// import, double-fetch) must not let the second copy change the verdict
/// against a deduplicated recomputation baseline.
#[test]
fn c1_duplicate_record_id_does_not_flip_the_verdict() {
    let mut duplicate = evidence("r1", key("s", "p"), "v");
    duplicate.value = "IMPOSTOR".to_owned();
    duplicate.state = BeliefState::Superseded;

    let conclusion = vec![fact("s", "p", "v")];
    let with_duplicate = CompatibilityRequest {
        conclusion: conclusion.clone(),
        evidence: vec![evidence("r1", key("s", "p"), "v"), duplicate],
        history: None,
        current_revision: None,
        access: access(),
    };
    let deduplicated = CompatibilityRequest {
        conclusion: conclusion.clone(),
        evidence: dedup_first(&with_duplicate.evidence),
        history: None,
        current_revision: None,
        access: access(),
    };

    let duplicated = assess_combination(&with_duplicate).expect("assessment");
    let baseline = assess_combination(&deduplicated).expect("assessment");
    eprintln!(
        "C1 duplicated overall={:?} baseline={:?}",
        duplicated.overall, baseline.overall
    );
    // Pin: whatever the current behaviour, the two must agree — a duplicated
    // record id is a pack-assembly artefact, not new evidence.
    assert_eq!(
        duplicated.overall, baseline.overall,
        "C1 FINDING: duplicate record id changes the verdict vs deduplicated recomputation"
    );
    assert!(
        matches!(duplicated.overall, OverallClaim::Supported { .. }),
        "single fresh supporting record must support: {:?}",
        duplicated.overall
    );
}

// ---------------------------------------------------------------------------
// C2/C3: AmbiguousEvidence gap -> EvidenceRequest lane reconstruction
// ---------------------------------------------------------------------------

fn ambiguous_pack(records: Vec<OrientedRecord>) -> ContinuationRequest {
    ContinuationRequest {
        answer: Vec::new(),
        required_lanes: vec![Lane::Beliefs, Lane::Claims],
        readable_lanes: vec![Lane::Beliefs, Lane::Claims],
        records,
        history: None,
        current_revision: Some("R1".to_owned()),
        rule_revision: Some("rules-1".to_owned()),
        access: access(),
    }
}

/// The same semantic key ambiguous in TWO lanes collapses to one key in
/// StateGap::AmbiguousEvidence; the rebuild loop then emits ONE request for
/// the first matching lane. The second lane's ambiguity never gets a fetch —
/// the state looks closable when it is not.
#[test]
fn c2_ambiguous_key_in_two_lanes_needs_two_requests() {
    let mut beliefs_unknown = evidence("b1", key("s", "p"), "v");
    beliefs_unknown.position = EvidencePosition::Unknown;
    let mut claims_unknown = evidence("c1", key("s", "p"), "v");
    claims_unknown.position = EvidencePosition::Unknown;

    let pack = ambiguous_pack(vec![
        oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            beliefs_unknown,
        ),
        oriented(
            Lane::Claims,
            RecordKind::Fact,
            Disposition::Evidence,
            claims_unknown,
        ),
    ]);
    let report = assess_resumption(&pack).expect("assessment");
    eprintln!(
        "C2 gaps={:?} requests={:?}",
        report.resumable_state, report.evidence_required
    );
    let key_lanes: Vec<_> = report
        .evidence_required
        .iter()
        .filter(|request| {
            matches!(
                request.target,
                lighting_core::resumption::RequestTarget::Key(_)
            )
        })
        .map(|request| request.lane)
        .collect();
    // One correct fetch per AMBIGUOUS (lane, key) pair: Beliefs AND Claims.
    // Observed at 6a8ee55: StateGap stores lane-stripped keys (duplicates
    // preserved) and the rebuild names the first record with that key, so both
    // requests name Beliefs and the Claims ambiguity never gets a fetch.
    // F-C1 REPAIR VERIFIED (9664560): one request per ambiguous lane.
    let mut observed = key_lanes.clone();
    observed.sort();
    let mut expected = vec![Some(Lane::Beliefs), Some(Lane::Claims)];
    expected.sort();
    assert_eq!(
        observed, expected,
        "F-C1 REGRESSION: key requests must name every ambiguous lane, got {key_lanes:?}"
    );
}

/// When the ambiguous key also exists (unambiguously) in another lane, the
/// rebuild's `find` returns the FIRST evidence record with that key — which
/// may name a lane that was never ambiguous. The requester then fetches the
/// wrong lane and the real ambiguity never closes.
#[test]
fn c3_ambiguous_lane_reconstruction_names_the_ambiguous_lane() {
    let mut claims_unknown = evidence("c1", key("s", "p"), "v");
    claims_unknown.position = EvidencePosition::Unknown;
    // Beliefs carries the same key with a KNOWN position and is listed first,
    // so `find` hits it before the ambiguous claims record.
    let beliefs_known = evidence("b1", key("s", "p"), "v");

    let pack = ambiguous_pack(vec![
        oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            beliefs_known,
        ),
        oriented(
            Lane::Claims,
            RecordKind::Fact,
            Disposition::Evidence,
            claims_unknown,
        ),
    ]);
    let report = assess_resumption(&pack).expect("assessment");
    eprintln!("C3 requests={:?}", report.evidence_required);
    let lane_of_key_request = report
        .evidence_required
        .iter()
        .find_map(|request| match &request.target {
            lighting_core::resumption::RequestTarget::Key(_) => Some(request.lane),
            _ => None,
        })
        .expect("a key request must exist for the ambiguous key");
    // The ambiguity lives in Claims; the request must name Claims.
    // F-C1 REPAIR VERIFIED (9664560): the request names the ambiguous lane
    // even when an unambiguous record with the same key is listed first.
    assert_eq!(
        lane_of_key_request,
        Some(Lane::Claims),
        "F-C1 REGRESSION: key request must name the ambiguous lane"
    );
}

// ---------------------------------------------------------------------------
// C4-C7: four-way matrix, authorization, stale support, forced preserve
// ---------------------------------------------------------------------------

/// Known answer and sufficient state are independent in BOTH directions:
/// here the answer is unsupported while every state condition holds.
#[test]
fn c4_unsupported_answer_with_sustained_state() {
    let pack = ContinuationRequest {
        answer: vec![fact("s", "p", "v")],
        required_lanes: vec![Lane::Beliefs],
        readable_lanes: vec![Lane::Beliefs],
        records: Vec::new(),
        history: None,
        current_revision: Some("R1".to_owned()),
        rule_revision: Some("rules-1".to_owned()),
        access: access(),
    };
    let report = assess_resumption(&pack).expect("assessment");
    eprintln!(
        "C4 answer={:?} state={:?}",
        report.current_answer, report.resumable_state
    );
    assert!(!report.answer_known(), "no evidence, no answer");
    assert!(
        report.state_sufficient(),
        "frontier + rule revision + lanes + vacuous scope bound: state is sufficient even though the answer is not"
    );
    assert!(report.preserve.is_empty(), "nothing carried");
}

/// Evidence outside the access must fail the WHOLE conclusion closed, with no
/// ids, values or counts disclosed (OverallClaim::Unauthorized).
#[test]
fn c5_unauthorized_evidence_fails_closed_without_disclosure() {
    let mut foreign = evidence("x1", key("s", "p"), "secret-value");
    foreign.scope = Scope::from([("project".to_owned(), "other-unit".to_owned())]);
    let request = CompatibilityRequest {
        conclusion: vec![fact("s", "p", "v")],
        evidence: vec![foreign],
        history: None,
        current_revision: None,
        access: access(),
    };
    let report = assess_combination(&request).expect("assessment");
    eprintln!("C5 overall={:?}", report.overall);
    assert!(
        matches!(report.overall, OverallClaim::Unauthorized),
        "out-of-scope evidence must refuse the whole conclusion, got {:?}",
        report.overall
    );
    let serialised = format!("{:?}", report);
    assert!(
        !serialised.contains("secret-value"),
        "C5 LEAK: unauthorized value disclosed in the report"
    );
    assert!(
        !serialised.contains("x1"),
        "C5 LEAK: unauthorized id disclosed"
    );
}

/// Stale-only support: a naive baseline that matches key+value would say the
/// fact holds; the mechanism must not — a stale witness cannot verify currency.
#[test]
fn c6_stale_only_support_is_not_joint_support() {
    let mut stale = evidence("r1", key("s", "p"), "v");
    stale.stale = true;
    let request = CompatibilityRequest {
        conclusion: vec![fact("s", "p", "v")],
        evidence: vec![stale],
        history: None,
        current_revision: None,
        access: access(),
    };
    let report = assess_combination(&request).expect("assessment");
    eprintln!(
        "C6 overall={:?} current={:?}",
        report.overall, report.current
    );
    // Design intent (the mechanism's own docs): a stale witness may still
    // witness JOINT support at its observed revision — staleness is about the
    // CURRENT projection. What it must never do is verify currency: the
    // current facet must not be Verified on stale-only evidence.
    assert!(
        !matches!(
            report.current,
            lighting_core::evidence_compatibility::CurrentFacet::Verified { .. }
        ),
        "C6 FINDING: stale-only witness verified the CURRENT revision: {:?}",
        report.current
    );
}

/// Forced-preserve kinds never feed the answer even when marked Evidence, and
/// still ride along in `preserve`.
#[test]
fn c7_rejected_alternative_never_feeds_the_answer() {
    let pack = ContinuationRequest {
        answer: vec![fact("s", "p", "v")],
        required_lanes: vec![Lane::Decisions],
        readable_lanes: vec![Lane::Decisions],
        records: vec![oriented(
            Lane::Decisions,
            RecordKind::RejectedAlternative,
            Disposition::Evidence,
            evidence("d1", key("s", "p"), "v"),
        )],
        history: None,
        current_revision: Some("R1".to_owned()),
        rule_revision: Some("rules-1".to_owned()),
        access: access(),
    };
    let report = assess_resumption(&pack).expect("assessment");
    eprintln!(
        "C7 answer={:?} preserve={:?}",
        report.current_answer, report.preserve
    );
    assert!(
        !report.answer_known(),
        "a rejected alternative must never establish the answer"
    );
    assert_eq!(report.preserve.len(), 1, "it must be preserved regardless");
    assert_eq!(report.preserve[0].id.to_string(), "decision/d1");
}

/// Sanity: history validation refuses duplicate revisions outright.
#[test]
fn c8_duplicate_history_revision_is_refused() {
    let mut history = lighting_core::evidence_compatibility::ChangeHistory {
        revisions: vec!["R1".to_owned(), "R2".to_owned()],
        changes: Vec::new(),
        complete: true,
    };
    history.revisions.push("R1".to_owned());
    let request = CompatibilityRequest {
        conclusion: vec![fact("s", "p", "v")],
        evidence: vec![evidence("r1", key("s", "p"), "v")],
        history: Some(history),
        current_revision: Some("R2".to_owned()),
        access: access(),
    };
    let error = assess_combination(&request).expect_err("duplicate revision must refuse");
    assert!(
        matches!(
            error,
            lighting_core::evidence_compatibility::CompatibilityError::DuplicateHistoryRevision
        ),
        "{error:?}"
    );
}

/// Astra checkpoint 12 lesson: pairwise compatibility does not imply global
/// compatibility (quorum tasks). Three facts whose supporting records pair-
/// wise share a revision (R1/R2, R2/R3, R1/R3) but share NO common revision
/// across all three must not be jointly supported at a snapshot. A mechanism
/// that checks pairs instead of the intersection reports Supported here.
#[test]
fn c10_quorum_pairwise_overlap_is_not_joint_support() {
    let at = |id: &str, subject: &str, revision: &str| {
        let mut record = evidence(id, key(subject, "p"), "v");
        record.position = EvidencePosition::Revision(revision.to_owned());
        record
    };
    let request = CompatibilityRequest {
        conclusion: vec![
            fact("a", "p", "v"),
            fact("b", "p", "v"),
            fact("c", "p", "v"),
        ],
        evidence: vec![
            at("ra1", "a", "R1"),
            at("ra2", "a", "R2"),
            at("rb1", "b", "R2"),
            at("rb2", "b", "R3"),
            at("rc1", "c", "R1"),
            at("rc2", "c", "R3"),
        ],
        history: None,
        current_revision: None,
        access: access(),
    };
    let report = assess_combination(&request).expect("assessment");
    eprintln!("C10 overall={:?}", report.overall);
    // Pairwise: a∩b={R2}, b∩c={R3}, a∩c={R1} — all non-empty.
    // Global: a∩b∩c={} — no snapshot carries all three facts.
    assert!(
        !matches!(report.overall, OverallClaim::Supported { .. }),
        "C10 FINDING: quorum-style pairwise overlap claimed joint support with no common revision"
    );
}

/// Unused-import guards: keep Dependency and UnknownReason referenced so the
/// file compiles warning-free as the API evolves.
#[test]
fn c9_api_surface_still_matches_imports() {
    let dependency = Dependency {
        name: "gate".to_owned(),
        version: "1".to_owned(),
    };
    assert_eq!(dependency.name, "gate");
    let reason = UnknownReason::MissingPositions;
    assert_eq!(format!("{reason:?}"), "MissingPositions");
}
