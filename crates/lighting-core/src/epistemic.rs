//! Canonical living-memory records and epistemic safety vocabulary.
//!
//! Sources and Episodes preserve evidence.  Claims preserve what was asserted,
//! while Beliefs are mutable read projections.  Memory Items deliberately hold
//! useful material that is not ready to become a proposition.

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::adaptive_lesson::{ApplicabilityVerdict, LessonApplicability};
use crate::{
    BeliefId, BeliefRevisionId, ClaimId, ContextPackId, MemoryItemId, ProposalId, TraceId,
};

pub type Scope = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameAction {
    Speaking,
    Quoting,
    Paraphrasing,
    Reporting,
    Echoing,
    Endorsing,
    Rejecting,
    Correcting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub actor_id: String,
    pub action: FrameAction,
    pub target_actor_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stance {
    Neutral,
    Endorsing,
    Rejecting,
    Unobserved,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredicateStatus {
    Unmapped,
    Candidate,
    Resolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredicateDefinitionStatus {
    Active,
    Experimental,
    Deprecated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeliefState {
    Active,
    Disputed,
    Superseded,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationAction {
    Create,
    Reinforce,
    Refine,
    Supersede,
    Contradict,
    Dispute,
    HistoricalOnly,
    HypothesisOnly,
    NoChange,
    Defer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationDecision {
    pub action: ReconciliationAction,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustClass {
    Direct,
    Derived,
    MigratedCanonical,
    Historical,
    Hypothesis,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryItemKind {
    Quote,
    Idea,
    Fragment,
    Impression,
    Anecdote,
    CreativeSeed,
    PatternCandidate,
    StrengthObservation,
    Lesson,
    OpenLoop,
    Tension,
    RejectedPath,
    NegativeConstraint,
    Reference,
    Humour,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Supports,
    Contradicts,
    Supersedes,
    DependsOn,
    DerivedFrom,
    Refines,
    Adopts,
    Rejects,
    RelatesTo,
    PartOf,
    About,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub id: String,
    pub display_name: String,
    pub metadata: BTreeMap<String, String>,
}

impl Actor {
    pub fn new(
        id: impl Into<String>,
        display_name: impl Into<String>,
    ) -> Result<Self, EpistemicError> {
        let id = non_blank(id.into(), "actor id")?;
        let display_name = non_blank(display_name.into(), "actor display name")?;
        Ok(Self {
            id,
            display_name,
            metadata: BTreeMap::new(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub id: ClaimId,
    pub episode_id: Option<String>,
    pub source_id: Option<String>,
    pub evidence_span: Option<(usize, usize)>,
    pub subject_key: String,
    pub predicate_key: Option<String>,
    pub predicate_candidate: Option<String>,
    pub predicate_status: PredicateStatus,
    pub value: String,
    pub scope: Scope,
    pub scope_hash: String,
    pub polarity: bool,
    pub originator_actor_id: String,
    pub speaker_actor_id: String,
    pub transmitter_actor_id: Option<String>,
    pub holder_actor_id: Option<String>,
    pub stance: Stance,
    pub framing_path: Vec<Frame>,
    pub confidence: f32,
    pub known_at: DateTime<Utc>,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_to: Option<DateTime<Utc>>,
    pub extractor: String,
    pub extractor_version: String,
    pub created_at: DateTime<Utc>,
    pub dedupe_key: String,
}

impl Claim {
    pub fn new(input: NewClaim) -> Result<Self, EpistemicError> {
        validate_confidence(input.confidence)?;
        let subject_key = non_blank(input.subject_key, "claim subject")?;
        let value = non_blank(input.value, "claim value")?;
        let originator_actor_id = non_blank(input.originator_actor_id, "claim originator")?;
        let speaker_actor_id = non_blank(input.speaker_actor_id, "claim speaker")?;
        let extractor = non_blank(input.extractor, "claim extractor")?;
        let extractor_version = non_blank(input.extractor_version, "claim extractor version")?;
        let scope = normalize_scope(&input.scope)?;
        let scope_hash = scope_hash(&scope);
        let predicate_key = input
            .predicate_key
            .map(|value| normalize_registry_key(&value, "claim predicate"))
            .transpose()?;
        let predicate_candidate = input
            .predicate_candidate
            .map(|value| normalize_registry_key(&value, "claim predicate candidate"))
            .transpose()?;
        let dedupe_key = format!(
            "{}|{}|{}|{}",
            subject_key,
            predicate_key.as_deref().unwrap_or(""),
            scope_hash,
            value
        );
        Ok(Self {
            id: ClaimId::new(uuid::Uuid::new_v4().to_string())
                .map_err(|_| EpistemicError::Identifier)?,
            episode_id: input.episode_id,
            source_id: input.source_id,
            evidence_span: input.evidence_span,
            subject_key,
            predicate_key,
            predicate_candidate,
            predicate_status: input.predicate_status,
            value,
            scope,
            scope_hash,
            polarity: input.polarity,
            originator_actor_id,
            speaker_actor_id,
            transmitter_actor_id: input.transmitter_actor_id,
            holder_actor_id: input.holder_actor_id,
            stance: input.stance,
            framing_path: input.framing_path,
            confidence: input.confidence,
            known_at: input.known_at,
            valid_from: input.valid_from,
            valid_to: input.valid_to,
            extractor,
            extractor_version,
            created_at: input.created_at,
            dedupe_key,
        })
    }
}

#[derive(Clone, Debug)]
pub struct NewClaim {
    pub episode_id: Option<String>,
    pub source_id: Option<String>,
    pub evidence_span: Option<(usize, usize)>,
    pub subject_key: String,
    pub predicate_key: Option<String>,
    pub predicate_candidate: Option<String>,
    pub predicate_status: PredicateStatus,
    pub value: String,
    pub scope: Scope,
    pub polarity: bool,
    pub originator_actor_id: String,
    pub speaker_actor_id: String,
    pub transmitter_actor_id: Option<String>,
    pub holder_actor_id: Option<String>,
    pub stance: Stance,
    pub framing_path: Vec<Frame>,
    pub confidence: f32,
    pub known_at: DateTime<Utc>,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_to: Option<DateTime<Utc>>,
    pub extractor: String,
    pub extractor_version: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Belief {
    pub id: BeliefId,
    pub holder_key: String,
    pub subject_key: String,
    pub predicate_key: String,
    pub current_value: String,
    pub scope: Scope,
    pub scope_hash: String,
    pub state: BeliefState,
    pub confidence: f32,
    pub trust_class: TrustClass,
    pub known_from: DateTime<Utc>,
    pub known_to: Option<DateTime<Utc>>,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_to: Option<DateTime<Utc>>,
    pub stale: bool,
    pub stale_since: Option<DateTime<Utc>>,
    pub stale_reason: Option<String>,
    pub dependency_generation: u64,
    #[serde(default)]
    pub lineage: BeliefLineage,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Belief {
    pub fn new(input: NewBelief) -> Result<Self, EpistemicError> {
        validate_confidence(input.confidence)?;
        let scope = normalize_scope(&input.scope)?;
        Ok(Self {
            id: BeliefId::new(uuid::Uuid::new_v4().to_string())
                .map_err(|_| EpistemicError::Identifier)?,
            holder_key: non_blank(input.holder_key, "belief holder")?,
            subject_key: non_blank(input.subject_key, "belief subject")?,
            predicate_key: normalize_registry_key(&input.predicate_key, "belief predicate")?,
            current_value: non_blank(input.current_value, "belief value")?,
            scope_hash: scope_hash(&scope),
            scope,
            state: BeliefState::Active,
            confidence: input.confidence,
            trust_class: input.trust_class,
            known_from: input.known_from,
            known_to: None,
            valid_from: input.valid_from,
            valid_to: None,
            stale: false,
            stale_since: None,
            stale_reason: None,
            dependency_generation: 0,
            lineage: BeliefLineage::default(),
            created_at: input.created_at,
            updated_at: input.created_at,
        })
    }

    /// Invalidate a dependent projection without changing its truth state.
    pub fn mark_stale(&mut self, reason: impl Into<String>, at: DateTime<Utc>) {
        self.stale = true;
        self.stale_since = Some(at);
        self.stale_reason = Some(reason.into());
        self.dependency_generation = self.dependency_generation.saturating_add(1);
        self.updated_at = at;
    }
}

/// Durable links that explain how a Belief was formed and changed.
///
/// These are identifiers rather than embedded records so the current Belief
/// projection stays small and historical evidence remains immutable elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeliefLineage {
    #[serde(default)]
    pub supporting_claim_ids: Vec<String>,
    #[serde(default)]
    pub contradictory_claim_ids: Vec<String>,
    #[serde(default)]
    pub prior_belief_id: Option<String>,
    #[serde(default)]
    pub derived_from_belief_ids: Vec<String>,
}

/// An immutable record of a current-projection transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeliefRevision {
    pub id: BeliefRevisionId,
    pub belief_id: BeliefId,
    pub previous_value: Option<String>,
    pub new_value: Option<String>,
    pub claim_id: Option<ClaimId>,
    pub transition_type: ReconciliationAction,
    pub trace_id: TraceId,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct NewBelief {
    pub holder_key: String,
    pub subject_key: String,
    pub predicate_key: String,
    pub current_value: String,
    pub scope: Scope,
    pub confidence: f32,
    pub trust_class: TrustClass,
    pub known_from: DateTime<Utc>,
    pub valid_from: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: MemoryItemId,
    pub episode_id: Option<String>,
    pub source_id: Option<String>,
    pub kind: MemoryItemKind,
    pub content: String,
    pub originator_actor_id: Option<String>,
    pub transmitter_actor_id: Option<String>,
    pub holder_actor_id: Option<String>,
    /// Explicit, trusted scope binding written by the capture path.
    ///
    /// `None` means the record predates scope binding, so it is EXCLUDED from
    /// every scoped read instead of defaulting to visible.
    #[serde(default)]
    pub scope: Option<Scope>,
    /// Holders explicitly granted read access in addition to the owner
    /// (`holder_actor_id`). Empty means owner-only.
    #[serde(default)]
    pub visible_to_holders: Vec<String>,
    /// Canonical hash of the normalized `scope`, written by the same constructor
    /// that normalizes it. The store uses it as an exact, indexable bound for
    /// scoped reads; [`memory_item_authorized`] still re-checks the whole scope
    /// and the holder, so this key is a coarse bound, never a second authority.
    #[serde(default)]
    pub scope_key: Option<String>,
    pub salience: f32,
    pub reinforcement_count: u64,
    pub last_reinforced_at: Option<DateTime<Utc>>,
    pub pinned: bool,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub dedupe_key: String,
    /// Structured lesson applicability (LK-14). None = unstructured legacy
    /// lesson; the predicate in daptive_lesson is not consulted.
    #[serde(default)]
    pub lesson_applicability: Option<LessonApplicability>,
}

impl MemoryItem {
    pub fn new(input: NewMemoryItem) -> Result<Self, EpistemicError> {
        validate_unit(input.salience, "memory salience")?;
        let content = non_blank(input.content, "memory item content")?;
        let scope = match input.scope {
            Some(scope) => Some(normalize_scope(&scope)?),
            None => None,
        };
        let visible_to_holders = normalize_holders(input.visible_to_holders)?;
        let scope_key = scope.as_ref().map(scope_hash);
        // Dedupe identity is the whole capture, not the content: identical text
        // captured in another scope, by another holder, or with another visible
        // holder set is a different record that must never resolve to this
        // record's row.
        let dedupe_key = capture_dedupe_key(
            input.kind,
            scope_key.as_deref(),
            input.holder_actor_id.as_deref(),
            &visible_to_holders,
            &content,
        );
        Ok(Self {
            id: MemoryItemId::new(uuid::Uuid::new_v4().to_string())
                .map_err(|_| EpistemicError::Identifier)?,
            episode_id: input.episode_id,
            source_id: input.source_id,
            kind: input.kind,
            content,
            originator_actor_id: input.originator_actor_id,
            transmitter_actor_id: input.transmitter_actor_id,
            holder_actor_id: input.holder_actor_id,
            scope,
            scope_key,
            visible_to_holders,
            salience: input.salience,
            reinforcement_count: 0,
            last_reinforced_at: None,
            pinned: false,
            archived: false,
            created_at: input.created_at,
            dedupe_key,
            lesson_applicability: None,
        })
    }

    /// Attach structured lesson applicability (LK-14). Service wiring that
    /// reads it lands separately; None keeps legacy behaviour.
    pub fn with_lesson_applicability(mut self, applicability: Option<LessonApplicability>) -> Self {
        self.lesson_applicability = applicability;
        self
    }

    /// True when `other` is the same capture: identical kind, content,
    /// normalized scope, holder and visible holders.
    ///
    /// Stores use this to refuse returning a different capture's row for a
    /// replayed capture. Visible holders are compared as sets, matching the
    /// order-insensitive identity key, so collection order can never fork or
    /// falsely collide a capture identity.
    pub fn shares_capture_identity(&self, other: &Self) -> bool {
        let mut mine = self.visible_to_holders.clone();
        let mut theirs = other.visible_to_holders.clone();
        mine.sort();
        theirs.sort();
        self.kind == other.kind
            && self.content == other.content
            && self.scope_key == other.scope_key
            && self.holder_actor_id == other.holder_actor_id
            && mine == theirs
    }
}

#[derive(Clone, Debug)]
pub struct NewMemoryItem {
    pub episode_id: Option<String>,
    pub source_id: Option<String>,
    pub kind: MemoryItemKind,
    pub content: String,
    pub originator_actor_id: Option<String>,
    pub transmitter_actor_id: Option<String>,
    pub holder_actor_id: Option<String>,
    /// Trusted scope binding. `None` stays unbound and is excluded from scoped reads.
    pub scope: Option<Scope>,
    /// Explicit extra holders allowed to read this record in its scope.
    pub visible_to_holders: Vec<String>,
    pub salience: f32,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub id: TraceId,
    pub event_type: String,
    pub actor_id: String,
    pub subject_id: Option<String>,
    pub input_ids: Vec<String>,
    pub output_ids: Vec<String>,
    pub details: BTreeMap<String, String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: ProposalId,
    pub proposal_type: String,
    pub proposed_by: String,
    pub target_ids: Vec<String>,
    pub payload: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateDefinition {
    pub key: String,
    pub aliases: Vec<String>,
    pub value_type: String,
    pub allowed_dimensions: Vec<String>,
    pub description: String,
    pub status: PredicateDefinitionStatus,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionDefinition {
    pub key: String,
    pub allowed_values: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextPack {
    pub id: ContextPackId,
    pub query: String,
    pub selected_ids: Vec<String>,
    pub omitted_stale_ids: Vec<String>,
    pub generated_context: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub current_beliefs: Vec<Belief>,
    #[serde(default)]
    pub historical_beliefs: Vec<Belief>,
    #[serde(default)]
    pub lucy_beliefs: Vec<Belief>,
    #[serde(default)]
    pub shared_beliefs: Vec<Belief>,
    #[serde(default)]
    pub legacy_beliefs: Vec<Belief>,
    #[serde(default)]
    pub soft_memories: Vec<MemoryItem>,
    /// True when a scoped soft-memory read stopped at its bound with more
    /// authorized rows available. Derived from a `limit + 1` fetch, so it never
    /// invents a suppressed total.
    #[serde(default)]
    pub soft_memory_capped: bool,
    /// Structured-lesson offer decisions (LK-14 / EW6 PR-B). Every candidate
    /// lesson that declared structured applicability is listed with the typed
    /// predicate verdict and the compile-boundary evidence check. A lesson
    /// appears in `soft_memories` only when `offered` is true; everything else
    /// is disclosed here rather than silently dropped.
    #[serde(default)]
    pub lesson_decisions: Vec<LessonOfferDecision>,
    /// Records that were candidates for this pack and are deliberately not
    /// offered as current, carrying the retired value itself (bounded), why it
    /// was retired, and the claims/sources that establish it. `omitted_stale_ids`
    /// remains the id-only view.
    #[serde(default)]
    pub retired_records: Vec<RetiredRecord>,
    #[serde(default)]
    pub source_refs: Vec<String>,
    #[serde(default)]
    pub episode_refs: Vec<String>,
    /// Section-aware ranking hits (SECTION-1): the top query-overlapping
    /// outline sections of the pack's evidence sources, with byte ranges.
    /// Additive only — never part of item/token budgets.
    #[serde(default)]
    pub sections: Vec<ContextSection>,
    #[serde(default)]
    pub retrieval_trace: ContextTrace,
}

/// Bound on retired records disclosed per pack.
pub const MAX_RETIRED_RECORDS: usize = 8;
/// Bound on a disclosed retired value, in characters. Longer values are
/// truncated with an explicit marker and a `truncated` flag, never summarised.
pub const MAX_RETIRED_VALUE_CHARS: usize = 512;

/// One structured lesson considered for this pack.
///
/// The predicate in [`crate::adaptive_lesson`] decides applicability; the
/// compile boundary decides whether the outcome evidence handle actually
/// verifies. Both are disclosed so an exclusion is never silent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonOfferDecision {
    pub memory_item_id: String,
    /// True only when the predicate returned `Applicable` *and* the handle
    /// check verified: the lesson is *eligible* for this pack.
    ///
    /// Eligibility is decided before item/token selection, so this flag alone
    /// never claims the lesson reached the reader; [Self::included] is the
    /// selection outcome. Both are disclosed so a pack can never report an
    /// offer that no reader ever saw.
    pub offered: bool,
    /// True only when this lesson actually appears in `soft_memories` after
    /// item and token selection. An eligible lesson dropped by a budget is
    /// `offered: true, included: false` rather than a silent omission.
    #[serde(default)]
    pub included: bool,
    /// Typed predicate verdict, when the predicate was consulted at all.
    #[serde(default)]
    pub verdict: Option<ApplicabilityVerdict>,
    /// Why an otherwise-applicable lesson was not offered here.
    #[serde(default)]
    pub blocked: Option<LessonBlocked>,
    /// Compile-boundary check of the declared outcome evidence handle.
    #[serde(default)]
    pub outcome_evidence: Option<OutcomeEvidenceCheck>,
}

/// Compile-boundary reason for not offering a structured lesson.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LessonBlocked {
    /// Structured lessons require an authorized, scope-bound read. The native
    /// fetch-all compile path has no identified holder, so it offers none.
    UnauthorizedRead,
    /// The predicate said `Applicable`, but the declared outcome evidence
    /// handle did not verify against an existing evidence record.
    OutcomeEvidenceUnverified { detail: String },
    /// The per-pack handle-verification budget was exhausted before this
    /// lesson, so its handle is unverified rather than assumed good.
    VerificationBudgetExhausted,
}

/// Result of the mandatory compile-boundary evidence-handle check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeEvidenceCheck {
    /// The handle exactly as declared by the lesson.
    pub evidence_handle: String,
    /// Who or what the outcome is attributed to, as declared.
    pub attributed_to: String,
    /// Evidence kind the handle resolved to (`claim`, `belief` or
    /// `memory_item`), when it verified. A `source` or `episode` handle
    /// resolves provenance only and never verifies an outcome.
    #[serde(default)]
    pub resolved_kind: Option<String>,
    /// Why the handle did not verify; `None` means verified.
    #[serde(default)]
    pub unverified_reason: Option<String>,
}

impl OutcomeEvidenceCheck {
    pub fn verified(&self) -> bool {
        self.unverified_reason.is_none()
    }
}

/// A record that was a candidate for this pack and is deliberately not offered
/// as current. Carries the retired value and its provenance so a reader can say
/// *what* was retired, not merely which id was skipped.
///
/// Every field is copied from the record itself or from the claims/sources that
/// establish it: nothing here is inferred, summarised or reformatted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredRecord {
    pub id: String,
    /// Record kind, `belief` today.
    pub kind: String,
    /// The retired value, truncated to [`MAX_RETIRED_VALUE_CHARS`].
    pub retired_value: String,
    /// True when `retired_value` was truncated to the bound above.
    #[serde(default)]
    pub truncated: bool,
    /// The record's own recorded state (`active`, `disputed`, `superseded`,
    /// `archived`).
    pub state: String,
    /// The record's own stale flag.
    #[serde(default)]
    pub stale: bool,
    /// The record's own `stale_reason`, verbatim, when recorded.
    #[serde(default)]
    pub detail: Option<String>,
    /// Claim and source/episode ids that establish the retired value.
    #[serde(default)]
    pub provenance: Vec<String>,
    /// When the record stopped being current, when the record says so.
    #[serde(default)]
    pub retired_at: Option<DateTime<Utc>>,
}

/// One query-overlapping section of a source outline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    pub source_id: String,
    pub level: u8,
    pub title: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub score: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextTrace {
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub candidate_belief_ids: Vec<String>,
    #[serde(default)]
    pub candidate_memory_ids: Vec<String>,
    #[serde(default)]
    pub selected_ids: Vec<String>,
    #[serde(default)]
    pub excluded_stale_ids: Vec<String>,
    #[serde(default)]
    pub lanes: Vec<String>,
    #[serde(default)]
    pub candidate_scores: BTreeMap<String, i32>,
    #[serde(default)]
    pub candidate_reasons: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub item_budget: usize,
    #[serde(default)]
    pub token_budget: usize,
    #[serde(default)]
    pub estimated_token_usage: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphRelation {
    pub id: crate::RelationId,
    pub in_id: String,
    pub out_id: String,
    pub relation_type: String,
    pub origin: String,
    pub confidence: f32,
    pub resolved: bool,
    pub created_at: DateTime<Utc>,
    pub dedupe_key: String,
}

#[derive(Clone, Debug)]
pub struct NewGraphRelation {
    pub in_id: String,
    pub out_id: String,
    pub relation_type: String,
    pub origin: String,
    pub confidence: f32,
    pub resolved: bool,
    pub created_at: DateTime<Utc>,
}

impl GraphRelation {
    pub fn new(input: NewGraphRelation) -> Result<Self, EpistemicError> {
        validate_confidence(input.confidence)?;
        let in_id = non_blank(input.in_id, "relation source")?;
        let out_id = non_blank(input.out_id, "relation target")?;
        let relation_type = non_blank(input.relation_type, "relation type")?;
        let origin = non_blank(input.origin, "relation origin")?;
        let dedupe_key = format!("{}|{}|{}", in_id, relation_type, out_id);
        Ok(Self {
            id: crate::RelationId::new(uuid::Uuid::new_v4().to_string())
                .map_err(|_| EpistemicError::Identifier)?,
            in_id,
            out_id,
            relation_type,
            origin,
            confidence: input.confidence,
            resolved: input.resolved,
            created_at: input.created_at,
            dedupe_key,
        })
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EpistemicError {
    #[error("{0} must not be blank")]
    Blank(String),
    #[error("confidence must be between 0 and 1")]
    InvalidConfidence,
    #[error("{0} must be between 0 and 1")]
    InvalidUnit(String),
    #[error("invalid identifier")]
    Identifier,
    #[error("invalid scope: {0}")]
    InvalidScope(String),
}

#[derive(Debug, Error)]
pub enum EpistemicRepositoryError {
    #[error("epistemic repository operation failed: {0}")]
    Operation(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("epistemic record was not found")]
    NotFound,
}

/// A scoped soft-memory read: the caller's normalized scope and explicit holder.
///
/// Authorization is EXACT canonical scope equality plus an explicit holder
/// check. Scope overlap never authorizes; overlap can only influence relevance
/// after authorization, which is the caller's concern, not this predicate's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedMemoryAccess {
    pub scope: Scope,
    pub holder: String,
}

impl ScopedMemoryAccess {
    pub fn new(scope: Scope, holder: impl Into<String>) -> Result<Self, EpistemicError> {
        Ok(Self {
            scope: normalize_scope(&scope)?,
            holder: non_blank(holder.into(), "memory holder")?,
        })
    }
}

/// Bounded scoped read request. `limit` is a hard bound: authorization runs
/// before the bound, so the window stays small without trusting the store.
#[derive(Clone, Debug)]
pub struct ScopedMemoryQuery {
    pub phrase: Option<String>,
    pub limit: usize,
    pub access: ScopedMemoryAccess,
}

/// Result of a bounded scoped read.
///
/// `capped` comes from a `limit + 1` fetch, never from a second COUNT, so a
/// caller can disclose truncation honestly instead of inventing a total.
#[derive(Clone, Debug)]
pub struct ScopedMemoryItems {
    pub items: Vec<MemoryItem>,
    pub capped: bool,
}

/// Is this soft-memory record readable under `access`?
///
/// Order matters:
/// 1. an unbound record (`scope: None`) is never authorized, so legacy records
///    stay out of scoped reads instead of defaulting to visible;
/// 2. the record's normalized scope must hash EQUAL to the caller's normalized
///    scope. Overlap is deliberately not enough: a generic caller scope cannot
///    widen a narrower record and a narrow caller scope cannot reach a broader
///    one;
/// 3. the caller must be the record's owner (`holder_actor_id`) or appear
///    explicitly in `visible_to_holders`.
pub fn memory_item_authorized(item: &MemoryItem, access: &ScopedMemoryAccess) -> bool {
    let Some(scope) = item.scope.as_ref() else {
        return false;
    };
    if scope_hash(scope) != scope_hash(&access.scope) {
        return false;
    }
    match item.holder_actor_id.as_deref() {
        Some(owner) if owner == access.holder => true,
        _ => item
            .visible_to_holders
            .iter()
            .any(|holder| holder == &access.holder),
    }
}

/// Trim, reject blanks and drop duplicates so a permission list round-trips the
/// same way every time.
fn normalize_holders(holders: Vec<String>) -> Result<Vec<String>, EpistemicError> {
    let mut normalized: Vec<String> = Vec::new();
    for holder in holders {
        let holder = non_blank(holder, "memory holder")?.trim().to_owned();
        if !normalized.contains(&holder) {
            normalized.push(holder);
        }
    }
    Ok(normalized)
}

/// Separator inside [`capture_dedupe_key`].
///
/// Every field of a bound key is length-prefixed, so a separator inside a scope
/// value, a holder id or the content can never move a field boundary: no two
/// different captures can derive the same key.
const CAPTURE_IDENTITY_SEPARATOR: char = '\u{1f}';

/// Length-prefixed, tagged rendering of one optional identity field.
///
/// `0` means absent and `{len}:{value}` means present, so an absent field and a
/// present empty field never share an encoding.
fn capture_identity_field(value: Option<&str>) -> String {
    match value {
        None => String::from("0"),
        Some(value) => format!("{}:{}", value.len() + 1, value),
    }
}

/// Length-prefixed, order-insensitive rendering of a visible-holder set.
///
/// The leading count fixes how many length-prefixed entries follow, so holder
/// ids may contain any separator or comma without forking or merging a set.
fn capture_identity_holders(visible_to_holders: &[String]) -> String {
    let mut holders = visible_to_holders.to_vec();
    holders.sort();
    holders.dedup();
    let mut encoded = format!("{}:", holders.len());
    for holder in &holders {
        encoded.push_str(&format!("{}:{}", holder.len(), holder));
    }
    encoded
}

/// The capture identity of a memory item: kind, normalized scope, holder,
/// visible holders, and content.
///
/// Store-level dedupe uses this identity rather than content alone, because
/// content alone is not an identity: the same sentence captured in another
/// scope, by another holder, or with another visible-holder set is a different
/// record, and a replay must never resolve to another capture's row.
///
/// A capture with no scope, no holder and no visible holders keeps the exact
/// pre-scope `Kind|content` key, so a row written before scope binding existed
/// still replays as itself instead of duplicating. That is safe because the
/// store does not trust the key: it decodes the matching row and returns it only
/// when [`MemoryItem::shares_capture_identity`] accepts the whole capture.
/// Every bound capture uses the tagged, length-prefixed form, which can never
/// equal a legacy key or another bound key.
fn capture_dedupe_key(
    kind: MemoryItemKind,
    scope_key: Option<&str>,
    holder_actor_id: Option<&str>,
    visible_to_holders: &[String],
    content: &str,
) -> String {
    let bound = scope_key.is_some() || holder_actor_id.is_some() || !visible_to_holders.is_empty();
    if !bound {
        return format!("{kind:?}|{content}");
    }
    format!(
        "capture{sep}{kind:?}{sep}{scope}{sep}{holder}{sep}{holders}{sep}{len}:{content}",
        sep = CAPTURE_IDENTITY_SEPARATOR,
        scope = capture_identity_field(scope_key),
        holder = capture_identity_field(holder_actor_id),
        holders = capture_identity_holders(visible_to_holders),
        len = content.len(),
    )
}

#[derive(Clone, Debug, Default)]
pub struct MemoryItemSearch {
    pub phrase: Option<String>,
    pub include_archived: bool,
    pub limit: usize,
}

/// Durable idempotency receipt for a keyed `record_correction` call
/// (LK-HOST-001 delta-2). `key` binds principal, normalised scope hash and
/// the caller-supplied key; `payload_hash` binds the request envelope so a
/// reused key with a changed envelope conflicts instead of replaying.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionIdempotencyRecord {
    pub key: String,
    pub payload_hash: String,
    pub result_json: String,
    pub created_at: DateTime<Utc>,
}

/// Everything one native correction writes, resolved and assembled BEFORE
/// the single transactional apply (Q18 gap 5: staged writes retire here).
/// Dedupe outcomes are decided by the caller — lookups first — and recorded
/// so the batch can skip the matching insert.
#[derive(Debug)]
pub struct CorrectionWriteBatch {
    /// The correction evidence source, when the write set includes one.
    pub source: Option<crate::Source>,
    /// A source with this fingerprint already exists: skip the insert.
    pub source_exists: bool,
    /// `previous_version_id` for the same-title/different-fingerprint
    /// revision link of the native source ladder.
    pub source_previous_id: Option<String>,
    /// The evidence episode, when the write set includes one.
    pub episode: Option<crate::Episode>,
    /// An episode for this source range already exists: skip the insert.
    pub episode_exists: bool,
    /// The claim, when the write set includes one.
    pub claim: Option<Claim>,
    /// A claim with this dedupe key already exists: skip the insert.
    pub claim_exists: bool,
    pub previous: Option<Belief>,
    pub current: Option<Belief>,
    pub revisions: Vec<BeliefRevision>,
    pub trace: Trace,
    pub stale_beliefs: Vec<Belief>,
    pub expected_token: Option<DateTime<Utc>>,
    pub receipt: Option<CorrectionIdempotencyRecord>,
    /// Write the reconciliation trace even when no projection statement is
    /// present (the correction path always does; the envelope writes a trace
    /// only alongside a projection transition, as before).
    pub write_trace: bool,
}

/// Resolved identities after the correction batch committed.
#[derive(Debug)]
pub struct CorrectionWriteOutcome {
    pub source_id: String,
    pub episode_id: String,
    pub claim_id: String,
    pub belief: Option<Belief>,
}

#[async_trait]
pub trait EpistemicRepository: Send + Sync {
    async fn store_claim(&self, claim: Claim) -> Result<Claim, EpistemicRepositoryError>;
    async fn get_claim(&self, id: &ClaimId) -> Result<Option<Claim>, EpistemicRepositoryError>;
    async fn list_claims(
        &self,
        unmapped_only: bool,
    ) -> Result<Vec<Claim>, EpistemicRepositoryError>;
    async fn store_belief(&self, belief: Belief) -> Result<Belief, EpistemicRepositoryError>;
    async fn get_belief(&self, id: &BeliefId) -> Result<Option<Belief>, EpistemicRepositoryError>;
    async fn list_beliefs(
        &self,
        include_stale: bool,
    ) -> Result<Vec<Belief>, EpistemicRepositoryError>;

    /// Returns beliefs whose stored scope is **exactly equal** to `scope`
    /// (both sides in canonical normalised form), newest first, capped at
    /// `limit`.
    ///
    /// `limit` is a hard bound: `0` returns no rows and the query is never
    /// unbounded. Exact equality is the LK-HOST-001 delta-1 representative
    /// rule and deliberately fails closed — a broader authorised scope does
    /// not observe records stored under a narrower scope (richer containment
    /// semantics are an M2 concern).
    async fn list_beliefs_scoped(
        &self,
        scope: &Scope,
        include_stale: bool,
        limit: usize,
    ) -> Result<Vec<Belief>, EpistemicRepositoryError>;

    /// Stores a keyed correction idempotency receipt. The composite key is
    /// unique; a duplicate insert is rejected by the store rather than
    /// silently overwriting the original receipt.
    async fn store_correction_idempotency(
        &self,
        record: CorrectionIdempotencyRecord,
    ) -> Result<CorrectionIdempotencyRecord, EpistemicRepositoryError>;

    /// Returns the stored receipt for an exact composite key, if any.
    async fn get_correction_idempotency(
        &self,
        key: &str,
    ) -> Result<Option<CorrectionIdempotencyRecord>, EpistemicRepositoryError>;
    async fn mark_belief_stale(
        &self,
        id: &BeliefId,
        reason: &str,
        at: DateTime<Utc>,
    ) -> Result<Belief, EpistemicRepositoryError>;
    async fn apply_belief_transition(
        &self,
        previous: Option<Belief>,
        current: Option<Belief>,
        revisions: Vec<BeliefRevision>,
        trace: Trace,
        stale_beliefs: Vec<Belief>,
    ) -> Result<Option<Belief>, EpistemicRepositoryError> {
        self.apply_belief_transition_guarded(
            previous,
            current,
            revisions,
            trace,
            stale_beliefs,
            None,
        )
        .await
    }

    /// Q18 gap 3 — transition with the revision token this writer READ bound
    /// at the write. `Some(expected_token)` must refuse the whole batch when
    /// the stored token has moved (consumed by a concurrent winner) or the
    /// row is gone; `None` preserves the legacy unguarded behaviour for
    /// create-only writes and existing callers.
    async fn apply_belief_transition_guarded(
        &self,
        previous: Option<Belief>,
        current: Option<Belief>,
        revisions: Vec<BeliefRevision>,
        trace: Trace,
        stale_beliefs: Vec<Belief>,
        expected_token: Option<DateTime<Utc>>,
    ) -> Result<Option<Belief>, EpistemicRepositoryError>;

    /// Q18 gap 5: the whole correction write set in ONE transaction —
    /// dedupe lookups, source/episode/claim inserts, the CAS-guarded
    /// projection transition, trace, revisions and the idempotency receipt.
    /// Any failure rolls back every statement of the batch.
    async fn apply_correction_batch(
        &self,
        batch: CorrectionWriteBatch,
    ) -> Result<CorrectionWriteOutcome, EpistemicRepositoryError>;

    /// Claim lookup by its dedupe key (`subject|predicate|scope|value`), so
    /// a replayed correction resolves the recorded claim identity before
    /// reconciliation runs.
    async fn get_claim_by_dedupe_key(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<Claim>, EpistemicRepositoryError>;

    async fn list_belief_revisions(
        &self,
        belief_id: &BeliefId,
    ) -> Result<Vec<BeliefRevision>, EpistemicRepositoryError>;
    async fn store_context_pack(
        &self,
        pack: ContextPack,
    ) -> Result<ContextPack, EpistemicRepositoryError>;
    async fn get_context_pack(
        &self,
        id: &ContextPackId,
    ) -> Result<Option<ContextPack>, EpistemicRepositoryError>;
    async fn store_memory_item(
        &self,
        item: MemoryItem,
    ) -> Result<MemoryItem, EpistemicRepositoryError>;
    async fn search_memory_items(
        &self,
        query: &MemoryItemSearch,
    ) -> Result<Vec<MemoryItem>, EpistemicRepositoryError>;

    /// Bounded scoped read of soft memory.
    ///
    /// The default implementation reuses `search_memory_items`, applies
    /// [`memory_item_authorized`], and keeps one row beyond `limit` so `capped`
    /// is honest without a second COUNT. A store may override this with a native
    /// scoped query; the contract (authorized rows only, hard bound, disclosed
    /// cap) is identical either way.
    async fn search_memory_items_scoped(
        &self,
        query: &ScopedMemoryQuery,
    ) -> Result<ScopedMemoryItems, EpistemicRepositoryError> {
        let limit = query.limit.max(1);
        let candidates = self
            .search_memory_items(&MemoryItemSearch {
                phrase: query.phrase.clone(),
                include_archived: false,
                limit: 0,
            })
            .await?;
        let mut items: Vec<MemoryItem> = candidates
            .into_iter()
            .filter(|item| memory_item_authorized(item, &query.access))
            .take(limit + 1)
            .collect();
        let capped = items.len() > limit;
        items.truncate(limit);
        Ok(ScopedMemoryItems { items, capped })
    }
    async fn append_trace(&self, trace: Trace) -> Result<Trace, EpistemicRepositoryError>;
    async fn enqueue_proposal(
        &self,
        proposal: Proposal,
    ) -> Result<Proposal, EpistemicRepositoryError>;
    async fn list_proposals(&self, limit: usize)
    -> Result<Vec<Proposal>, EpistemicRepositoryError>;
    async fn get_proposal(
        &self,
        id: &ProposalId,
    ) -> Result<Option<Proposal>, EpistemicRepositoryError>;
    async fn update_proposal(
        &self,
        proposal: Proposal,
    ) -> Result<Proposal, EpistemicRepositoryError>;
    async fn store_relation(
        &self,
        relation: GraphRelation,
    ) -> Result<GraphRelation, EpistemicRepositoryError>;
    async fn list_unresolved_relations(
        &self,
    ) -> Result<Vec<GraphRelation>, EpistemicRepositoryError>;
    async fn list_relations(&self) -> Result<Vec<GraphRelation>, EpistemicRepositoryError>;
    async fn store_predicate_definition(
        &self,
        definition: PredicateDefinition,
    ) -> Result<PredicateDefinition, EpistemicRepositoryError>;
    async fn get_predicate_definition(
        &self,
        key: &str,
    ) -> Result<Option<PredicateDefinition>, EpistemicRepositoryError>;
    async fn list_predicate_definitions(
        &self,
    ) -> Result<Vec<PredicateDefinition>, EpistemicRepositoryError>;
    async fn store_dimension_definition(
        &self,
        definition: DimensionDefinition,
    ) -> Result<DimensionDefinition, EpistemicRepositoryError>;
    async fn get_dimension_definition(
        &self,
        key: &str,
    ) -> Result<Option<DimensionDefinition>, EpistemicRepositoryError>;
    async fn list_dimension_definitions(
        &self,
    ) -> Result<Vec<DimensionDefinition>, EpistemicRepositoryError>;
}

pub fn scope_hash(scope: &Scope) -> String {
    use sha2::{Digest, Sha256};
    let mut entries = scope
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}\n",
                normalise_scope_key(key),
                normalise_scope_value(&normalise_scope_key(key), value)
            )
        })
        .collect::<Vec<_>>();
    entries.sort();
    let canonical = entries.concat();
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Return the canonical representation used by scoped Claims and Beliefs.
///
/// Keys are case-insensitive dimension names. Values are case-normalised only
/// for dimensions whose vocabulary is not an entity identifier; project and
/// device values retain their caller-provided casing after trimming.
pub fn normalize_scope(scope: &Scope) -> Result<Scope, EpistemicError> {
    let mut normalized = Scope::new();
    for (key, value) in scope {
        let normalized_key =
            non_blank(key.clone(), "scope key").map(|value| normalise_scope_key(&value))?;
        let normalized_value = non_blank(value.clone(), "scope value")
            .map(|value| normalise_scope_value(&normalized_key, &value))?;
        if normalized
            .insert(normalized_key.clone(), normalized_value)
            .is_some()
        {
            return Err(EpistemicError::InvalidScope(format!(
                "duplicate key after normalization: {normalized_key}"
            )));
        }
    }
    Ok(normalized)
}

/// Two scopes overlap when every dimension they both specify has the same
/// canonical value. An absent dimension is generic and therefore overlaps a
/// more specific scope; differing specified values do not overlap.
pub fn scopes_overlap(left: &Scope, right: &Scope) -> bool {
    let keys = left
        .keys()
        .chain(right.keys())
        .map(|key| normalise_scope_key(key))
        .collect::<std::collections::BTreeSet<_>>();
    keys.into_iter().all(
        |key| match (scope_value(left, &key), scope_value(right, &key)) {
            (Some(left), Some(right)) => left == right,
            _ => true,
        },
    )
}

fn scope_value(scope: &Scope, key: &str) -> Option<String> {
    scope.iter().find_map(|(candidate, value)| {
        (normalise_scope_key(candidate) == key).then(|| normalise_scope_value(key, value))
    })
}

/// Make the central claim-to-belief decision without mutating storage.
///
/// This deliberately refuses to promote unmapped predicates and does not
/// treat repeated derived text as independent evidence. Storage orchestration
/// can apply this decision only after resolving the corresponding belief
/// identity and recording the supporting trace.
pub fn reconcile_claim(
    claim: &Claim,
    existing: Option<&Belief>,
    independent_evidence: bool,
) -> ReconciliationDecision {
    if claim.predicate_key.is_none() {
        return decision(ReconciliationAction::Defer, "predicate is unmapped");
    }
    if existing.is_some_and(|belief| belief.state != BeliefState::Active) {
        return decision(ReconciliationAction::Defer, "existing belief is not active");
    }
    if claim
        .valid_to
        .is_some_and(|valid_to| valid_to <= claim.known_at)
    {
        return decision(
            ReconciliationAction::HistoricalOnly,
            "claim is temporally closed before it became known",
        );
    }
    let Some(existing) = existing else {
        return if direct_holder_evidence(claim, None) {
            decision(ReconciliationAction::Create, "direct holder evidence")
        } else {
            decision(
                ReconciliationAction::HypothesisOnly,
                "holder attribution is not direct enough for an active belief",
            )
        };
    };
    // Q18 gap 4: a replayed correction carries the same claim identity the
    // projection already recorded — reinforcement would double-count it.
    if existing
        .lineage
        .supporting_claim_ids
        .iter()
        .any(|recorded| recorded == claim.id.as_str())
    {
        return decision(
            ReconciliationAction::NoChange,
            "claim is already recorded against this belief",
        );
    }
    if existing.current_value == claim.value && claim.polarity {
        return if independent_evidence {
            decision(
                ReconciliationAction::Reinforce,
                "independent evidence matches the active belief",
            )
        } else {
            decision(
                ReconciliationAction::NoChange,
                "evidence descends from or repeats existing material",
            )
        };
    }
    if !claim.polarity || claim.stance == Stance::Rejecting {
        return decision(
            ReconciliationAction::Dispute,
            "claim rejects or disputes the active value",
        );
    }
    if direct_holder_evidence(claim, Some(&existing.holder_key)) {
        decision(
            ReconciliationAction::Supersede,
            "direct holder evidence changes the active value",
        )
    } else {
        decision(
            ReconciliationAction::Contradict,
            "different value lacks direct holder authority",
        )
    }
}

/// Mark dependent belief projections stale transitively through canonical
/// dependency relations. `in_id` is the upstream belief and `out_id` is the
/// dependent projection. The traversal is bounded by the supplied relation
/// set and never invokes a model or invents a repair.
pub fn propagate_stale_beliefs(
    beliefs: &mut [Belief],
    relations: &[GraphRelation],
    upstream_id: &str,
    reason: &str,
    at: DateTime<Utc>,
) -> Vec<String> {
    let mut pending = vec![upstream_id.to_owned()];
    let mut visited = std::collections::BTreeSet::new();
    let mut stale_ids = Vec::new();
    while let Some(upstream) = pending.pop() {
        if !visited.insert(upstream.clone()) {
            continue;
        }
        for relation in relations.iter().filter(|relation| {
            relation.in_id == upstream
                && matches!(
                    relation.relation_type.as_str(),
                    "depends_on" | "derived_from"
                )
        }) {
            if let Some(belief) = beliefs
                .iter_mut()
                .find(|belief| belief.id.as_str() == relation.out_id)
            {
                if !belief.stale {
                    belief.mark_stale(reason, at);
                    stale_ids.push(belief.id.to_string());
                }
                pending.push(relation.out_id.clone());
            }
        }
    }
    stale_ids
}

fn direct_holder_evidence(claim: &Claim, expected_holder: Option<&str>) -> bool {
    claim.holder_actor_id.as_deref().is_some_and(|holder| {
        holder == claim.originator_actor_id
            && holder == claim.speaker_actor_id
            && expected_holder.is_none_or(|expected| expected == holder)
    }) && claim.stance == Stance::Endorsing
}

fn decision(action: ReconciliationAction, reason: &str) -> ReconciliationDecision {
    ReconciliationDecision {
        action,
        reason: reason.to_owned(),
    }
}

pub fn normalize_registry_key(value: &str, field: &str) -> Result<String, EpistemicError> {
    let value = non_blank(value.to_owned(), field)?;
    let mut normalized = String::with_capacity(value.len());
    let mut separator = false;
    for character in value.trim().chars() {
        if character.is_ascii_alphanumeric() {
            normalized.push(character.to_ascii_lowercase());
            separator = false;
        } else if !separator {
            normalized.push('_');
            separator = true;
        }
    }
    let normalized = normalized.trim_matches('_').to_owned();
    if normalized.is_empty() {
        return Err(EpistemicError::Blank(field.to_owned()));
    }
    Ok(normalized)
}

fn normalise_scope_key(value: &str) -> String {
    normalize_registry_key(value, "scope key").unwrap_or_else(|_| value.trim().to_ascii_lowercase())
}

fn normalise_scope_value(key: &str, value: &str) -> String {
    let value = value.trim();
    match key {
        "os" => match value.to_ascii_lowercase().as_str() {
            "mac" | "macos" | "osx" => "macos".to_owned(),
            "win" | "windows" | "win32" => "windows".to_owned(),
            "linux" => "linux".to_owned(),
            _ => value.to_ascii_lowercase(),
        },
        "context" | "environment" | "location_context" | "activity" | "time_context" => {
            value.to_ascii_lowercase()
        }
        _ => value.to_owned(),
    }
}

fn non_blank(value: String, field: &str) -> Result<String, EpistemicError> {
    if value.trim().is_empty() {
        Err(EpistemicError::Blank(field.to_owned()))
    } else {
        Ok(value)
    }
}

fn validate_confidence(value: f32) -> Result<(), EpistemicError> {
    validate_unit(value, "confidence")
}

fn validate_unit(value: f32, field: &str) -> Result<(), EpistemicError> {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(EpistemicError::InvalidUnit(field.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_hash_is_order_independent() {
        let mut first = Scope::new();
        first.insert("context".to_owned(), "development".to_owned());
        first.insert("os".to_owned(), "macos".to_owned());
        let mut second = Scope::new();
        second.insert("os".to_owned(), "macos".to_owned());
        second.insert("context".to_owned(), "development".to_owned());
        assert_eq!(scope_hash(&first), scope_hash(&second));
    }

    #[test]
    fn scope_normalization_canonicalizes_keys_and_known_aliases() {
        let mut scope = Scope::new();
        scope.insert(" OS ".to_owned(), "OSX".to_owned());
        scope.insert("Context".to_owned(), "Development".to_owned());

        let normalized = normalize_scope(&scope).expect("scope is valid");

        assert_eq!(normalized.get("os"), Some(&"macos".to_owned()));
        assert_eq!(normalized.get("context"), Some(&"development".to_owned()));

        let mut equivalent = Scope::new();
        equivalent.insert("os".to_owned(), "mac".to_owned());
        equivalent.insert("context".to_owned(), "development".to_owned());
        assert_eq!(scope_hash(&scope), scope_hash(&equivalent));
    }

    #[test]
    fn scope_normalization_rejects_colliding_keys() {
        let mut scope = Scope::new();
        scope.insert("OS".to_owned(), "macos".to_owned());
        scope.insert("os".to_owned(), "windows".to_owned());

        assert!(matches!(
            normalize_scope(&scope),
            Err(EpistemicError::InvalidScope(message))
                if message.contains("duplicate key")
        ));
    }

    #[test]
    fn scope_overlap_treats_absent_dimensions_as_generic() {
        let generic = Scope::new();
        let mut mac = Scope::new();
        mac.insert("os".to_owned(), "mac".to_owned());
        let mut windows = Scope::new();
        windows.insert("os".to_owned(), "windows".to_owned());

        assert!(scopes_overlap(&generic, &mac));
        assert!(!scopes_overlap(&mac, &windows));
    }

    #[test]
    fn reconciliation_refuses_unmapped_predicates_and_echoes() {
        let claim = test_claim(None, Some("preferred_editor"), "Zed", "matthew", true);
        let decision = reconcile_claim(&claim, None, true);
        assert_eq!(decision.action, ReconciliationAction::Defer);

        let claim = test_claim(Some("preferred_editor"), None, "Zed", "matthew", true);
        let belief = Belief::new(NewBelief {
            holder_key: "matthew".to_owned(),
            subject_key: "matthew".to_owned(),
            predicate_key: "preferred_editor".to_owned(),
            current_value: "Zed".to_owned(),
            scope: Scope::new(),
            confidence: 0.9,
            trust_class: TrustClass::Direct,
            known_from: claim.known_at,
            valid_from: None,
            created_at: claim.created_at,
        })
        .expect("test belief is valid");
        let decision = reconcile_claim(&claim, Some(&belief), false);
        assert_eq!(decision.action, ReconciliationAction::NoChange);
    }

    #[test]
    fn reconciliation_requires_direct_holder_evidence_for_change() {
        let existing = Belief::new(NewBelief {
            holder_key: "matthew".to_owned(),
            subject_key: "matthew".to_owned(),
            predicate_key: "preferred_editor".to_owned(),
            current_value: "Zed".to_owned(),
            scope: Scope::new(),
            confidence: 0.9,
            trust_class: TrustClass::Direct,
            known_from: Utc::now(),
            valid_from: None,
            created_at: Utc::now(),
        })
        .expect("test belief is valid");
        let inferred = test_claim(Some("preferred_editor"), None, "Helix", "lucy", true);
        assert_eq!(
            reconcile_claim(&inferred, Some(&existing), true).action,
            ReconciliationAction::Contradict
        );

        let direct = test_claim(Some("preferred_editor"), None, "Helix", "matthew", true);
        assert_eq!(
            reconcile_claim(&direct, Some(&existing), true).action,
            ReconciliationAction::Supersede
        );
    }

    #[test]
    fn stale_propagation_marks_dependency_chain_once() {
        let now = Utc::now();
        let belief = |value: &str| {
            Belief::new(NewBelief {
                holder_key: "lucy".to_owned(),
                subject_key: "matthew".to_owned(),
                predicate_key: "project_state".to_owned(),
                current_value: value.to_owned(),
                scope: Scope::new(),
                confidence: 0.8,
                trust_class: TrustClass::Derived,
                known_from: now,
                valid_from: None,
                created_at: now,
            })
            .expect("test belief is valid")
        };
        let first = belief("A");
        let second = belief("B");
        let third = belief("C");
        let relation = |in_id: &Belief, out_id: &Belief| {
            GraphRelation::new(NewGraphRelation {
                in_id: in_id.id.to_string(),
                out_id: out_id.id.to_string(),
                relation_type: "depends_on".to_owned(),
                origin: "test".to_owned(),
                confidence: 1.0,
                resolved: true,
                created_at: now,
            })
            .expect("test relation is valid")
        };
        let relations = vec![relation(&first, &second), relation(&second, &third)];
        let mut beliefs = vec![first, second, third];
        let first_id = beliefs[0].id.to_string();

        let stale = propagate_stale_beliefs(
            &mut beliefs,
            &relations,
            &first_id,
            "upstream correction",
            now,
        );

        assert_eq!(stale.len(), 2);
        assert!(beliefs[1].stale);
        assert_eq!(beliefs[1].dependency_generation, 1);
        assert!(beliefs[2].stale);
        assert_eq!(beliefs[2].dependency_generation, 1);
    }

    fn test_claim(
        predicate_key: Option<&str>,
        predicate_candidate: Option<&str>,
        value: &str,
        speaker: &str,
        positive: bool,
    ) -> Claim {
        let now = Utc::now();
        Claim::new(NewClaim {
            episode_id: None,
            source_id: None,
            evidence_span: None,
            subject_key: "matthew".to_owned(),
            predicate_key: predicate_key.map(str::to_owned),
            predicate_candidate: predicate_candidate.map(str::to_owned),
            predicate_status: if predicate_key.is_some() {
                PredicateStatus::Resolved
            } else {
                PredicateStatus::Unmapped
            },
            value: value.to_owned(),
            scope: Scope::new(),
            polarity: positive,
            originator_actor_id: speaker.to_owned(),
            speaker_actor_id: speaker.to_owned(),
            transmitter_actor_id: None,
            holder_actor_id: Some(speaker.to_owned()),
            stance: if positive {
                Stance::Endorsing
            } else {
                Stance::Rejecting
            },
            framing_path: Vec::new(),
            confidence: 1.0,
            known_at: now,
            valid_from: None,
            valid_to: None,
            extractor: "test".to_owned(),
            extractor_version: "1".to_owned(),
            created_at: now,
        })
        .expect("test claim is valid")
    }

    #[test]
    fn claim_normalizes_predicate_and_scope_before_identity() {
        let now = Utc::now();
        let mut scope = Scope::new();
        scope.insert("OS".to_owned(), "Mac".to_owned());
        let claim = Claim::new(NewClaim {
            episode_id: None,
            source_id: None,
            evidence_span: None,
            subject_key: "matthew".to_owned(),
            predicate_key: Some("Preferred Editor".to_owned()),
            predicate_candidate: None,
            predicate_status: PredicateStatus::Resolved,
            value: "Zed".to_owned(),
            scope,
            polarity: true,
            originator_actor_id: "matthew".to_owned(),
            speaker_actor_id: "matthew".to_owned(),
            transmitter_actor_id: None,
            holder_actor_id: Some("matthew".to_owned()),
            stance: Stance::Endorsing,
            framing_path: Vec::new(),
            confidence: 1.0,
            known_at: now,
            valid_from: None,
            valid_to: None,
            extractor: "test".to_owned(),
            extractor_version: "1".to_owned(),
            created_at: now,
        })
        .expect("claim is valid");

        assert_eq!(claim.predicate_key.as_deref(), Some("preferred_editor"));
        assert_eq!(claim.scope.get("os"), Some(&"macos".to_owned()));
    }

    #[test]
    fn belief_staleness_does_not_change_truth_state() {
        let now = Utc::now();
        let mut belief = Belief::new(NewBelief {
            holder_key: "lucy".to_owned(),
            subject_key: "matthew".to_owned(),
            predicate_key: "preferred_editor".to_owned(),
            current_value: "Zed".to_owned(),
            scope: Scope::new(),
            confidence: 0.9,
            trust_class: TrustClass::Hypothesis,
            known_from: now,
            valid_from: None,
            created_at: now,
        })
        .expect("test belief is valid");
        belief.mark_stale("upstream correction", now);
        assert!(belief.stale);
        assert_eq!(belief.state, BeliefState::Active);
        assert_eq!(belief.dependency_generation, 1);
    }

    #[test]
    fn claim_keeps_quote_and_transmission_separate() {
        let now = Utc::now();
        let claim = Claim::new(NewClaim {
            episode_id: None,
            source_id: None,
            evidence_span: None,
            subject_key: "matthew".to_owned(),
            predicate_key: None,
            predicate_candidate: Some("preferred_editor".to_owned()),
            predicate_status: PredicateStatus::Candidate,
            value: "Zed".to_owned(),
            scope: Scope::new(),
            polarity: true,
            originator_actor_id: "lucy".to_owned(),
            speaker_actor_id: "matthew".to_owned(),
            transmitter_actor_id: Some("matthew".to_owned()),
            holder_actor_id: Some("lucy".to_owned()),
            stance: Stance::Unobserved,
            framing_path: vec![Frame {
                actor_id: "matthew".to_owned(),
                action: FrameAction::Quoting,
                target_actor_id: Some("lucy".to_owned()),
            }],
            confidence: 0.4,
            known_at: now,
            valid_from: None,
            valid_to: None,
            extractor: "test".to_owned(),
            extractor_version: "1".to_owned(),
            created_at: now,
        })
        .expect("test claim is valid");
        assert_eq!(claim.originator_actor_id, "lucy");
        assert_eq!(claim.transmitter_actor_id.as_deref(), Some("matthew"));
        assert_eq!(claim.stance, Stance::Unobserved);
    }
}
