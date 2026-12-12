//! Resumption assessment: what may this continuation claim, and what must it
//! carry?
//!
//! LK-MIMO Phase M3. A continuation pack answers four different questions
//! and this module refuses to conflate them:
//!
//! 1. **Current answer known** — today's conclusion, with its joint level and
//!    current-revision facet, delegated to
//!    [`crate::evidence_compatibility`] so both mechanisms share one
//!    fail-closed semantics.
//! 2. **Sufficient state for future decisions** — a separate verdict
//!    ([`StateStatus`]). An agreed answer is never treated as a converged
//!    state: ambiguous positions, stale witnesses, an incomplete history, a
//!    missing frontier or rule revision, an unreadable conclusion lane, or a
//!    broken entity binding each make the state insufficient even while
//!    today's answer is known (Astra checkpoint 6: determining an answer and
//!    fixing a reusable state are different events).
//! 3. **Evidence required to resume** — every gap becomes an actionable
//!    [`EvidenceRequest`] naming the lane and the exact target.
//! 4. **Preserve regardless** — rejected alternatives, negative constraints
//!    and caller-marked orientation records are carried with lane-qualified
//!    ids and source pointers even though they never touch today's answer;
//!    they are excluded from answer evidence by construction
//!    ([`Disposition::PreserveOnly`]).
//!
//! Lane-qualified identifiers ([`LaneQualifiedId`]) keep the storage lane
//! beside the record id, so the decision-lane / memory-item-lane boundary
//! the failure dossier records (dossier follow-up 2) is represented
//! explicitly instead of silently dropped. A conclusion that requires an
//! unreadable lane reports [`AnswerStatus::LaneUnreadable`] — fail-closed,
//! never a partial answer dressed as a whole one.
//!
//! History-sensitive state machines (Astra checkpoint 3's five-state
//! monitor) were investigated and deliberately NOT built: the research
//! supplies the teacher and alphabet, and storing a derived state
//! additionally requires entity binding, an event frontier and a rule
//! revision. This module reports whether those preconditions hold
//! ([`ResumptionCondition`]); it does not invent a monitor. An executable
//! state machine stays out until a measured workload demands one.
//!
//! This is an assessment, not a store: it reads what the caller passes and
//! writes nothing.

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};

use crate::epistemic::{BeliefState, ScopedMemoryAccess};
use crate::evidence_compatibility::{
    ChangeHistory, CompatibilityError, CompatibilityRequest, CurrentFacet, EvidencePosition,
    EvidenceRecord, JointLevel, OverallClaim, RequiredFact, SemanticKey, assess_combination,
    record_authorized,
};

/// Storage lane a record belongs to. The boundary the dossier recorded:
/// decisions and ordinary memory items are different enums over different
/// stores, so a continuation must say which lane an identifier came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Lane {
    Beliefs,
    Claims,
    MemoryItems,
    Decisions,
}

impl fmt::Display for Lane {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Lane::Beliefs => "belief",
            Lane::Claims => "claim",
            Lane::MemoryItems => "memory_item",
            Lane::Decisions => "decision",
        };
        formatter.write_str(text)
    }
}

/// Exact provenance: the storage lane plus the record id, preserved verbatim
/// in every output that cites a record.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LaneQualifiedId {
    pub lane: Lane,
    pub id: String,
}

impl fmt::Display for LaneQualifiedId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.lane, self.id)
    }
}

/// What a carried record is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordKind {
    Fact,
    Decision,
    RejectedAlternative,
    NegativeConstraint,
    Note,
}

impl RecordKind {
    /// Kinds that must survive any answer: they are orientation, not
    /// evidence, and never feed the conclusion.
    fn is_forced_preserve(self) -> bool {
        matches!(
            self,
            RecordKind::RejectedAlternative | RecordKind::NegativeConstraint
        )
    }
}

/// Whether the record participates in today's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Disposition {
    /// Answer and state evidence.
    Evidence,
    /// Carried for the future only; never answer evidence.
    PreserveOnly,
}

