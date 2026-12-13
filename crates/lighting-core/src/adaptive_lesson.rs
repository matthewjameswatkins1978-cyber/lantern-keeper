//! Structured applicability for adaptive lessons (LK-14).
//!
//! A lesson is an ordinary [`crate::MemoryItem`] of kind `Lesson` or
//! `NegativeConstraint`. Its *prose* content is never parsed here: no global
//! pattern heuristic over free text, and specifically no attempt to detect
//! negation or quotation in prose. Cue tokens are hints only. A lesson that
//! declares a `required_failure` code is applicable only when the task
//! context presents that exact observed-failure code; absence or unknown
//! yields [`ApplicabilityVerdict::NeedsReview`].
//!
//! Likewise, a recorded verified outcome is never trusted from text alone:
//! `Applicable` additionally requires an [`OutcomeEvidence`] link (an
//! attributed source/receipt handle). The predicate checks only that the
//! link is present and well-formed; it does not claim verification, and
//! compiler wiring (PR-B) MUST verify the handle as a mandatory gate before
//! offering an `Applicable` lesson. Whether
//! the handle genuinely verifies the outcome is decided at the
//! capture/compile boundary by the caller, preserving the `MemoryItem`
//! source authority.
//!
//! This module is pure: no I/O, no store access, no inference. Wiring into
//! the context compiler (after scope/holder authorization) is a separate,
//! service-side slice; this module owns only the predicate and its types.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Bounds for applicability metadata. Records exceeding them are malformed
/// and fail closed to `NeedsReview`.
pub const MAX_TRIGGER_CUES: usize = 16;
pub const MAX_LIST_ITEMS: usize = 32;
pub const MAX_CUE_LEN: usize = 64;
pub const MAX_FACT_LEN: usize = 128;
pub const MAX_FAILURE_CODE_LEN: usize = 128;
pub const MAX_ACTOR_LEN: usize = 128;
pub const MAX_EVIDENCE_HANDLE_LEN: usize = 256;
pub const MAX_FAILURE_CONDITION_LEN: usize = 1024;
pub const MAX_TOOL_NAME_LEN: usize = 128;
pub const MAX_TOOL_VERSION_LEN: usize = 64;
pub const MAX_SUPERSEDED_BY_LEN: usize = 256;
pub const MAX_STALE_REASON_LEN: usize = 512;
/// Caller-context bounds enforced by `assess` before any scanning work.
pub const MAX_CONTEXT_CUE_LEN: usize = 8192;
pub const MAX_CONTEXT_FACTS: usize = 256;

/// Structured applicability attached to a lesson `MemoryItem`.
///
/// `None` on the item means an unstructured/legacy lesson: no applicability
/// claim is made here and the predicate is not consulted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonApplicability {
    /// Failure-condition cue hints. Every cue must appear in the task cue
    /// (token-boundary, case-insensitive). Single tokens only. Cues are
    /// hints, not evidence: a look-alike, negation, quotation, or historical
    /// mention can satisfy every cue, which is why `required_failure` gates
    /// applicability separately.
    pub trigger_cues: Vec<String>,
    /// The failure condition in the lesson author's words. Advisory context
    /// for reviewers; the predicate never parses it.
    pub failure_condition: String,
    /// Exact observed-failure code that must be declared in the task
    /// context (e.g. `"doctor-fails-without-path"`). `None` means the
    /// author declares no observed-failure requirement.
    #[serde(default)]
    pub required_failure: Option<String>,
    /// Tool name/version scope, if the lesson is version-scoped.
    pub tool_requirement: Option<ToolRequirement>,
    /// Facts that must all be declared in the task context.
    pub prerequisites: Vec<String>,
    /// Facts that disqualify the lesson when any one is declared.
    pub exceptions: Vec<String>,
    /// The outcome the preventive rule produced when applied, in words.
    pub verified_outcome: Option<String>,
    /// Evidence link for the outcome: who/what it is attributed to and the
    /// source or receipt handle. Presence is required for `Applicable`;
    /// this predicate does not itself verify the handle.
    #[serde(default)]
    pub outcome_evidence: Option<OutcomeEvidence>,
    /// The circumstances this lesson's outcome was verified under.
    ///
    /// Absent means the lesson predates circumstance recording and makes no drift claim - unknown,
    /// not 'unchanged'. Present means: if a recorded fact is no longer declared, the situation has
    /// changed and the lesson is not offered on the strength of evidence produced elsewhere. This
    /// can only downgrade Applicable to NeedsReview; it never promotes and never asserts a fact is
    /// false, only that it is no longer stated.
    #[serde(default)]
    pub verified_under: Option<VerifiedUnder>,
    /// Monotonic revision of this lesson.
    pub revision: u32,
    /// Set when a corrected successor replaces this lesson.
    pub superseded_by: Option<String>,
    /// Set when the lesson is known stale (with the reason).
    pub stale_reason: Option<String>,
}

