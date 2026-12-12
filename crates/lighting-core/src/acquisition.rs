//! Economical evidence acquisition: the cheapest sufficient next
//! observation, priced over the real lesson predicate.
//!
//! LK-MIMO Phase M4. This is a shadow mechanism: it recommends, never
//! observes, and it evaluates value-of-information by exhaustive
//! deterministic replay over the *declared* probe domains using
//! [`crate::adaptive_lesson::LessonApplicability::assess`] itself — the
//! actual predicate, not a recreation of its behaviour (Astra checkpoint 3's
//! handoff: "where the actual predicate is available, use it directly").
//!
//! What it considers:
//!
//! - **Can the observation change the requested decision?** A field is
//!   relevant only if two probe outcomes, differing solely in that field,
//!   produce different projected verdicts somewhere in the joint space.
//!   Irrelevant fields are never recommended — a version probe cannot matter
//!   when the tool name alone already excludes the lesson.
//! - **Retrieval and verification costs** are caller-declared assumed units
//!   on each observation (not measured; labelled as assumed).
//! - **Missing prerequisites and exceptions** are ordinary `Fact`
//!   observations with present/absent domains.
//! - **Waiting is cheaper** when the cheapest relevant observation can be
//!   had by waiting for fresh information at a lower cost, and deferral is
//!   allowed.
//! - **Consulting is counterproductive** when a gate fails: authorization,
//!   scope, source currency or freshness stop the consultation before any
//!   verdict exists, and a superseded or stale lesson is determined without
//!   a single probe (the predicate returns early).
//!
//! The offer bit needs less information than the full typed verdict: a probe
//! that only separates `NotApplicable` from `NeedsReview` changes the reason
//! without changing the offer. [`DecisionKind`] lets the caller ask for
//! either, and [`AssessmentStatus::Assessed`] always carries the typed
//! verdict — a withheld offer never stands in for `NeedsReview`, an
//! explanation (`NotApplicable` with its reason) or authorization.
//!
//! Honest bounds, stated plainly:
//!
//! - Deterministic replay only. There is no adaptive policy, no frequency
//!   estimation and no bounded lookahead; Astra's sequential consult
//!   pricing (threshold policies, cooldowns) stays research until a
//!   measurement shows it beats this.
//! - "Determined" is determined *relative to the declared probe domains*: a
//!   value no observation can return is a value the mechanism cannot
//!   consider.
//! - Joint evaluation is bounded ([`MAX_JOINT_EVALS`]); larger spaces are
//!   refused rather than sampled.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::adaptive_lesson::{ApplicabilityContext, ApplicabilityVerdict, LessonApplicability};

/// Hard bound on probeable observations in one request.
pub const MAX_OBSERVATIONS: usize = 8;
/// Hard bound on caller-declared outcomes per observation (the unchanged
/// state is implicit and not counted here).
pub const MAX_PROBE_OUTCOMES: usize = 8;
/// Hard bound on joint assignments evaluated (product of per-field domain
/// sizes, unchanged state included).
pub const MAX_JOINT_EVALS: usize = 4096;

/// Input rejection for acquisition requests.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AcquisitionError {
    #[error("input exceeds the {what} bound of {limit}")]
    BoundExceeded { what: &'static str, limit: usize },
    #[error("joint evaluation space exceeds {limit} assignments")]
    JointTooLarge { limit: usize },
    #[error("probe outcome does not match its observation field")]
    OutcomeFieldMismatch,
    #[error("duplicate observation field")]
    DuplicateField,
    #[error("blank {0} in acquisition input")]
    BlankField(&'static str),
}

/// Which output the decision needs. The offer bit alone needs less
/// information than the full typed verdict with its reason (Astra
/// checkpoint 3: preserving reasons costs more probes than the bit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionKind {
    OfferBit,
    Verdict,
}

/// The probeable inputs of the real predicate.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Field {
    ToolName,
    ToolVersion,
    ObservedFailure,
    Fact(String),
}