/// One record in a continuation pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrientedRecord {
    pub lane: Lane,
    pub kind: RecordKind,
    pub disposition: Disposition,
    /// Exact provenance lives here: `evidence.record_id` is the record's id
    /// within `lane`.
    pub evidence: EvidenceRecord,
    /// Source pointer kept for correction (Astra checkpoint 6).
    #[serde(default)]
    pub source_pointer: Option<String>,
}

impl OrientedRecord {
    pub fn qualified_id(&self) -> LaneQualifiedId {
        LaneQualifiedId {
            lane: self.lane,
            id: self.evidence.record_id.clone(),
        }
    }

    /// Forced kinds are preserve-only whatever the caller marked.
    fn counts_as_evidence(&self) -> bool {
        self.disposition == Disposition::Evidence && !self.kind.is_forced_preserve()
    }

    fn must_preserve(&self) -> bool {
        self.disposition == Disposition::PreserveOnly || self.kind.is_forced_preserve()
    }
}

/// The question: what may this pack claim on resume?
#[derive(Clone, Debug)]
pub struct ContinuationRequest {
    /// Today's conclusion. Empty = orientation-only pack.
    pub answer: Vec<RequiredFact>,
    /// Lanes the conclusion may depend on (declared by the question).
    pub required_lanes: Vec<Lane>,
    /// Lanes this continuation surface can actually read.
    pub readable_lanes: Vec<Lane>,
    pub records: Vec<OrientedRecord>,
    pub history: Option<ChangeHistory>,
    /// Event frontier: the revision this pack is bound to.
    pub current_revision: Option<String>,
    /// Rule revision the pack's semantics were compiled under
    /// (Astra checkpoint 3: entity binding + frontier + rule revision are
    /// the preconditions for storing any derived state).
    pub rule_revision: Option<String>,
    pub access: ScopedMemoryAccess,
}

/// Today's conclusion — deliberately separate from state sufficiency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnswerStatus {
    /// Orientation-only pack: no question was asked today.
    NotRequested,
    /// The conclusion is established; `current` says whether it holds at the
    /// declared current revision.
    Known {
        level: JointLevel,
        current: CurrentFacet,
    },
    /// The evidence mechanism's fail-closed outcome for the conclusion.
    NotSupported { claim: OverallClaim },
    /// The conclusion may depend on a lane this surface cannot read: no
    /// claim, not even one the readable lanes support.
    LaneUnreadable { lane: Lane },
}

/// What held for a sufficient resumable state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumptionCondition {
    FrontierBound {
        revision: String,
    },
    RuleRevisionDeclared {
        revision: String,
    },
    /// A complete change history was supplied — and, when an answer was
    /// assessed, checked against its records.
    HistoryComplete,
    /// Every carried record matches the access scope and holder binding.
    ScopeBound,
    /// Every lane the conclusion requires is readable by this surface.
    LanesCovered,
}

/// Why the pack is not yet a sufficient resumable state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateGap {
    MissingFrontier,
    MissingRuleRevision,
    IncompleteHistory,
    /// Records whose position or stance is ambiguous: a future question on
    /// these keys could not be answered from this pack. Every entry keeps
    /// its lane: a lane-stripped gap rebuilt requests by first-match over
    /// the records, which could name the wrong lane and leave the gap
    /// permanently unclosable (F-C1, Ember adversarial).
    AmbiguousEvidence {
        entries: Vec<(Lane, SemanticKey)>,
    },
    /// Carried records whose projection was invalidated: refresh before
    /// relying on them.
    StaleWitness {
        record_ids: Vec<LaneQualifiedId>,
    },
    /// The conclusion requires a lane this surface cannot read.
    LaneUnreadable {
        lane: Lane,
    },
    /// A carried record is outside the access scope or holder binding:
    /// entity binding is broken for it.
    EntityBindingMismatch {
        record_ids: Vec<LaneQualifiedId>,
    },
}

/// Sufficient state for future decisions, or the gaps that block it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateStatus {
    Sufficient {
        conditions: Vec<ResumptionCondition>,
    },
    Insufficient {
        gaps: Vec<StateGap>,
    },
}