/// Attributable evidence link for a lesson's verified outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeEvidence {
    /// Actor, source, or receipt issuer the outcome is attributed to.
    pub attributed_to: String,
    /// Source id or receipt handle where the outcome is recorded.
    pub evidence_handle: String,
}

/// The circumstances a lesson's outcome was verified under.
///
/// Facts only: tool and version already have their own field with their own refusal reasons, and
/// duplicating them here would create two sources of truth for one question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedUnder {
    pub facts: Vec<String>,
}

/// A lesson applies only to an exact tool name and, when pinned, version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRequirement {
    pub name: String,
    /// Exact declared version string, e.g. `"3.3.0"`. Comparison is exact
    /// string equality after trimming; there is no range semantics.
    pub version: Option<String>,
}

/// What a task declares about itself. All fields are structured: the
/// predicate reads nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplicabilityContext<'a> {
    /// Free-text task cue, tokenised on non-alphanumeric boundaries.
    /// Cue overlap is a hint only and never sufficient evidence.
    pub task_cue: &'a str,
    /// `(tool name, declared version)` for the tool in use, when declared.
    pub tool: Option<(&'a str, Option<&'a str>)>,
    /// Facts the task declares as met, compared case-insensitively.
    pub facts: &'a [&'a str],
    /// The observed failure code declared for this task, when one has
    /// actually been observed. Absence is unknown, not a match.
    pub observed_failure: Option<&'a str>,
}

/// Typed verdict. Never a bare boolean: exclusions carry their reason so a
/// caller can disclose *why* a lesson was not offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplicabilityVerdict {
    Applicable,
    NotApplicable(NotApplicableReason),
    NeedsReview(NeedsReviewReason),
}

/// Why a lesson must not be offered for this task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotApplicableReason {
    /// No trigger cue overlaps the task cue at all.
    NoCueMatch,
    /// The task tool is a different tool than the lesson is scoped to.
    ToolMismatch { required: String, actual: String },
    /// The task declares no version for a version-pinned lesson.
    /// Unknown is never treated as matching.
    ToolVersionUnknown { required: String },
    /// The declared version differs from the pinned version.
    ToolVersionMismatch { required: String, actual: String },
    /// A prerequisite fact is not declared by the task.
    UnmetPrerequisite { prerequisite: String },
    /// A declared fact is one of the lesson's exceptions.
    ExceptionHit { exception: String },
    /// The declared observed failure is a different failure than required.
    ObservedFailureMismatch { required: String, actual: String },
    /// A corrected successor replaces this lesson.
    Superseded { superseded_by: String },
    /// The lesson is recorded stale.
    Stale { reason: String },
}

/// Why a lesson cannot be auto-offered nor auto-rejected: a human or a
/// follow-up check must decide.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NeedsReviewReason {
    /// Some but not all trigger cues overlap: a look-alike task. Lexical
    /// overlap alone never yields `Applicable` (the LK-13 baseline gap).
    PartialCueMatch {
        matched_cues: Vec<String>,
        missing_cues: Vec<String>,
    },
    /// All cues matched but no observed failure was declared, so there is
    /// no evidence this failure is actually occurring (as opposed to a
    /// negation, quotation, documentation example, or historical mention).
    MissingObservedFailure { required: String },
    /// The lesson records no verified outcome text.
    UnverifiedOutcome,
    /// The outcome text carries no attributable evidence link, so the
    /// predicate cannot treat it as evidence-backed.
    OutcomeEvidenceMissing,
    /// The applicability record itself is malformed.
    InvalidApplicability { detail: String },
    /// The lesson declares no required observed-failure condition, so
    /// there is no explicit condition to gate on. Fail-closed: an
    /// unconditioned lesson (including legacy records that predate the
    /// gate) is never `Applicable`. Preventive lessons may later use a
    /// typed trusted condition instead of an observed failure.
    RequiredFailureUndeclared,
    /// A fact recorded when the lesson was verified is no longer declared by the task: the
    /// circumstances have changed, so the lesson's evidence was produced elsewhere.
    ///
    /// A review verdict rather than a rejection: absence of a declaration is not proof the fact is
    /// false - the task may have stopped declaring something it still satisfies. Offering the
    /// lesson silently would be worse than asking, and rejecting it outright would discard a lesson
    /// that may still hold.
    EnvironmentFactGone { fact: String },
}

