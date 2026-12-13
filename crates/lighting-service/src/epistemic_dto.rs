use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use lighting_core::{
    Belief, Claim, DimensionDefinition, Frame, GraphRelation, LessonApplicability, MemoryItem,
    MemoryItemKind, PredicateDefinition, PredicateDefinitionStatus, PredicateStatus, Stance,
    TrustClass,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct ClaimRequest {
    pub subject_key: String,
    pub value: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub episode_id: Option<String>,
    #[serde(default)]
    pub evidence_span: Option<(usize, usize)>,
    #[serde(default)]
    pub predicate_key: Option<String>,
    #[serde(default)]
    pub predicate_candidate: Option<String>,
    #[serde(default)]
    pub predicate_status: Option<PredicateStatus>,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub polarity: bool,
    pub originator_actor_id: String,
    pub speaker_actor_id: String,
    #[serde(default)]
    pub transmitter_actor_id: Option<String>,
    #[serde(default)]
    pub holder_actor_id: Option<String>,
    #[serde(default)]
    pub stance: Option<Stance>,
    #[serde(default)]
    pub framing_path: Vec<Frame>,
    #[serde(default = "default_claim_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub known_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub valid_from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub valid_to: Option<DateTime<Utc>>,
    #[serde(default = "default_extractor")]
    pub extractor: String,
    #[serde(default = "default_version")]
    pub extractor_version: String,
}

/// Request for a conversational factual Claim whose evidence is captured by
/// Lantern before the Claim is persisted.
#[derive(Debug, Deserialize)]
pub struct LiveClaimRequest {
    /// Exact text supplied by the conversational client. This is preserved as
    /// the immutable Source content without trimming or rewriting.
    pub evidence_text: String,
    /// Normalized value used by the Claim and Belief projection.
    pub content: String,
    pub subject_key: String,
    pub predicate_key: String,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    #[serde(default = "default_matthew_actor")]
    pub originator_actor_id: String,
    #[serde(default)]
    pub transmitter_actor_id: Option<String>,
    #[serde(default)]
    pub holder_actor_id: Option<String>,
    #[serde(default = "default_claim_confidence")]
    pub confidence: f32,
}

#[derive(Debug, Deserialize)]
pub struct ClaimListQuery {
    #[serde(default)]
    pub unmapped: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReconcileClaimRequest {
    #[serde(default)]
    pub independent_evidence: bool,
}

#[derive(Debug, Deserialize)]
pub struct CorrectionRequest {
    #[serde(default)]
    pub target_belief_id: Option<String>,
    #[serde(default)]
    pub target_query: Option<String>,
    pub correction_text: String,
    pub replacement_value: String,
    #[serde(default)]
    pub context_pack_id: Option<String>,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    /// Optional caller-supplied idempotency key (LK-HOST-001 delta-2).
    /// Absent: legacy behaviour, byte-identical. Present: the service binds
    /// principal + normalised scope hash + payload hash around this key.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Optional expected current revision of the target belief: the
    /// `updated_at` value exactly as serialized in the belief's JSON.
    /// Present: verified before any write; mismatch aborts with
    /// `RevisionConflict` and nothing is persisted.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BeliefRequest {
    pub holder_key: String,
    pub subject_key: String,
    pub predicate_key: String,
    pub current_value: String,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    #[serde(default = "default_belief_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub trust_class: Option<TrustClass>,
    #[serde(default)]
    pub known_from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub valid_from: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct StaleBeliefRequest {
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct MemoryItemRequest {
    pub kind: MemoryItemKind,
    pub content: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub episode_id: Option<String>,
    #[serde(default)]
    pub originator_actor_id: Option<String>,
    #[serde(default)]
    pub transmitter_actor_id: Option<String>,
    #[serde(default)]
    pub holder_actor_id: Option<String>,
    /// Explicit, trusted scope binding. Omitted means unbound, which keeps the
    /// record out of every scoped read.
    #[serde(default)]
    pub scope: Option<lighting_core::Scope>,
    /// Holders explicitly granted read access in addition to the owner.
    #[serde(default)]
    pub visible_to_holders: Vec<String>,
    /// Structured lesson applicability (LK-14). Omitted means an unstructured
    /// record: no applicability claim is made and the predicate is not consulted.
    #[serde(default)]
    pub lesson_applicability: Option<LessonApplicability>,
    #[serde(default = "default_salience")]
    pub salience: f32,
}

#[derive(Debug, Deserialize)]
pub struct MemoryItemSearchRequest {
    #[serde(default)]
    pub phrase: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct ContextCompileRequest {
    pub query: String,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub project_hints: Vec<String>,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default = "default_context_item_budget")]
    pub item_budget: usize,
    #[serde(default = "default_context_token_budget")]
    pub token_budget: usize,
    /// Structured task context the caller declares for lesson applicability.
    /// Omitted means no structured lesson can be offered as `Applicable`: the
    /// predicate fails closed on undeclared context rather than inferring it
    /// from the query text.
    #[serde(default)]
    pub task_context: Option<CompileTaskContext>,
}

/// Structured task context a caller declares for lesson applicability
/// (LK-14 / EW6 PR-B). The task cue is the compile `query`; everything the
/// predicate reads must be declared here rather than inferred from prose.
#[derive(Debug, Clone, Deserialize)]
pub struct CompileTaskContext {
    /// Tool in use, when the task declares one.
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Exact declared tool version, when the tool is version-pinned.
    #[serde(default)]
    pub tool_version: Option<String>,
    /// The observed failure code, when a failure has actually been observed.
    /// Absence is unknown, not a match.
    #[serde(default)]
    pub observed_failure: Option<String>,
    /// Facts the task declares as met.
    #[serde(default)]
    pub facts: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ForemanReviewRequest {
    pub decision: String,
    #[serde(default)]
    pub payload: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RelationRequest {
    pub in_id: String,
    pub out_id: String,
    pub relation_type: String,
    #[serde(default = "default_origin")]
    pub origin: String,
    #[serde(default = "default_relation_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Debug, Deserialize)]
pub struct PredicateDefinitionRequest {
    pub key: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub value_type: String,
    #[serde(default)]
    pub allowed_dimensions: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_predicate_definition_status")]
    pub status: PredicateDefinitionStatus,
    #[serde(default = "default_actor")]
    pub actor_id: String,
}

#[derive(Debug, Deserialize)]
pub struct DimensionDefinitionRequest {
    pub key: String,
    #[serde(default)]
    pub allowed_values: Vec<String>,
    #[serde(default = "default_actor")]
    pub actor_id: String,
}

#[derive(Debug, Serialize)]
pub struct ClaimResponse {
    pub claim: Claim,
}

#[derive(Debug, Serialize)]
pub struct BeliefResponse {
    pub belief: Belief,
}

#[derive(Debug, Serialize)]
pub struct BeliefListResponse {
    pub beliefs: Vec<Belief>,
}

#[derive(Debug, Serialize)]
pub struct MemoryItemResponse {
    pub memory_item: MemoryItem,
}

#[derive(Debug, Serialize)]
pub struct MemoryItemListResponse {
    pub memory_items: Vec<MemoryItem>,
}

#[derive(Debug, Serialize)]
pub struct RelationResponse {
    pub relation: GraphRelation,
}

#[derive(Debug, Serialize)]
pub struct RelationListResponse {
    pub relations: Vec<GraphRelation>,
}

#[derive(Debug, Serialize)]
pub struct PredicateDefinitionResponse {
    pub predicate: PredicateDefinition,
}

#[derive(Debug, Serialize)]
pub struct PredicateDefinitionListResponse {
    pub predicates: Vec<PredicateDefinition>,
}

#[derive(Debug, Serialize)]
pub struct DimensionDefinitionResponse {
    pub dimension: DimensionDefinition,
}

#[derive(Debug, Serialize)]
pub struct DimensionDefinitionListResponse {
    pub dimensions: Vec<DimensionDefinition>,
}

fn default_true() -> bool {
    true
}
fn default_claim_confidence() -> f32 {
    0.5
}
fn default_belief_confidence() -> f32 {
    0.7
}
fn default_salience() -> f32 {
    0.5
}
fn default_limit() -> usize {
    50
}
fn default_context_item_budget() -> usize {
    10
}
fn default_context_token_budget() -> usize {
    2048
}
fn default_extractor() -> String {
    "manual".to_owned()
}
fn default_version() -> String {
    "1".to_owned()
}
fn default_origin() -> String {
    "manual".to_owned()
}
fn default_relation_confidence() -> f32 {
    1.0
}
fn default_predicate_definition_status() -> PredicateDefinitionStatus {
    PredicateDefinitionStatus::Active
}
fn default_actor() -> String {
    "lucy".to_owned()
}
fn default_matthew_actor() -> String {
    "matthew".to_owned()
}