/// The exact thing to fetch or declare to close a gap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestTarget {
    /// The current frontier marker.
    Frontier,
    /// The rule revision declaration.
    RuleRevision,
    /// A complete change history.
    History,
    /// Refresh one record.
    Record(LaneQualifiedId),
    /// A position/observation for one semantic key.
    Key(SemanticKey),
    /// A read path for a whole lane.
    Lane(Lane),
}

/// An actionable next observation for resumption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRequest {
    /// The lane to look in; `None` for store-wide targets (frontier,
    /// history, rule revision).
    pub lane: Option<Lane>,
    pub target: RequestTarget,
    /// The gap this request would close.
    pub closes: StateGap,
}

/// A record carried forward whatever today's answer was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedRecord {
    pub id: LaneQualifiedId,
    pub kind: RecordKind,
    pub reason: String,
    pub source_pointer: Option<String>,
}

/// The four-way resumption verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumptionReport {
    pub current_answer: AnswerStatus,
    pub resumable_state: StateStatus,
    pub evidence_required: Vec<EvidenceRequest>,
    pub preserve: Vec<PreservedRecord>,
}

impl ResumptionReport {
    /// True only when today's answer is established — never a statement
    /// about state sufficiency.
    pub fn answer_known(&self) -> bool {
        matches!(self.current_answer, AnswerStatus::Known { .. })
    }

    /// True only when the pack may be reused for future decisions without
    /// further evidence — never a statement about today's answer.
    pub fn state_sufficient(&self) -> bool {
        matches!(self.resumable_state, StateStatus::Sufficient { .. })
    }
}

fn preserve_reason(kind: RecordKind) -> String {
    match kind {
        RecordKind::RejectedAlternative => {
            "rejected alternative: preserved for reconsideration when its premise changes"
                .to_owned()
        }
        RecordKind::NegativeConstraint => {
            "negative constraint: keeps a ruled-out path visible".to_owned()
        }
        _ => "orientation record: preserved regardless of today's answer".to_owned(),
    }
}

