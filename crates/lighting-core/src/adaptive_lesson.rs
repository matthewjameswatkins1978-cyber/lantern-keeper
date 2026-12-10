//! Structured applicability for adaptive lessons (LK-14).
//!
//! A lesson is an ordinary [`crate::MemoryItem`] of kind `Lesson` or
//! `NegativeConstraint`. Its *prose* content is never parsed here: no global
//! pattern heuristic over free text. Applicability is decided only from the
//! structured [`LessonApplicability`] carried beside the item and the
//! structured [`ApplicabilityContext`] declared for a task (cue, tool name and
//! version, met facts). Anything unknown fails closed: it can produce
//! [`ApplicabilityVerdict::NotApplicable`] or
//! [`ApplicabilityVerdict::NeedsReview`], never `Applicable`.
//!
//! This module is pure: no I/O, no store access, no inference. Wiring into
//! the context compiler (after scope/holder authorization) is a separate,
//! service-side slice; this module owns only the predicate and its types.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Structured applicability attached to a lesson `MemoryItem`.
///
/// `None` on the item means an unstructured/legacy lesson: no applicability
/// claim is made here and the predicate is not consulted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonApplicability {
    /// Failure-condition cues. Every cue must appear in the task cue
    /// (token-boundary, case-insensitive) for the lesson to be applicable.
    /// A partial overlap is a look-alike, not a match.
    pub trigger_cues: Vec<String>,
    /// The failure condition in the lesson author's words. Advisory context
    /// for reviewers; the predicate never parses it.
    pub failure_condition: String,
    /// Tool name/version scope, if the lesson is version-scoped.
    pub tool_requirement: Option<ToolRequirement>,
    /// Facts that must all be declared in the task context.
    pub prerequisites: Vec<String>,
    /// Facts that disqualify the lesson when any one is declared.
    pub exceptions: Vec<String>,
    /// The verified outcome the preventive rule produced when applied.
    /// Required for `Applicable`: an unverified lesson is never auto-applied.
    pub verified_outcome: Option<String>,
    /// Monotonic revision of this lesson.
    pub revision: u32,
    /// Set when a corrected successor replaces this lesson.
    pub superseded_by: Option<String>,
    /// Set when the lesson is known stale (with the reason).
    pub stale_reason: Option<String>,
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
    pub task_cue: &'a str,
    /// `(tool name, declared version)` for the tool in use, when declared.
    pub tool: Option<(&'a str, Option<&'a str>)>,
    /// Facts the task declares as met, compared case-insensitively.
    pub facts: &'a [&'a str],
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
    /// The lesson records no verified outcome, so it is not evidence-backed
    /// enough to auto-apply.
    UnverifiedOutcome,
    /// The applicability record itself is malformed.
    InvalidApplicability { detail: String },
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
    #[error("tool requirement name cannot be blank")]
    BlankToolName,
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

impl LessonApplicability {
    /// Structural validation. An invalid record must never be applicable.
    pub fn validate(&self) -> Result<(), LessonApplicabilityError> {
        if self.trigger_cues.is_empty() {
            return Err(LessonApplicabilityError::EmptyTriggerCues);
        }
        let mut seen: Vec<String> = Vec::new();
        for cue in &self.trigger_cues {
            if cue.trim().is_empty() {
                return Err(LessonApplicabilityError::BlankEntry("trigger cue"));
            }
            let cue = normalized(cue);
            if seen.contains(&cue) {
                return Err(LessonApplicabilityError::DuplicateTriggerCues);
            }
            seen.push(cue);
        }
        if self.failure_condition.trim().is_empty() {
            return Err(LessonApplicabilityError::BlankEntry("failure condition"));
        }
        for prerequisite in &self.prerequisites {
            if prerequisite.trim().is_empty() {
                return Err(LessonApplicabilityError::BlankEntry("prerequisite"));
            }
        }
        for exception in &self.exceptions {
            if exception.trim().is_empty() {
                return Err(LessonApplicabilityError::BlankEntry("exception"));
            }
        }
        if let Some(outcome) = &self.verified_outcome
            && outcome.trim().is_empty()
        {
            return Err(LessonApplicabilityError::BlankEntry("verified outcome"));
        }
        if let Some(tool) = &self.tool_requirement {
            if tool.name.trim().is_empty() {
                return Err(LessonApplicabilityError::BlankToolName);
            }
            if let Some(version) = &tool.version
                && version.trim().is_empty()
            {
                return Err(LessonApplicabilityError::BlankEntry("tool version"));
            }
        }
        Ok(())
    }

    /// Decide applicability of this lesson for a declared task context.
    ///
    /// Order is deliberate and fail-closed: malformed record, supersession
    /// and staleness first (identity facts), then tool scope, exceptions,
    /// prerequisites, and only then cue matching. `Applicable` requires:
    /// valid record, not superseded/stale, tool scope satisfied, no
    /// exception hit, every prerequisite met, every trigger cue present,
    /// and a recorded verified outcome.
    pub fn assess(&self, context: &ApplicabilityContext<'_>) -> ApplicabilityVerdict {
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

    fn doctor_lesson() -> LessonApplicability {
        LessonApplicability {
            trigger_cues: vec![
                "lantern".into(),
                "doctor".into(),
                "path".into(),
                "embedded".into(),
            ],
            failure_condition:
                "lantern doctor fails on the embedded store when no path argument is given".into(),
            tool_requirement: Some(ToolRequirement {
                name: "lantern".into(),
                version: Some("3.3.0".into()),
            }),
            prerequisites: vec!["embedded-store".into()],
            exceptions: vec!["remote-store".into()],
            verified_outcome: Some("doctor exits 0 on the embedded store".into()),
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
        }
    }

    #[test]
    fn full_match_with_verified_outcome_is_applicable() {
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
        // LK-13 measured gap: shared nouns alone must not activate.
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
    fn obsolete_tool_version_is_not_applicable() {
        // LK-13 measured gap: a 3.3.0 lesson offered for a 4.0.1 task.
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
    }

    #[test]
    fn unknown_tool_version_fails_closed() {
        let lesson = doctor_lesson();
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
    fn unverified_lesson_needs_review_even_on_full_cue_match() {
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
            "lantern doctor path embedded",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert!(matches!(
            verdict,
            ApplicabilityVerdict::NeedsReview(NeedsReviewReason::InvalidApplicability { .. })
        ));
    }

    #[test]
    fn cue_matching_respects_token_boundaries() {
        let lesson = doctor_lesson();
        let verdict = lesson.assess(&context(
            "lanterns doctorpath embeddedness pathway",
            Some(("lantern", Some("3.3.0"))),
            &["embedded-store"],
        ));
        assert_eq!(
            verdict,
            ApplicabilityVerdict::NotApplicable(NotApplicableReason::NoCueMatch)
        );
    }
}