/// One value a probe could return. Must match its observation's field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeOutcome {
    ToolName(String),
    ToolVersion(Option<String>),
    ObservedFailure(Option<String>),
    FactDeclared(String),
    FactRetracted(String),
}

impl ProbeOutcome {
    fn field(&self) -> Field {
        match self {
            ProbeOutcome::ToolName(_) => Field::ToolName,
            ProbeOutcome::ToolVersion(_) => Field::ToolVersion,
            ProbeOutcome::ObservedFailure(_) => Field::ObservedFailure,
            ProbeOutcome::FactDeclared(fact) | ProbeOutcome::FactRetracted(fact) => {
                Field::Fact(fact.clone())
            }
        }
    }

    fn blank_field(&self) -> Option<&'static str> {
        match self {
            ProbeOutcome::ToolName(name) if name.trim().is_empty() => Some("tool name"),
            ProbeOutcome::ToolVersion(Some(version)) if version.trim().is_empty() => {
                Some("tool version")
            }
            ProbeOutcome::ObservedFailure(Some(code)) if code.trim().is_empty() => {
                Some("observed failure")
            }
            ProbeOutcome::FactDeclared(fact) | ProbeOutcome::FactRetracted(fact)
                if fact.trim().is_empty() =>
            {
                Some("fact")
            }
            _ => None,
        }
    }
}

/// A genuinely external observation with its assumed cost (retrieval and
/// verification combined, in caller-defined units — assumed, not measured).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub field: Field,
    pub cost: u64,
    /// Cost of learning the same value by waiting for fresh information
    /// instead of probing now; `None` means this observation cannot be
    /// waited for.
    #[serde(default)]
    pub via_wait: Option<u64>,
    /// Values the probe could return. The unchanged (still-unknown) state is
    /// always an implicit extra outcome.
    pub domain: Vec<ProbeOutcome>,
}

/// The partial task context: known fields are fixed, unknown fields stay
/// absent until observed. Absence follows the predicate's own semantics —
/// an absent observed failure is unknown, never a match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialContext {
    pub task_cue: String,
    pub tool_name: Option<String>,
    pub tool_version: Option<String>,
    pub declared_facts: Vec<String>,
    pub observed_failure: Option<String>,
}

/// Pre-assessment gates the predicate cannot see. Authorization is separate
/// because it must not disclose lesson information at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gates {
    pub authorized: bool,
    pub in_scope: bool,
    pub source_current: bool,
    pub fresh: bool,
}

/// Which non-authorization gate stopped the consultation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gate {
    Scope,
    Source,
    Freshness,
}

/// The question: what should be observed next, if anything?
#[derive(Clone, Debug)]
pub struct AcquisitionRequest {
    pub lesson: LessonApplicability,
    pub partial: PartialContext,
    pub observations: Vec<Observation>,
    pub decision: DecisionKind,
    /// Whether the decision may be deferred to wait for fresh information.
    pub defer_allowed: bool,
    pub gates: Gates,
}

/// The typed status of the current assessment — never a bare boolean.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssessmentStatus {
    /// The predicate ran: the full typed verdict decides what "offered"
    /// means. `offered` is a convenience view of `Applicable` only; it is
    /// never shown without the verdict beside it.
    Assessed {
        verdict: ApplicabilityVerdict,
        offered: bool,
    },
    /// Access was not established: no assessment ran and no lesson
    /// information is disclosed.
    AuthorizationBlocked,
    /// A non-authorization gate stopped the consultation before any verdict.
    Skipped { gate: Gate },
}

/// A decision-relevant observation with its price, cheapest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricedObservation {
    pub field: Field,
    pub cost: u64,
    pub via_wait: Option<u64>,
}

/// The recommended next action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recommendation {
    /// No declared observation can change the requested decision.
    DecideNow,
    Probe {
        field: Field,
        cost: u64,
    },
    /// Fresh information is expected and waiting is cheaper than probing.
    Wait {
        field: Field,
        cost: u64,
    },
}