/// Assess what a continuation pack may claim. Fail-closed in both
/// directions: a known answer never implies sufficient state, and
/// sufficient state never implies a known answer.
pub fn assess_resumption(
    request: &ContinuationRequest,
) -> Result<ResumptionReport, CompatibilityError> {
    for record in &request.records {
        if record.evidence.record_id.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "continuation record id",
            });
        }
    }

    // Lane gate: the declared conclusion scope must be readable.
    let unreadable_required = request
        .required_lanes
        .iter()
        .find(|lane| !request.readable_lanes.contains(lane))
        .copied();

    // Answer: only readable, evidence-disposition, non-forced records feed
    // the shared fail-closed semantics.
    let current_answer = if request.answer.is_empty() {
        AnswerStatus::NotRequested
    } else if let Some(lane) = unreadable_required {
        AnswerStatus::LaneUnreadable { lane }
    } else {
        let evidence: Vec<EvidenceRecord> = request
            .records
            .iter()
            .filter(|record| {
                record.counts_as_evidence() && request.readable_lanes.contains(&record.lane)
            })
            .map(|record| record.evidence.clone())
            .collect();
        let compatibility = CompatibilityRequest {
            conclusion: request.answer.clone(),
            evidence,
            history: request.history.clone(),
            current_revision: request.current_revision.clone(),
            access: request.access.clone(),
        };
        match assess_combination(&compatibility)? {
            report if matches!(report.overall, OverallClaim::Supported { .. }) => {
                let (level, current) = match report.overall {
                    OverallClaim::Supported { level } => (level, report.current),
                    _ => unreachable!("guarded by matches"),
                };
                AnswerStatus::Known { level, current }
            }
            report => AnswerStatus::NotSupported {
                claim: report.overall,
            },
        }
    };

    // State sufficiency: collect what held and what blocks reuse.
    let mut conditions: Vec<ResumptionCondition> = Vec::new();
    let mut gaps: Vec<StateGap> = Vec::new();

    match request.current_revision.as_deref() {
        Some(revision) => conditions.push(ResumptionCondition::FrontierBound {
            revision: revision.to_owned(),
        }),
        None => gaps.push(StateGap::MissingFrontier),
    }
    match request.rule_revision.as_deref() {
        Some(revision) => conditions.push(ResumptionCondition::RuleRevisionDeclared {
            revision: revision.to_owned(),
        }),
        None => gaps.push(StateGap::MissingRuleRevision),
    }
    if let Some(history) = request.history.as_ref() {
        if history.complete {
            conditions.push(ResumptionCondition::HistoryComplete);
        } else {
            gaps.push(StateGap::IncompleteHistory);
        }
    }
    match unreadable_required {
        Some(lane) => gaps.push(StateGap::LaneUnreadable { lane }),
        None => conditions.push(ResumptionCondition::LanesCovered),
    }

    // Per-record: entity binding applies to everything carried; ambiguity
    // and staleness only block state-bearing evidence records.
    let mut scope_mismatches: Vec<LaneQualifiedId> = Vec::new();
    let mut ambiguous_keys: BTreeSet<(Lane, SemanticKey)> = BTreeSet::new();
    let mut stale_ids: BTreeSet<LaneQualifiedId> = BTreeSet::new();
    let mut scope_bound = true;
    for record in &request.records {
        if !record_authorized(&record.evidence, &request.access) {
            scope_bound = false;
            scope_mismatches.push(record.qualified_id());
            continue;
        }
        if !record.counts_as_evidence() {
            continue;
        }
        if matches!(record.evidence.position, EvidencePosition::Unknown)
            || record.evidence.state == BeliefState::Disputed
        {
            ambiguous_keys.insert((record.lane, record.evidence.key.clone()));
        }
        if record.evidence.stale {
            stale_ids.insert(record.qualified_id());
        }
    }
    if scope_bound {
        conditions.push(ResumptionCondition::ScopeBound);
    } else {
        scope_mismatches.sort();
        gaps.push(StateGap::EntityBindingMismatch {
            record_ids: scope_mismatches,
        });
    }
    if !ambiguous_keys.is_empty() {
        gaps.push(StateGap::AmbiguousEvidence {
            entries: ambiguous_keys.into_iter().collect(),
        });
    }
    if !stale_ids.is_empty() {
        gaps.push(StateGap::StaleWitness {
            record_ids: stale_ids.into_iter().collect(),
        });
    }

    // Evidence required: one actionable request per gap.
    let mut evidence_required = Vec::new();
    for gap in &gaps {
        match gap {
            StateGap::MissingFrontier => evidence_required.push(EvidenceRequest {
                lane: None,
                target: RequestTarget::Frontier,
                closes: gap.clone(),
            }),
            StateGap::MissingRuleRevision => evidence_required.push(EvidenceRequest {
                lane: None,
                target: RequestTarget::RuleRevision,
                closes: gap.clone(),
            }),
            StateGap::IncompleteHistory => evidence_required.push(EvidenceRequest {
                lane: None,
                target: RequestTarget::History,
                closes: gap.clone(),
            }),
            StateGap::LaneUnreadable { lane } => evidence_required.push(EvidenceRequest {
                lane: Some(*lane),
                target: RequestTarget::Lane(*lane),
                closes: gap.clone(),
            }),
            StateGap::EntityBindingMismatch { record_ids } => {
                for id in record_ids {
                    evidence_required.push(EvidenceRequest {
                        lane: Some(id.lane),
                        target: RequestTarget::Record(id.clone()),
                        closes: gap.clone(),
                    });
                }
            }
            StateGap::AmbiguousEvidence { entries } => {
                for (lane, key) in entries {
                    evidence_required.push(EvidenceRequest {
                        lane: Some(*lane),
                        target: RequestTarget::Key(key.clone()),
                        closes: gap.clone(),
                    });
                }
            }
            StateGap::StaleWitness { record_ids } => {
                for id in record_ids {
                    evidence_required.push(EvidenceRequest {
                        lane: Some(id.lane),
                        target: RequestTarget::Record(id.clone()),
                        closes: gap.clone(),
                    });
                }
            }
        }
    }

    // Preserve regardless: forced kinds plus caller-marked orientation.
    let preserve: Vec<PreservedRecord> = request
        .records
        .iter()
        .filter(|record| record.must_preserve())
        .map(|record| PreservedRecord {
            id: record.qualified_id(),
            kind: record.kind,
            reason: preserve_reason(record.kind),
            source_pointer: record.source_pointer.clone(),
        })
        .collect();

    let resumable_state = if gaps.is_empty() {
        StateStatus::Sufficient { conditions }
    } else {
        StateStatus::Insufficient { gaps }
    };

    Ok(ResumptionReport {
        current_answer,
        resumable_state,
        evidence_required,
        preserve,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence_compatibility::UnknownReason;
    use std::collections::BTreeMap;

    fn scope() -> BTreeMap<String, String> {
        BTreeMap::from([("project".to_owned(), "unit".to_owned())])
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

    fn clean_request() -> ContinuationRequest {
        ContinuationRequest {
            answer: vec![fact("s", "p", "v")],
            required_lanes: vec![Lane::Beliefs],
            readable_lanes: vec![Lane::Beliefs],
            records: vec![oriented(
                Lane::Beliefs,
                RecordKind::Fact,
                Disposition::Evidence,
                evidence("r1", key("s", "p"), "v"),
            )],
            history: None,
            current_revision: Some("R1".to_owned()),
            rule_revision: Some("rules-7".to_owned()),
            access: access(),
        }
    }

    #[test]
    fn clean_pack_is_both_answer_known_and_state_sufficient() {
        let report = assess_resumption(&clean_request()).expect("assess");
        assert!(report.answer_known());
        assert!(report.state_sufficient());
        assert!(matches!(
            report.current_answer,
            AnswerStatus::Known {
                level: JointLevel::CommonSnapshot { .. },
                ..
            }
        ));
        match &report.resumable_state {
            StateStatus::Sufficient { conditions } => {
                assert!(conditions.contains(&ResumptionCondition::FrontierBound {
                    revision: "R1".to_owned()
                }));
                assert!(
                    conditions.contains(&ResumptionCondition::RuleRevisionDeclared {
                        revision: "rules-7".to_owned()
                    })
                );
                assert!(conditions.contains(&ResumptionCondition::ScopeBound));
                assert!(conditions.contains(&ResumptionCondition::LanesCovered));
            }
            other => panic!("expected sufficient, got {other:?}"),
        }
        assert!(report.evidence_required.is_empty());
        assert!(report.preserve.is_empty());
    }

    #[test]
    fn known_answer_never_masquerades_as_sufficient_state() {
        // The headline distinction (Astra checkpoint 6): the answer is
        // established, but an unplaced fact record means a future question
        // on that key could not be answered from this pack.
        let mut request = clean_request();
        request.records.push(oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            EvidenceRecord {
                position: EvidencePosition::Unknown,
                ..evidence("r2", key("s", "future"), "later")
            },
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert!(!report.state_sufficient());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::AmbiguousEvidence {
                    entries: vec![(Lane::Beliefs, key("s", "future"))]
                }]
            }
        );
        assert_eq!(report.evidence_required.len(), 1);
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::Key(key("s", "future"))
        );
        assert_eq!(report.evidence_required[0].lane, Some(Lane::Beliefs));
    }

    #[test]
    fn incomplete_history_blocks_state_but_not_a_common_snapshot_answer() {
        let mut request = clean_request();
        request.history = Some(ChangeHistory {
            revisions: vec!["R1".to_owned()],
            changes: Vec::new(),
            complete: false,
        });
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::IncompleteHistory]
            }
        );
        assert_eq!(report.evidence_required[0].target, RequestTarget::History);
    }

    #[test]
    fn missing_frontier_is_reported_and_the_answer_discloses_it() {
        let mut request = clean_request();
        request.current_revision = None;
        let report = assess_resumption(&request).expect("assess");

        // The answer is known at the joint level, and its current facet
        // says plainly that no current revision was declared.
        assert_eq!(
            report.current_answer,
            AnswerStatus::Known {
                level: JointLevel::CommonSnapshot {
                    revision: "R1".to_owned()
                },
                current: CurrentFacet::Unavailable {
                    reason: UnknownReason::NoCurrentRevision
                },
            }
        );
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::MissingFrontier]
            }
        );
        assert_eq!(report.evidence_required[0].target, RequestTarget::Frontier);
    }

    #[test]
    fn stale_witness_requires_refresh_even_when_the_answer_is_current() {
        let mut request = clean_request();
        request.records.push(oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            EvidenceRecord {
                stale: true,
                ..evidence("r3", key("s", "other"), "old")
            },
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::StaleWitness {
                    record_ids: vec![LaneQualifiedId {
                        lane: Lane::Beliefs,
                        id: "r3".to_owned()
                    }]
                }]
            }
        );
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::Record(LaneQualifiedId {
                lane: Lane::Beliefs,
                id: "r3".to_owned()
            })
        );
    }

    #[test]
    fn unreadable_conclusion_lane_fails_closed_even_when_readable_evidence_supports() {
        let mut request = clean_request();
        request.required_lanes.push(Lane::Decisions);
        let report = assess_resumption(&request).expect("assess");

        // The readable belief lane supports the answer — and that is
        // exactly what must NOT be claimed (dossier follow-up 2).
        assert_eq!(
            report.current_answer,
            AnswerStatus::LaneUnreadable {
                lane: Lane::Decisions
            }
        );
        assert!(!report.answer_known());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::LaneUnreadable {
                    lane: Lane::Decisions
                }]
            }
        );
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::Lane(Lane::Decisions)
        );
    }

    #[test]
    fn readable_decision_lane_covers_the_conclusion() {
        let mut request = clean_request();
        request.required_lanes.push(Lane::Decisions);
        request.readable_lanes.push(Lane::Decisions);
        request.records.push(oriented(
            Lane::Decisions,
            RecordKind::Decision,
            Disposition::Evidence,
            evidence("d1", key("s", "decision"), "ship it"),
        ));
        request.answer.push(fact("s", "decision", "ship it"));
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert!(report.state_sufficient());
        assert!(matches!(
            report.resumable_state,
            StateStatus::Sufficient { .. }
        ));
    }

    #[test]
    fn rejected_alternatives_are_preserved_and_never_answer_evidence() {
        let mut request = clean_request();
        // A rejected alternative that would CONTRADICT the answer if it
        // leaked into evidence: it must not, and it must still be carried.
        request.records.push(oriented(
            Lane::MemoryItems,
            RecordKind::RejectedAlternative,
            Disposition::Evidence,
            evidence("rp1", key("s", "p"), "do-not-do"),
        ));
        request.records.push(oriented(
            Lane::MemoryItems,
            RecordKind::NegativeConstraint,
            Disposition::PreserveOnly,
            evidence("nc1", key("s", "policy"), "never"),
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(
            report.answer_known(),
            "conflicting rejected path must not refute the answer: {:?}",
            report.current_answer
        );
        assert!(report.evidence_required.is_empty());

        assert_eq!(report.preserve.len(), 2);
        assert_eq!(
            report.preserve[0].id,
            LaneQualifiedId {
                lane: Lane::MemoryItems,
                id: "rp1".to_owned()
            }
        );
        assert_eq!(report.preserve[0].id.to_string(), "memory_item/rp1");
        assert!(report.preserve[0].reason.contains("rejected alternative"));
        assert!(report.preserve[1].reason.contains("negative constraint"));
    }

    #[test]
    fn missing_rule_revision_blocks_derived_state() {
        let mut request = clean_request();
        request.rule_revision = None;
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::MissingRuleRevision]
            }
        );
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::RuleRevision
        );
    }

    #[test]
    fn broken_entity_binding_blocks_state_with_a_refreshable_target() {
        let mut request = clean_request();
        let mut foreign = evidence("x1", key("s", "foreign"), "v");
        foreign.scope = BTreeMap::from([("project".to_owned(), "other".to_owned())]);
        request.records.push(oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            foreign,
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(report.answer_known());
        assert_eq!(
            report.resumable_state,
            StateStatus::Insufficient {
                gaps: vec![StateGap::EntityBindingMismatch {
                    record_ids: vec![LaneQualifiedId {
                        lane: Lane::Beliefs,
                        id: "x1".to_owned()
                    }]
                }]
            }
        );
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::Record(LaneQualifiedId {
                lane: Lane::Beliefs,
                id: "x1".to_owned()
            })
        );
    }

    #[test]
    fn orientation_only_pack_reports_no_answer_but_can_still_be_sufficient() {
        let mut request = clean_request();
        request.answer = Vec::new();
        let report = assess_resumption(&request).expect("assess");

        assert_eq!(report.current_answer, AnswerStatus::NotRequested);
        assert!(!report.answer_known());
        assert!(report.state_sufficient());
        assert!(report.evidence_required.is_empty());
    }

    #[test]
    fn unsupported_answer_and_insufficient_state_are_reported_independently() {
        // Answer needs a value no record carries; state gaps are absent.
        let mut request = clean_request();
        request.answer = vec![fact("s", "p", "other-value")];
        let report = assess_resumption(&request).expect("assess");

        assert!(!report.answer_known());
        assert!(matches!(
            report.current_answer,
            AnswerStatus::NotSupported {
                claim: OverallClaim::Unsupported { .. }
            }
        ));
        // State is still sufficient: the pack is reusable, today's question
        // is simply not answered by it.
        assert!(report.state_sufficient());
    }

    #[test]
    fn ambiguous_key_in_two_lanes_requests_both_lanes() {
        // F-C1 / Ember pin C2: the same key ambiguous in Beliefs and Claims
        // must produce one request per lane. A lane-stripped gap rebuilt its
        // requests by first-match, so the Claims ambiguity could never
        // close and a requester could loop on evidence_required forever.
        let mut request = clean_request();
        request.records.push(oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            EvidenceRecord {
                position: EvidencePosition::Unknown,
                ..evidence("r-b", key("s", "both"), "beliefs-side")
            },
        ));
        request.records.push(oriented(
            Lane::Claims,
            RecordKind::Fact,
            Disposition::Evidence,
            EvidenceRecord {
                position: EvidencePosition::Unknown,
                ..evidence("r-c", key("s", "both"), "claims-side")
            },
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(!report.state_sufficient());
        let lanes: Vec<Lane> = report
            .evidence_required
            .iter()
            .map(|req| req.lane.expect("key requests are lane-qualified"))
            .collect();
        assert_eq!(lanes.len(), 2, "one request per ambiguous lane: {lanes:?}");
        assert!(lanes.contains(&Lane::Beliefs));
        assert!(lanes.contains(&Lane::Claims));
        assert!(report.evidence_required.iter().all(|req| matches!(
            req.target,
            RequestTarget::Key(ref k) if *k == key("s", "both")
        )));
    }

    #[test]
    fn ambiguous_claim_key_is_not_hijacked_by_a_known_belief_record() {
        // F-C1 / Ember pin C3: ambiguity isolated in Claims while a
        // known-position Beliefs record carries the same key and is listed
        // FIRST. The first-match rebuild picked the Beliefs lane and the
        // real gap never closed; the repaired gap keeps the lane beside
        // the key.
        let mut request = clean_request();
        request.records.push(oriented(
            Lane::Beliefs,
            RecordKind::Fact,
            Disposition::Evidence,
            evidence("r-known", key("s", "shared"), "known-beliefs"),
        ));
        request.records.push(oriented(
            Lane::Claims,
            RecordKind::Fact,
            Disposition::Evidence,
            EvidenceRecord {
                position: EvidencePosition::Unknown,
                ..evidence("r-amb", key("s", "shared"), "ambiguous-claims")
            },
        ));
        let report = assess_resumption(&request).expect("assess");

        assert!(!report.state_sufficient());
        assert_eq!(report.evidence_required.len(), 1);
        assert_eq!(report.evidence_required[0].lane, Some(Lane::Claims));
        assert_eq!(
            report.evidence_required[0].target,
            RequestTarget::Key(key("s", "shared"))
        );
    }
}