/// Why a [`LessonApplicability`] record is malformed.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LessonApplicabilityError {
    #[error("lesson applicability must declare at least one trigger cue")]
    EmptyTriggerCues,
    #[error("lesson applicability contains a blank entry: {0}")]
    BlankEntry(&'static str),
    #[error("lesson applicability declares duplicate trigger cues")]
    DuplicateTriggerCues,

    #[error("trigger cue must be a single ASCII alphanumeric/underscore token")]
    InvalidCue,
    #[error("{0} exceeds the bounded metadata limit")]
    ExceedsBound(&'static str),
}

fn normalized(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn cue_tokens(cue: &str) -> Vec<String> {
    cue.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|token| !token.is_empty())
        .map(normalized)
        .collect()
}

fn fact_present(facts: &[&str], wanted: &str) -> bool {
    let wanted = normalized(wanted);
    facts.iter().any(|fact| normalized(fact) == wanted)
}

fn is_single_token(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_whitespace)
}

fn check_bounded(
    value: &str,
    field: &'static str,
    max: usize,
) -> Result<(), LessonApplicabilityError> {
    if value.trim().is_empty() {
        return Err(LessonApplicabilityError::BlankEntry(field));
    }
    if value.len() > max {
        return Err(LessonApplicabilityError::ExceedsBound(field));
    }
    Ok(())
}

impl LessonApplicability {
    /// Structural validation. An invalid record must never be applicable.
    pub fn validate(&self) -> Result<(), LessonApplicabilityError> {
        if self.trigger_cues.is_empty() {
            return Err(LessonApplicabilityError::EmptyTriggerCues);
        }
        if self.trigger_cues.len() > MAX_TRIGGER_CUES {
            return Err(LessonApplicabilityError::ExceedsBound("trigger cues"));
        }
        let mut seen: Vec<String> = Vec::new();
        for cue in &self.trigger_cues {
            // Cue alphabet must match the tokenizer exactly (ASCII
            // alphanumeric or underscore), otherwise a cue could never
            // match a token yet still look structured.
            let cue_alphabet_ok = cue.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !is_single_token(cue) || !cue_alphabet_ok || cue.len() > MAX_CUE_LEN {
                return Err(LessonApplicabilityError::InvalidCue);
            }
            let cue = normalized(cue);
            if seen.contains(&cue) {
                return Err(LessonApplicabilityError::DuplicateTriggerCues);
            }
            seen.push(cue);
        }
        check_bounded(
            &self.failure_condition,
            "failure condition",
            MAX_FAILURE_CONDITION_LEN,
        )?;
        if let Some(code) = &self.required_failure {
            check_bounded(code, "required failure code", MAX_FAILURE_CODE_LEN)?;
            if !is_single_token(code) {
                return Err(LessonApplicabilityError::InvalidCue);
            }
        }
        if self.prerequisites.len() > MAX_LIST_ITEMS {
            return Err(LessonApplicabilityError::ExceedsBound("prerequisites"));
        }
        for prerequisite in &self.prerequisites {
            check_bounded(prerequisite, "prerequisite", MAX_FACT_LEN)?;
        }
        if self.exceptions.len() > MAX_LIST_ITEMS {
            return Err(LessonApplicabilityError::ExceedsBound("exceptions"));
        }
        if let Some(verified) = &self.verified_under {
            if verified.facts.len() > MAX_LIST_ITEMS {
                return Err(LessonApplicabilityError::ExceedsBound(
                    "verified_under facts",
                ));
            }
            for fact in &verified.facts {
                check_bounded(fact, "verified_under fact", MAX_FACT_LEN)?;
            }
        }
        for exception in &self.exceptions {
            check_bounded(exception, "exception", MAX_FACT_LEN)?;
        }
        if let Some(outcome) = &self.verified_outcome {
            check_bounded(outcome, "verified outcome", MAX_EVIDENCE_HANDLE_LEN)?;
        }
        if let Some(evidence) = &self.outcome_evidence {
            check_bounded(
                &evidence.attributed_to,
                "outcome attribution",
                MAX_ACTOR_LEN,
            )?;
            check_bounded(
                &evidence.evidence_handle,
                "outcome evidence handle",
                MAX_EVIDENCE_HANDLE_LEN,
            )?;
        }
        if let Some(tool) = &self.tool_requirement {
            check_bounded(&tool.name, "tool name", MAX_TOOL_NAME_LEN)?;
            if let Some(version) = &tool.version {
                check_bounded(version, "tool version", MAX_TOOL_VERSION_LEN)?;
            }
        }
        if let Some(superseded_by) = &self.superseded_by {
            check_bounded(superseded_by, "superseded_by", MAX_SUPERSEDED_BY_LEN)?;
        }
        if let Some(stale_reason) = &self.stale_reason {
            check_bounded(stale_reason, "stale reason", MAX_STALE_REASON_LEN)?;
        }
        Ok(())
    }