/// The four-way report: typed status, determination, recommendation, and the
/// decision-relevant observations that remain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcquisitionReport {
    pub status: AssessmentStatus,
    /// True when the requested decision cannot change under any declared
    /// probe (relative to the declared domains).
    pub determined: bool,
    /// `None` while a gate blocks consultation.
    pub recommendation: Option<Recommendation>,
    /// Decision-relevant observations, cheapest first — the sufficient set
    /// for this decision kind under one-step-free exhaustive replay.
    pub relevant: Vec<PricedObservation>,
}

impl AcquisitionReport {
    /// The offered bit when an assessment ran, `None` when gated.
    pub fn answer_offered(&self) -> Option<bool> {
        match &self.status {
            AssessmentStatus::Assessed { offered, .. } => Some(*offered),
            _ => None,
        }
    }
}

fn assess(partial: &PartialContext, lesson: &LessonApplicability) -> ApplicabilityVerdict {
    let facts: Vec<&str> = partial.declared_facts.iter().map(String::as_str).collect();
    let tool = partial
        .tool_name
        .as_deref()
        .map(|name| (name, partial.tool_version.as_deref()));
    lesson.assess(&ApplicabilityContext {
        task_cue: &partial.task_cue,
        tool,
        facts: &facts,
        observed_failure: partial.observed_failure.as_deref(),
    })
}

fn apply(partial: &PartialContext, outcome: &ProbeOutcome) -> PartialContext {
    let mut next = partial.clone();
    match outcome {
        ProbeOutcome::ToolName(name) => next.tool_name = Some(name.clone()),
        ProbeOutcome::ToolVersion(version) => next.tool_version = version.clone(),
        ProbeOutcome::ObservedFailure(code) => next.observed_failure = code.clone(),
        ProbeOutcome::FactDeclared(fact) => {
            if !next.declared_facts.iter().any(|present| present == fact) {
                next.declared_facts.push(fact.clone());
            }
        }
        ProbeOutcome::FactRetracted(fact) => {
            next.declared_facts.retain(|present| present != fact);
        }
    }
    next
}

fn project_differs(
    left: &ApplicabilityVerdict,
    right: &ApplicabilityVerdict,
    kind: DecisionKind,
) -> bool {
    match kind {
        DecisionKind::OfferBit => {
            (left == &ApplicabilityVerdict::Applicable)
                != (right == &ApplicabilityVerdict::Applicable)
        }
        DecisionKind::Verdict => left != right,
    }
}

fn validate(request: &AcquisitionRequest) -> Result<(), AcquisitionError> {
    if request.observations.len() > MAX_OBSERVATIONS {
        return Err(AcquisitionError::BoundExceeded {
            what: "observations",
            limit: MAX_OBSERVATIONS,
        });
    }
    let mut seen: Vec<&Field> = Vec::with_capacity(request.observations.len());
    let mut total: usize = 1;
    for observation in &request.observations {
        if !seen.contains(&&observation.field) {
            seen.push(&observation.field);
        } else {
            return Err(AcquisitionError::DuplicateField);
        }
        if let Field::Fact(fact) = &observation.field
            && fact.trim().is_empty()
        {
            return Err(AcquisitionError::BlankField("fact field"));
        }
        if observation.domain.len() > MAX_PROBE_OUTCOMES {
            return Err(AcquisitionError::BoundExceeded {
                what: "probe domain",
                limit: MAX_PROBE_OUTCOMES,
            });
        }
        for outcome in &observation.domain {
            if outcome.field() != observation.field {
                return Err(AcquisitionError::OutcomeFieldMismatch);
            }
            if let Some(field) = outcome.blank_field() {
                return Err(AcquisitionError::BlankField(field));
            }
        }
        total = total.saturating_mul(1 + observation.domain.len());
    }
    if total > MAX_JOINT_EVALS {
        return Err(AcquisitionError::JointTooLarge {
            limit: MAX_JOINT_EVALS,
        });
    }
    Ok(())
}