    /// Decide applicability of this lesson for a declared task context.
    ///
    /// Order is deliberate and fail-closed: malformed record, supersession
    /// and staleness first (identity facts), then tool scope, exceptions,
    /// prerequisites, the observed-failure gate, and only then cue hints.
    /// `Applicable` requires: valid record, not superseded/stale, tool
    /// scope satisfied, no exception hit, every prerequisite met, the
    /// required observed failure declared (when the lesson requires one),
    /// every trigger cue present, a recorded verified outcome, and an
    /// attributable evidence link for that outcome.
    pub fn assess(&self, context: &ApplicabilityContext<'_>) -> ApplicabilityVerdict {
        // Bound every caller-supplied field by length BEFORE any
        // normalization or cloning, so oversized inputs cannot cause
        // unbounded work or be echoed into verdicts/reasons.
        let context_bounded = context.task_cue.len() <= MAX_CONTEXT_CUE_LEN
            && context.facts.len() <= MAX_CONTEXT_FACTS
            && context.facts.iter().all(|fact| fact.len() <= MAX_FACT_LEN)
            && context
                .tool
                .map(|(name, version)| {
                    name.len() <= MAX_TOOL_NAME_LEN
                        && version.is_none_or(|v| v.len() <= MAX_TOOL_VERSION_LEN)
                })
                .unwrap_or(true)
            && context
                .observed_failure
                .is_none_or(|code| code.len() <= MAX_FAILURE_CODE_LEN);
        if !context_bounded {
            return ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability {
                detail: "context exceeds bounded metadata limits".into(),
            });
        }

        if let Err(error) = self.validate() {
            return ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability {
                detail: error.to_string(),
            });
        }
        if let Some(successor) = &self.superseded_by {
            return ApplicabilityVerdict::NotApplicable(NotApplicableReason::Superseded {
                superseded_by: successor.clone(),
            });
        }
        if let Some(reason) = &self.stale_reason {
            return ApplicabilityVerdict::NotApplicable(NotApplicableReason::Stale {
                reason: reason.clone(),
            });
        }
        if let Some(tool) = &self.tool_requirement {
            match context.tool {
                None => {
                    return ApplicabilityVerdict::NotApplicable(
                        NotApplicableReason::ToolMismatch {
                            required: tool.name.clone(),
                            actual: String::new(),
                        },
                    );
                }
                Some((actual_name, actual_version)) => {
                    if normalized(actual_name) != normalized(&tool.name) {
                        return ApplicabilityVerdict::NotApplicable(
                            NotApplicableReason::ToolMismatch {
                                required: tool.name.clone(),
                                actual: actual_name.to_string(),
                            },
                        );
                    }
                    if let Some(required_version) = &tool.version {
                        match actual_version {
                            None => {
                                return ApplicabilityVerdict::NotApplicable(
                                    NotApplicableReason::ToolVersionUnknown {
                                        required: required_version.clone(),
                                    },
                                );
                            }
                            Some(actual) if actual.trim() != required_version.trim() => {
                                return ApplicabilityVerdict::NotApplicable(
                                    NotApplicableReason::ToolVersionMismatch {
                                        required: required_version.clone(),
                                        actual: actual.to_string(),
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        for exception in &self.exceptions {
            if fact_present(context.facts, exception) {
                return ApplicabilityVerdict::NotApplicable(NotApplicableReason::ExceptionHit {
                    exception: exception.clone(),
                });
            }
        }
        for prerequisite in &self.prerequisites {
            if !fact_present(context.facts, prerequisite) {
                return ApplicabilityVerdict::NotApplicable(
                    NotApplicableReason::UnmetPrerequisite {
                        prerequisite: prerequisite.clone(),
                    },
                );
            }
        }
        match &self.required_failure {
            None => {
                return ApplicabilityVerdict::NeedsReview(
                    NeedsReviewReason::RequiredFailureUndeclared,
                );
            }
            Some(required) => match context.observed_failure {
                None => {
                    return ApplicabilityVerdict::NeedsReview(
                        NeedsReviewReason::MissingObservedFailure {
                            required: required.clone(),
                        },
                    );
                }
                Some(actual) if actual.trim() != required.trim() => {
                    return ApplicabilityVerdict::NotApplicable(
                        NotApplicableReason::ObservedFailureMismatch {
                            required: required.clone(),
                            actual: actual.to_string(),
                        },
                    );
                }
                _ => {}
            },
        }

        let tokens = cue_tokens(context.task_cue);
        let mut matched_cues = Vec::new();
        let mut missing_cues = Vec::new();
        for cue in &self.trigger_cues {
            if tokens.iter().any(|token| token == &normalized(cue)) {
                matched_cues.push(cue.clone());
            } else {
                missing_cues.push(cue.clone());
            }
        }
        if missing_cues.is_empty() {
            if self
                .verified_outcome
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty()
            {
                return ApplicabilityVerdict::NeedsReview(NeedsReviewReason::UnverifiedOutcome);
            }
            if self.outcome_evidence.is_none() {
                return ApplicabilityVerdict::NeedsReview(
                    NeedsReviewReason::OutcomeEvidenceMissing,
                );
            }
            // Circumstance drift, evaluated LAST and only for a lesson that would otherwise be offered.
            // Placed any earlier it would report an unrelated task as 'circumstances changed' when the
            // real answer is 'this lesson does not match', which is a misleading reason rather than a
            // conservative one - my own unrelated-task test caught exactly that.
            if let Some(verified) = &self.verified_under {
                for fact in &verified.facts {
                    if !fact_present(context.facts, fact) {
                        return ApplicabilityVerdict::NeedsReview(
                            NeedsReviewReason::EnvironmentFactGone { fact: fact.clone() },
                        );
                    }
                }
            }
            return ApplicabilityVerdict::Applicable;
        }
        if matched_cues.is_empty() {
            return ApplicabilityVerdict::NotApplicable(NotApplicableReason::NoCueMatch);
        }
        ApplicabilityVerdict::NeedsReview(NeedsReviewReason::PartialCueMatch {
            matched_cues,
            missing_cues,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryItem, MemoryItemKind, NewMemoryItem};

    const FAILURE_CODE: &str = "doctor-fails-without-path";

    fn doctor_lesson() -> LessonApplicability {
        LessonApplicability {
            verified_under: None,

            trigger_cues: vec![
                "lantern".into(),
                "doctor".into(),
                "fails".into(),
                "path".into(),
                "embedded".into(),
            ],
            failure_condition:
                "lantern doctor fails on the embedded store when no path argument is given".into(),
            required_failure: Some(FAILURE_CODE.into()),
            tool_requirement: Some(ToolRequirement {
                name: "lantern".into(),
                version: Some("3.3.0".into()),
            }),
            prerequisites: vec!["embedded-store".into()],
            exceptions: vec!["remote-store".into()],
            verified_outcome: Some("doctor exits 0 on the embedded store".into()),
            outcome_evidence: Some(OutcomeEvidence {
                attributed_to: "receipt:doctor-330-embedded".into(),
                evidence_handle: "source:fixture-doctor-330".into(),
            }),
            revision: 2,
            superseded_by: None,
            stale_reason: None,
        }
    }

    fn context<'a>(
        cue: &'a str,
        tool: Option<(&'a str, Option<&'a str>)>,
        facts: &'a [&'a str],
    ) -> ApplicabilityContext<'a> {
        ApplicabilityContext {
            task_cue: cue,
            tool,
            facts,
            observed_failure: Some(FAILURE_CODE),
        }
    }

    fn context_without_failure<'a>(
        cue: &'a str,
        tool: Option<(&'a str, Option<&'a str>)>,
        facts: &'a [&'a str],
    ) -> ApplicabilityContext<'a> {
        ApplicabilityContext {
            observed_failure: None,
            ..context(cue, tool, facts)
        }
    }

    #[test]
    fn full_match_with_observed_failure_and_evidence_is_applicable() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(verdict, ApplicabilityVerdict::Applicable);
    }

    #[test]
    fn lookalike_partial_cue_match_needs_review_not_applicable() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lantern doctor documentation mentions a path argument for the CLI",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::PartialCueMatch { .. })
        ));
    }

    #[test]
    fn full_token_lookalike_without_observed_failure_needs_review() {
        // Every cue token appears (documentation example quoting the
        // failure wording), but no failure has been observed: cues are
        // hints, not evidence.
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context_without_failure(
            "documentation example: 'lantern doctor fails without path on embedded store'",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::MissingObservedFailure {
                required: FAILURE_CODE.into(),
            })
        );
    }

    #[test]
    fn negation_and_historical_mentions_without_observed_failure_need_review() {
        let lesson = doctor_lesson();
        // Negation: all cue tokens present, failure explicitly denied.
        // The predicate applies no prose-negation heuristic; the missing
        // observed-failure declaration is what fails closed.
        let verdict = lesson.assess(&context_without_failure(
            "lantern doctor does not fails: path argument fine on embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::MissingObservedFailure { .. })
        ));
        // Historical: a past failure, not a currently observed one.
        let verdict = lesson.assess(&context_without_failure(
            "yesterday lantern doctor fails path embedded (historical incident, since closed)",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::MissingObservedFailure { .. })
        ));
    }

    #[test]
    fn paraphrase_with_observed_failure_but_partial_cues_needs_review() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "diagnostic aborts when the path argument is missing for the embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::PartialCueMatch { .. })
        ));
    }

    #[test]
    fn circumstance_drift_downgrades_a_formerly_applicable_lesson() {
        // A lesson learned in one situation must not be offered as settled when the situation that
        // produced its evidence no longer holds.
        let mut lesson = doctor_lesson();
        lesson.verified_under = Some(VerifiedUnder {
            facts: vec!["path-flag-present".into()],
        });
        let ctx = ApplicabilityContext {
            task_cue: "lantern doctor fails: path argument missing for embedded store",
            tool: Some(("lantern", Some("3.3.0"))),
            facts: &["embedded-store"],
            observed_failure: Some(FAILURE_CODE),
        };
        assert_eq!(
            lesson.assess(&ctx),
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::EnvironmentFactGone {
                fact: "path-flag-present".into(),
            })
        );
    }

    #[test]
    fn a_lesson_verified_under_current_circumstances_keeps_its_verdict() {
        // The control: drift checking must not change the verdict when nothing drifted, or it is a
        // tax on every correct lesson instead of a guard against a stale one.
        let mut verified = doctor_lesson();
        verified.verified_under = Some(VerifiedUnder {
            facts: vec!["path-flag-present".into()],
        });
        let facts = &["embedded-store", "path-flag-present"];
        let ctx = ApplicabilityContext {
            task_cue: "lantern doctor fails: path argument missing for embedded store",
            tool: Some(("lantern", Some("3.3.0"))),
            facts,
            observed_failure: Some(FAILURE_CODE),
        };
        assert_eq!(verified.assess(&ctx), doctor_lesson().assess(&ctx));
    }

    #[test]
    fn drift_never_promotes_and_never_masks_the_real_reason() {
        // Two properties in one case: drift cannot create Applicable, and an unrelated task must
        // report NoCueMatch rather than 'circumstances changed' - a misleading reason is not a
        // conservative one.
        let mut lesson = doctor_lesson();
        lesson.verified_under = Some(VerifiedUnder {
            facts: vec!["path-flag-present".into()],
        });
        let ctx = ApplicabilityContext {
            task_cue: "unrelated task about something else entirely",
            tool: Some(("lantern", Some("3.3.0"))),
            facts: &["embedded-store"],
            observed_failure: Some(FAILURE_CODE),
        };
        assert!(matches!(
            lesson.assess(&ctx),
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::NoCueMatch)
        ));
    }

    #[test]
    fn wrong_observed_failure_is_not_applicable() {
        let lesson = doctor_lesson();
        let ctx = ApplicabilityContext {
            task_cue: "lantern doctor fails: path argument missing for embedded store",
            tool: Some(("lantern", Some("3.3.0"))),
            facts: &["embedded-store"],
            observed_failure: Some("doctor-plugin-missing"),
        };
        assert_eq!(
            lesson.assess(&ctx),
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::ObservedFailureMismatch {
                required: FAILURE_CODE.into(),
                actual: "doctor-plugin-missing".into(),
            })
        );
    }

    #[test]
    fn obsolete_and_unknown_tool_version_fail_closed() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("4.0.1"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::ToolVersionMismatch {
                required: "3.3.0".into(),
                actual: "4.0.1".into(),
            })
        );
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", None)),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::ToolVersionUnknown {
                required: "3.3.0".into(),
            })
        );
    }

    #[test]
    fn unmet_prerequisite_and_exception_hit_are_not_applicable() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &[],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::UnmetPrerequisite {
                prerequisite: "embedded-store".into(),
            })
        );
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store", "remote-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::ExceptionHit {
                exception: "remote-store".into(),
            })
        );
    }

    #[test]
    fn superseded_and_stale_lessons_are_never_applicable() {
        let mut superseded = doctor_lesson();
        superseded.superseded_by = Some("lesson-doctor-v3".into());
        let verdict = superseded.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::Superseded {
                superseded_by: "lesson-doctor-v3".into(),
            })
        );
        let mut stale = doctor_lesson();
        stale.stale_reason = Some("tool removed in 4.0.1".into());
        let verdict = stale.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::Stale { .. })
        ));
    }

    #[test]
    fn unverified_outcome_or_missing_evidence_link_needs_review() {
        let mut lesson = doctor_lesson();
        lesson.verified_outcome = None;
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::UnverifiedOutcome)
        );

        // Outcome text alone is arbitrary prose: without an attributable
        // evidence link the predicate must not treat it as verified.
        let mut lesson = doctor_lesson();
        lesson.outcome_evidence = None;
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::OutcomeEvidenceMissing)
        );
    }

    #[test]
    fn no_cue_overlap_is_silence_and_malformed_record_needs_review() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "what hydration ratio for sourdough starter",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::NoCueMatch)
        );

        let mut malformed = doctor_lesson();
        malformed.trigger_cues = vec!["lantern".into(), "LANTERN".into()];
        let verdict = malformed.assess(&context(
            "lantern doctor fails path embedded",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
    }

    #[test]
    fn absent_required_failure_needs_review_despite_complete_record() {
        // Lucy second review: required_failure=None must never bypass the
        // observed-failure gate, even with cues, version, prerequisites,
        // outcome text, and evidence link all present, and even when the
        // context declares an observed failure.
        let mut lesson = doctor_lesson();
        lesson.required_failure = None;
        let verdict = lesson.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::RequiredFailureUndeclared)
        );
        let verdict = lesson.assess(&context_without_failure(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::RequiredFailureUndeclared)
        );
    }

    #[test]
    fn cue_matching_respects_token_boundaries_and_cues_are_single_tokens() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lanterns doctorpath embeddedness pathway fails",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::PartialCueMatch { .. })
        ));

        let mut multi_token = doctor_lesson();
        multi_token.trigger_cues = vec!["lantern doctor".into()];
        assert_eq!(
            multi_token.validate(),
            Err(LessonApplicabilityError::InvalidCue)
        );
        // Cue alphabet must match the tokenizer (ASCII alphanumeric/_):
        // a hyphenated cue can never match a token.
        let mut hyphenated = doctor_lesson();
        hyphenated.trigger_cues = vec!["doctor-fails".into()];
        assert_eq!(
            hyphenated.validate(),
            Err(LessonApplicabilityError::InvalidCue)
        );
    }

    #[test]
    fn oversized_context_inputs_fail_closed_before_normalization() {
        let lesson = doctor_lesson();
        let long = "x".repeat(4096);
        let verdict = lesson.assess(&context(
            "lantern doctor fails path embedded",
            Some(("lantern", Some("3.3.0"))),
            &[long.as_str()],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
        let verdict = lesson.assess(&context(
            "lantern doctor fails path embedded",
            Some((long.as_str(), Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
        let verdict = lesson.assess(&context(
            "lantern doctor fails path embedded",
            Some(("lantern", Some(long.as_str()))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
        let ctx = ApplicabilityContext {
            task_cue: "lantern doctor fails path embedded",
            tool: Some(("lantern", Some("3.3.0"))),
            facts: &["embedded-store"],
            observed_failure: Some(long.as_str()),
        };
        assert!(matches!(
            lesson.assess(&ctx),
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
    }
    #[test]
    fn legacy_records_without_new_fields_roundtrip_and_fail_closed() {
        // A pre-gate serialized record: no required_failure, no
        // outcome_evidence. It must still parse (serde defaults) and must
        // not become Applicable on cue/prose evidence alone.
        let legacy: LessonApplicability = serde_json::from_str(
            r#"{
                "trigger_cues": ["lantern", "doctor", "fails", "path", "embedded"],
                "failure_condition": "lantern doctor fails on the embedded store",
                "tool_requirement": {"name": "lantern", "version": "3.3.0"},
                "prerequisites": ["embedded-store"],
                "exceptions": ["remote-store"],
                "verified_outcome": "doctor exits 0",
                "revision": 1,
                "superseded_by": null,
                "stale_reason": null
            }"#,
        )
        .unwrap();
        assert_eq!(legacy.required_failure, None);
        assert_eq!(legacy.outcome_evidence, None);
        let verdict = legacy.assess(&context(
            "lantern doctor fails: path argument missing for embedded store",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::RequiredFailureUndeclared)
        );

        // Legacy MemoryItem JSON without lesson_applicability at all.
        let item = MemoryItem::new(NewMemoryItem {
            episode_id: None,
            source_id: None,
            kind: MemoryItemKind::Lesson,
            content: "legacy lesson".into(),
            originator_actor_id: None,
            transmitter_actor_id: None,
            holder_actor_id: None,
            scope: None,
            visible_to_holders: Vec::new(),
            salience: 0.5,
            created_at: chrono::Utc::now(),
        })
        .unwrap();
        let mut value = serde_json::to_value(&item).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("lesson_applicability");
        let restored: MemoryItem = serde_json::from_value(value).unwrap();
        assert_eq!(restored.lesson_applicability, None);
    }

    #[test]
    fn fixture_trial_cases_match_predicate_verdicts() {
        // The shipped fixture and these tests must agree: load the fixture
        // and replay every declared case through the real predicate.
        #[derive(Deserialize)]
        struct Fixture {
            lessons: Vec<FixtureLesson>,
            trial_cases: Vec<TrialCase>,
        }
        #[derive(Deserialize)]
        struct FixtureLesson {
            #[allow(dead_code)]
            #[serde(rename = "ref")]
            reference: String,
            applicability: LessonApplicability,
        }
        #[derive(Deserialize)]
        struct TrialCase {
            id: String,
            expected: String,
            context: CaseContext,
        }
        #[derive(Deserialize)]
        struct CaseContext {
            cue: String,
            tool: Option<(String, Option<String>)>,
            facts: Vec<String>,
            observed_failure: Option<String>,
        }

        fn verdict_label(verdict: &ApplicabilityVerdict) -> String {
            match verdict {
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::EnvironmentFactGone {
                    ..
                }) => "NeedsReview(EnvironmentFactGone)".into(),

                ApplicabilityVerdict::Applicable => "Applicable".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::NoCueMatch) => {
                    "NotApplicable(NoCueMatch)".into()
                }
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::ToolMismatch {
                    ..
                }) => "NotApplicable(ToolMismatch)".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::ToolVersionUnknown {
                    ..
                }) => "NotApplicable(ToolVersionUnknown)".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::ToolVersionMismatch {
                    ..
                }) => "NotApplicable(ToolVersionMismatch)".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::UnmetPrerequisite {
                    ..
                }) => "NotApplicable(UnmetPrerequisite)".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::ExceptionHit {
                    ..
                }) => "NotApplicable(ExceptionHit)".into(),
                ApplicabilityVerdict::NotApplicable(
                    NotApplicableReason::ObservedFailureMismatch { .. },
                ) => "NotApplicable(ObservedFailureMismatch)".into(),
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::Superseded { .. }) => {
                    "NotApplicable(Superseded)".into()
                }
                ApplicabilityVerdict::NotApplicable(NotApplicableReason::Stale { .. }) => {
                    "NotApplicable(Stale)".into()
                }
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::PartialCueMatch {
                    ..
                }) => "NeedsReview(PartialCueMatch)".into(),
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::MissingObservedFailure {
                    ..
                }) => "NeedsReview(MissingObservedFailure)".into(),
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::UnverifiedOutcome) => {
                    "NeedsReview(UnverifiedOutcome)".into()
                }
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::OutcomeEvidenceMissing) => {
                    "NeedsReview(OutcomeEvidenceMissing)".into()
                }
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::RequiredFailureUndeclared) => {
                    "NeedsReview(RequiredFailureUndeclared)".into()
                }
                ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability {
                    ..
                }) => "NeedsReview(InvalidApplicability)".into(),
            }
        }

        let fixture: Fixture = serde_json::from_str(include_str!(
            "../../../fixtures/adaptive-lesson/lesson-applicability-v1.json"
        ))
        .unwrap();
        assert_eq!(fixture.lessons.len(), 1);
        let lesson = &fixture.lessons[0].applicability;
        assert!(!fixture.trial_cases.is_empty());
        for case in &fixture.trial_cases {
            let facts: Vec<&str> = case.context.facts.iter().map(String::as_str).collect();
            let tool = case
                .context
                .tool
                .as_ref()
                .map(|(name, version)| (name.as_str(), version.as_deref()));
            let ctx = ApplicabilityContext {
                task_cue: &case.context.cue,
                tool,
                facts: &facts,
                observed_failure: case.context.observed_failure.as_deref(),
            };
            assert_eq!(
                verdict_label(&lesson.assess(&ctx)),
                case.expected,
                "fixture case {}",
                case.id
            );
        }
    }
}