fn blocked(status: AssessmentStatus) -> AcquisitionReport {
    AcquisitionReport {
        status,
        determined: false,
        recommendation: None,
        relevant: Vec::new(),
    }
}

/// Recommend the cheapest sufficient next observation by exhaustive
/// deterministic replay over the declared probe domains, using the real
/// lesson predicate for every evaluation. Fail-closed: gates answer before
/// assessment, and no declared domain means no claim.
pub fn recommend_observation(
    request: &AcquisitionRequest,
) -> Result<AcquisitionReport, AcquisitionError> {
    validate(request)?;

    if !request.gates.authorized {
        return Ok(blocked(AssessmentStatus::AuthorizationBlocked));
    }
    let skipped = if !request.gates.in_scope {
        Some(Gate::Scope)
    } else if !request.gates.source_current {
        Some(Gate::Source)
    } else if !request.gates.fresh {
        Some(Gate::Freshness)
    } else {
        None
    };
    if let Some(gate) = skipped {
        return Ok(blocked(AssessmentStatus::Skipped { gate }));
    }

    // Mixed-radix joint space: index 0 of each field is the unchanged
    // (still-unknown) state, 1.. are the declared outcomes.
    let counts: Vec<usize> = request
        .observations
        .iter()
        .map(|observation| 1 + observation.domain.len())
        .collect();
    let total: usize = counts.iter().product();
    let mut strides = vec![1usize; counts.len()];
    for index in (0..counts.len().saturating_sub(1)).rev() {
        strides[index] = strides[index + 1] * counts[index + 1];
    }

    let mut verdicts: Vec<ApplicabilityVerdict> = Vec::with_capacity(total);
    for code in 0..total {
        let mut partial = request.partial.clone();
        for (index, observation) in request.observations.iter().enumerate() {
            let position = (code / strides[index]) % counts[index];
            if position > 0 {
                partial = apply(&partial, &observation.domain[position - 1]);
            }
        }
        verdicts.push(assess(&partial, &request.lesson));
    }

    // Relevance: a field matters exactly when varying only it can change the
    // requested projection somewhere in the joint space.
    let mut relevant = vec![false; request.observations.len()];
    for code in 0..total {
        for field in 0..request.observations.len() {
            if relevant[field] {
                continue;
            }
            let position = (code / strides[field]) % counts[field];
            for candidate in 0..counts[field] {
                if candidate == position {
                    continue;
                }
                let alternate = code - position * strides[field] + candidate * strides[field];
                if project_differs(&verdicts[code], &verdicts[alternate], request.decision) {
                    relevant[field] = true;
                    break;
                }
            }
        }
    }

    let baseline = verdicts[0].clone();
    let status = AssessmentStatus::Assessed {
        offered: matches!(baseline, ApplicabilityVerdict::Applicable),
        verdict: baseline,
    };
    let determined = !relevant.iter().any(|is_relevant| *is_relevant);

    let mut priced: Vec<PricedObservation> = request
        .observations
        .iter()
        .enumerate()
        .filter(|(index, _)| relevant[*index])
        .map(|(_, observation)| PricedObservation {
            field: observation.field.clone(),
            cost: observation.cost,
            via_wait: observation.via_wait,
        })
        .collect();
    priced.sort_by(|left, right| {
        left.cost
            .cmp(&right.cost)
            .then_with(|| left.field.cmp(&right.field))
    });

    let recommendation = if determined {
        Some(Recommendation::DecideNow)
    } else {
        let cheapest = priced.first().expect("not determined implies relevant");
        if request.defer_allowed && cheapest.via_wait.is_some_and(|wait| wait < cheapest.cost) {
            Some(Recommendation::Wait {
                field: cheapest.field.clone(),
                cost: cheapest.via_wait.expect("checked above"),
            })
        } else {
            Some(Recommendation::Probe {
                field: cheapest.field.clone(),
                cost: cheapest.cost,
            })
        }
    };

    Ok(AcquisitionReport {
        status,
        determined,
        recommendation,
        relevant: priced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const FIXTURE: &str =
        include_str!("../../../fixtures/adaptive-lesson/lesson-applicability-v1.json");
    const FAILURE: &str = "doctor-fails-without-path";
    const OTHER_FAILURE: &str = "doctor-plugin-missing";
    const FULL_CUE: &str = "lantern doctor fails path embedded";
    const PARTIAL_CUE: &str =
        "diagnostic aborts when the path argument is missing for the embedded store";

    #[derive(Deserialize)]
    struct Fixture {
        lessons: Vec<LessonEntry>,
    }

    #[derive(Deserialize)]
    struct LessonEntry {
        applicability: LessonApplicability,
    }

    fn lesson() -> LessonApplicability {
        serde_json::from_str::<Fixture>(FIXTURE)
            .expect("fixture parses")
            .lessons
            .remove(0)
            .applicability
    }

    fn open_gates() -> Gates {
        Gates {
            authorized: true,
            in_scope: true,
            source_current: true,
            fresh: true,
        }
    }

    /// Everything known and matching: the baseline is Applicable.
    fn known_good_partial() -> PartialContext {
        PartialContext {
            task_cue: FULL_CUE.to_owned(),
            tool_name: Some("lantern".to_owned()),
            tool_version: Some("3.3.0".to_owned()),
            declared_facts: vec!["embedded-store".to_owned()],
            observed_failure: Some(FAILURE.to_owned()),
        }
    }

    fn request(
        partial: PartialContext,
        observations: Vec<Observation>,
        decision: DecisionKind,
    ) -> AcquisitionRequest {
        AcquisitionRequest {
            lesson: lesson(),
            partial,
            observations,
            decision,
            defer_allowed: false,
            gates: open_gates(),
        }
    }

    fn tool_version_observation(cost: u64, versions: Vec<Option<&str>>) -> Observation {
        Observation {
            field: Field::ToolVersion,
            cost,
            via_wait: None,
            domain: versions
                .into_iter()
                .map(|version| ProbeOutcome::ToolVersion(version.map(str::to_owned)))
                .collect(),
        }
    }

    fn failure_observation(cost: u64, codes: Vec<Option<&str>>) -> Observation {
        Observation {
            field: Field::ObservedFailure,
            cost,
            via_wait: None,
            domain: codes
                .into_iter()
                .map(|code| ProbeOutcome::ObservedFailure(code.map(str::to_owned)))
                .collect(),
        }
    }

    fn exception_observation(cost: u64) -> Observation {
        Observation {
            field: Field::Fact("remote-store".to_owned()),
            cost,
            via_wait: None,
            domain: vec![ProbeOutcome::FactDeclared("remote-store".to_owned())],
        }
    }

    /// Version unknown and failure unknown — the compound case Astra's
    /// handoff required: missing failure plus unknown version.
    fn unknown_version_and_failure() -> PartialContext {
        PartialContext {
            tool_version: None,
            observed_failure: None,
            ..known_good_partial()
        }
    }

    #[test]
    fn applicable_lesson_is_offered_with_no_probes() {
        let report = recommend_observation(&request(
            known_good_partial(),
            Vec::new(),
            DecisionKind::OfferBit,
        ))
        .expect("assess");
        assert_eq!(
            report.status,
            AssessmentStatus::Assessed {
                verdict: ApplicabilityVerdict::Applicable,
                offered: true,
            }
        );
        assert!(report.determined);
        assert_eq!(report.recommendation, Some(Recommendation::DecideNow));
        assert!(report.relevant.is_empty());
        assert_eq!(report.answer_offered(), Some(true));
    }

    #[test]
    fn offer_bit_needs_less_information_than_the_full_verdict() {
        // The probe domains can never reach a matching version, so the offer
        // bit is settled — while the typed verdict still distinguishes
        // ToolVersionUnknown from ToolVersionMismatch.
        let observations = vec![
            tool_version_observation(8, vec![Some("4.0.1")]),
            failure_observation(1, vec![Some(OTHER_FAILURE)]),
        ];

        let offer = recommend_observation(&request(
            unknown_version_and_failure(),
            observations.clone(),
            DecisionKind::OfferBit,
        ))
        .expect("assess");
        assert!(offer.determined);
        assert_eq!(offer.recommendation, Some(Recommendation::DecideNow));
        assert!(offer.relevant.is_empty());
        assert_eq!(offer.answer_offered(), Some(false));
        // The withheld bit never stands in for the reason: the typed verdict
        // travels beside it.
        assert_eq!(
            offer.status,
            AssessmentStatus::Assessed {
                verdict: ApplicabilityVerdict::NotApplicable(
                    crate::adaptive_lesson::NotApplicableReason::ToolVersionUnknown {
                        required: "3.3.0".to_owned()
                    }
                ),
                offered: false,
            }
        );

        let verdict = recommend_observation(&request(
            unknown_version_and_failure(),
            observations,
            DecisionKind::Verdict,
        ))
        .expect("assess");
        assert!(!verdict.determined);
        // The failure probe cannot matter while the version is unknown (the
        // predicate checks the tool first): only the version is relevant.
        assert_eq!(
            verdict.relevant,
            vec![PricedObservation {
                field: Field::ToolVersion,
                cost: 8,
                via_wait: None,
            }]
        );
        assert_eq!(
            verdict.recommendation,
            Some(Recommendation::Probe {
                field: Field::ToolVersion,
                cost: 8,
            })
        );
    }

    #[test]
    fn missing_failure_and_unknown_version_both_matter_and_the_cheapest_goes_first() {
        // Observations are listed version-first (the "first reported missing
        // field" baseline): the mechanism must still pick the cheaper
        // failure probe.
        let observations = vec![
            tool_version_observation(8, vec![Some("3.3.0"), Some("4.0.1")]),
            failure_observation(1, vec![Some(FAILURE), Some(OTHER_FAILURE)]),
        ];

        let verdict = recommend_observation(&request(
            unknown_version_and_failure(),
            observations.clone(),
            DecisionKind::Verdict,
        ))
        .expect("assess");
        assert!(!verdict.determined);
        assert_eq!(
            verdict.relevant,
            vec![
                PricedObservation {
                    field: Field::ObservedFailure,
                    cost: 1,
                    via_wait: None,
                },
                PricedObservation {
                    field: Field::ToolVersion,
                    cost: 8,
                    via_wait: None,
                },
            ]
        );
        assert_eq!(
            verdict.recommendation,
            Some(Recommendation::Probe {
                field: Field::ObservedFailure,
                cost: 1,
            })
        );

        // With the full domain the offer bit can flip to Applicable, so it
        // needs the same information here.
        let offer = recommend_observation(&request(
            unknown_version_and_failure(),
            observations,
            DecisionKind::OfferBit,
        ))
        .expect("assess");
        assert!(!offer.determined);
        assert_eq!(
            offer.recommendation,
            Some(Recommendation::Probe {
                field: Field::ObservedFailure,
                cost: 1,
            })
        );
    }

    #[test]
    fn exception_probe_matters_for_the_verdict_but_not_the_offer_bit() {
        // Partial cues: both outcomes withhold the offer (ExceptionHit and
        // PartialCueMatch), but only the verdict distinguishes them.
        let partial = PartialContext {
            task_cue: PARTIAL_CUE.to_owned(),
            ..known_good_partial()
        };

        let offer = recommend_observation(&request(
            partial.clone(),
            vec![exception_observation(2)],
            DecisionKind::OfferBit,
        ))
        .expect("assess");
        assert!(offer.determined);
        assert_eq!(offer.answer_offered(), Some(false));
        assert!(offer.relevant.is_empty());

        let verdict = recommend_observation(&request(
            partial,
            vec![exception_observation(2)],
            DecisionKind::Verdict,
        ))
        .expect("assess");
        assert!(!verdict.determined);
        assert_eq!(
            verdict.recommendation,
            Some(Recommendation::Probe {
                field: Field::Fact("remote-store".to_owned()),
                cost: 2,
            })
        );
    }

    #[test]
    fn waiting_is_recommended_only_when_cheaper_and_deferral_is_allowed() {
        let mut waiting_failure = failure_observation(5, vec![Some(FAILURE)]);
        waiting_failure.via_wait = Some(2);
        let observations = vec![
            tool_version_observation(8, vec![Some("3.3.0")]),
            waiting_failure,
        ];

        let mut deferred = request(
            unknown_version_and_failure(),
            observations.clone(),
            DecisionKind::OfferBit,
        );
        deferred.defer_allowed = true;
        let report = recommend_observation(&deferred).expect("assess");
        assert_eq!(
            report.recommendation,
            Some(Recommendation::Wait {
                field: Field::ObservedFailure,
                cost: 2,
            })
        );

        let immediate = request(
            unknown_version_and_failure(),
            observations,
            DecisionKind::OfferBit,
        );
        let report = recommend_observation(&immediate).expect("assess");
        assert_eq!(
            report.recommendation,
            Some(Recommendation::Probe {
                field: Field::ObservedFailure,
                cost: 5,
            })
        );
    }

    #[test]
    fn authorization_blocks_before_any_lesson_disclosure() {
        let mut blocked = request(
            known_good_partial(),
            vec![failure_observation(1, vec![Some(FAILURE)])],
            DecisionKind::Verdict,
        );
        blocked.gates.authorized = false;
        let report = recommend_observation(&blocked).expect("assess");
        assert_eq!(report.status, AssessmentStatus::AuthorizationBlocked);
        assert_eq!(report.recommendation, None);
        assert!(!report.determined);
        assert!(report.relevant.is_empty());

        // No existence bits: the lesson's failure code never appears.
        let rendered = serde_json::to_string(&report).expect("serializes");
        assert!(!rendered.contains(FAILURE));
        assert!(!rendered.contains("lantern doctor"));
    }

    #[test]
    fn scope_source_and_freshness_gates_skip_consultation() {
        type GateMutation = (fn(&mut Gates), Gate);
        let mutations: [GateMutation; 3] = [
            (|gates: &mut Gates| gates.in_scope = false, Gate::Scope),
            (
                |gates: &mut Gates| gates.source_current = false,
                Gate::Source,
            ),
            (|gates: &mut Gates| gates.fresh = false, Gate::Freshness),
        ];
        for (mutate, expected) in mutations {
            let mut blocked = request(
                known_good_partial(),
                vec![failure_observation(1, vec![Some(FAILURE)])],
                DecisionKind::Verdict,
            );
            mutate(&mut blocked.gates);
            let report = recommend_observation(&blocked).expect("assess");
            assert_eq!(report.status, AssessmentStatus::Skipped { gate: expected });
            assert_eq!(report.recommendation, None);
        }
    }

    #[test]
    fn superseded_lesson_is_determined_without_a_single_probe() {
        let mut stale_lesson = lesson();
        stale_lesson.superseded_by = Some("lesson-doctor-400".to_owned());
        let mut request = request(
            unknown_version_and_failure(),
            vec![
                tool_version_observation(8, vec![Some("3.3.0")]),
                failure_observation(1, vec![Some(FAILURE)]),
            ],
            DecisionKind::Verdict,
        );
        request.lesson = stale_lesson;
        let report = recommend_observation(&request).expect("assess");

        // Consulting experience is counterproductive: the predicate returns
        // early and no observation can change that.
        assert!(report.determined);
        assert_eq!(report.recommendation, Some(Recommendation::DecideNow));
        assert!(report.relevant.is_empty());
        assert_eq!(
            report.status,
            AssessmentStatus::Assessed {
                verdict: ApplicabilityVerdict::NotApplicable(
                    crate::adaptive_lesson::NotApplicableReason::Superseded {
                        superseded_by: "lesson-doctor-400".to_owned()
                    }
                ),
                offered: false,
            }
        );
    }

    #[test]
    fn needs_review_is_never_collapsed_into_a_bare_withheld_offer() {
        // All cues match and the version is known, but no failure was
        // observed: the predicate says NeedsReview, not "no".
        let partial = PartialContext {
            observed_failure: None,
            ..known_good_partial()
        };
        let report = recommend_observation(&request(
            partial,
            vec![failure_observation(1, vec![Some(OTHER_FAILURE)])],
            DecisionKind::OfferBit,
        ))
        .expect("assess");

        assert!(report.determined);
        assert_eq!(report.answer_offered(), Some(false));
        assert_eq!(
            report.status,
            AssessmentStatus::Assessed {
                verdict: ApplicabilityVerdict::NeedsReview(
                    crate::adaptive_lesson::NeedsReviewReason::MissingObservedFailure {
                        required: FAILURE.to_owned()
                    }
                ),
                offered: false,
            }
        );
    }

    #[test]
    fn joint_space_is_refused_rather_than_sampled() {
        // Eight fact observations with two outcomes each: 3^8 = 6561
        // assignments, over the bound.
        let observations: Vec<Observation> = (0..MAX_OBSERVATIONS)
            .map(|index| Observation {
                field: Field::Fact(format!("fact-{index}")),
                cost: 1,
                via_wait: None,
                domain: vec![
                    ProbeOutcome::FactDeclared(format!("fact-{index}")),
                    ProbeOutcome::FactRetracted(format!("fact-{index}")),
                ],
            })
            .collect();
        let error = recommend_observation(&request(
            known_good_partial(),
            observations,
            DecisionKind::Verdict,
        ))
        .expect_err("must refuse");
        assert_eq!(
            error,
            AcquisitionError::JointTooLarge {
                limit: MAX_JOINT_EVALS
            }
        );
    }

    #[test]
    fn duplicate_fields_and_mismatched_outcomes_are_rejected() {
        let duplicate = request(
            known_good_partial(),
            vec![
                failure_observation(1, vec![Some(FAILURE)]),
                failure_observation(2, vec![Some(OTHER_FAILURE)]),
            ],
            DecisionKind::Verdict,
        );
        assert_eq!(
            recommend_observation(&duplicate).expect_err("must refuse"),
            AcquisitionError::DuplicateField
        );

        let mismatched = request(
            known_good_partial(),
            vec![Observation {
                field: Field::ToolVersion,
                cost: 1,
                via_wait: None,
                domain: vec![ProbeOutcome::ObservedFailure(Some(FAILURE.to_string()))],
            }],
            DecisionKind::Verdict,
        );
        assert_eq!(
            recommend_observation(&mismatched).expect_err("must refuse"),
            AcquisitionError::OutcomeFieldMismatch
        );
    }

    #[test]
    fn recommendations_are_deterministic() {
        let observations = vec![
            tool_version_observation(8, vec![Some("3.3.0"), Some("4.0.1")]),
            failure_observation(1, vec![Some(FAILURE), Some(OTHER_FAILURE)]),
        ];
        let first = recommend_observation(&request(
            unknown_version_and_failure(),
            observations.clone(),
            DecisionKind::Verdict,
        ))
        .expect("assess");
        let second = recommend_observation(&request(
            unknown_version_and_failure(),
            observations,
            DecisionKind::Verdict,
        ))
        .expect("assess");
        assert_eq!(first, second);
    }
}
