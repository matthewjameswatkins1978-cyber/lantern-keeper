//! Durable, provenance-bearing Living Memory vocabulary.
//!
//! This is intentionally a small substrate rather than a complete ontology.
//! Source records remain authoritative evidence; Memory records are derived,
//! mutable understanding with explicit temporal and supersession fields.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{MemoryId, ProjectId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Decision,
    Preference,
    Instruction,
    Lesson,
    Gotcha,
    OpenLoop,
    Workflow,
    Summary,
    Entity,
}

impl MemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Decision => "decision",
            Self::Preference => "preference",
            Self::Instruction => "instruction",
            Self::Lesson => "lesson",
            Self::Gotcha => "gotcha",
            Self::OpenLoop => "open_loop",
            Self::Workflow => "workflow",
            Self::Summary => "summary",
            Self::Entity => "entity",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fact" => Some(Self::Fact),
            "decision" => Some(Self::Decision),
            "preference" => Some(Self::Preference),
            "instruction" => Some(Self::Instruction),
            "lesson" => Some(Self::Lesson),
            "gotcha" => Some(Self::Gotcha),
            "open_loop" => Some(Self::OpenLoop),
            "workflow" => Some(Self::Workflow),
            "summary" => Some(Self::Summary),
            "entity" => Some(Self::Entity),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Archived,
}

impl MemoryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "superseded" => Some(Self::Superseded),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum MemoryError {
    #[error("memory content must not be blank")]
    BlankContent,
    #[error("memory confidence must be between 0 and 1")]
    InvalidConfidence,
    #[error("memory importance must be between 0 and 1")]
    InvalidImportance,
    #[error("memory agent must not be blank")]
    BlankAgent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub id: MemoryId,
    pub content: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub project_id: Option<ProjectId>,
    pub confidence: f32,
    pub importance: f32,
    pub recorded_at: DateTime<Utc>,
    pub known_at: DateTime<Utc>,
    /// When the underlying fact was observed, if the source supplied it.
    /// `None` is intentional: ingestion must not manufacture observation time.
    pub observed_at: Option<DateTime<Utc>>,
    pub valid_from: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub superseded_at: Option<DateTime<Utc>>,
    pub derived_from: Vec<String>,
    pub updates: Vec<String>,
    pub extends: Vec<String>,
    pub supersedes: Vec<String>,
    pub contradicts: Vec<String>,
    pub supports: Vec<String>,
    pub agent: String,
}

#[derive(Clone, Debug)]
pub struct NewMemory {
    pub content: String,
    pub kind: MemoryKind,
    pub project_id: Option<ProjectId>,
    pub confidence: f32,
    pub importance: f32,
    pub recorded_at: DateTime<Utc>,
    pub known_at: DateTime<Utc>,
    pub observed_at: Option<DateTime<Utc>>,
    pub valid_from: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub derived_from: Vec<String>,
    pub updates: Vec<String>,
    pub extends: Vec<String>,
    pub supersedes: Vec<String>,
    pub contradicts: Vec<String>,
    pub supports: Vec<String>,
    pub agent: String,
}

impl Memory {
    pub fn new(input: NewMemory) -> Result<Self, MemoryError> {
        if input.content.trim().is_empty() {
            return Err(MemoryError::BlankContent);
        }
        if !(0.0..=1.0).contains(&input.confidence) {
            return Err(MemoryError::InvalidConfidence);
        }
        if !(0.0..=1.0).contains(&input.importance) {
            return Err(MemoryError::InvalidImportance);
        }
        if input.agent.trim().is_empty() {
            return Err(MemoryError::BlankAgent);
        }

        Ok(Self {
            id: MemoryId::new(uuid::Uuid::new_v4().to_string()).expect("UUID is never blank"),
            content: input.content,
            kind: input.kind,
            status: MemoryStatus::Active,
            project_id: input.project_id,
            confidence: input.confidence,
            importance: input.importance,
            recorded_at: input.recorded_at,
            known_at: input.known_at,
            observed_at: input.observed_at,
            valid_from: input.valid_from,
            valid_until: input.valid_until,
            superseded_at: None,
            derived_from: input.derived_from,
            updates: input.updates,
            extends: input.extends,
            supersedes: input.supersedes,
            contradicts: input.contradicts,
            supports: input.supports,
            agent: input.agent,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct MemorySearchQuery {
    pub project_id: Option<ProjectId>,
    pub phrase: Option<String>,
    pub include_inactive: bool,
    /// Return memories whose semantic validity interval contains this instant.
    /// Historical queries intentionally include superseded records when they were
    /// valid at the requested instant.
    pub as_of: Option<DateTime<Utc>>,
    /// Optional bound applied by the store AFTER ranking (top-k under the
    /// query's `ORDER BY`). `None` preserves the complete-enumeration contract
    /// that export paths depend on. A caller that applies a bound must
    /// disclose truncation instead of silently dropping rows.
    pub limit: Option<usize>,
}

/// Maximum number of memories returned by a ranked read.
pub const MAX_RANKED_ROWS: usize = 64;

/// Which lane answered a ranked read. Disclosed so a caller can tell an exact
/// answer from a scored one instead of inferring it from position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RankedLane {
    /// Exact content equality: precise, and never widened by a near miss.
    Exact,
    /// Case-insensitive literal substring: how a partial name arrives. Still
    /// literal, so a transposition remains a miss rather than a guess.
    Identifier,
    /// Native BM25 over the analyzer index.
    Bm25,
}

/// One ranked hit, with the lane that produced it.
#[derive(Debug, Clone)]
pub struct RankedMemory {
    pub memory: Memory,
    pub score: f64,
    pub lane: RankedLane,
}

/// Bounded ranked read. `truncated` is observed from one extra fetched row, not
/// assumed from the returned length.
#[derive(Debug, Clone, Default)]
pub struct RankedMemories {
    pub hits: Vec<RankedMemory>,
    pub truncated: bool,
}

impl RankedMemories {
    /// Lanes that actually contributed, in the order they would appear.
    pub fn lanes(&self) -> Vec<RankedLane> {
        let mut lanes: Vec<RankedLane> = Vec::new();
        for hit in &self.hits {
            if !lanes.contains(&hit.lane) {
                lanes.push(hit.lane);
            }
        }
        lanes
    }
}

#[derive(Debug, Error)]
pub enum MemoryRepositoryError {
    #[error("memory is unavailable")]
    Unavailable,
    #[error("memory repository operation failed: {0}")]
    Operation(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("memory was not found")]
    NotFound,
}

#[async_trait::async_trait]
pub trait MemoryRepository: Send + Sync {
    async fn store(&self, memory: Memory) -> Result<Memory, MemoryRepositoryError>;
    async fn get(&self, id: &MemoryId) -> Result<Option<Memory>, MemoryRepositoryError>;
    async fn search(&self, query: &MemorySearchQuery)
    -> Result<Vec<Memory>, MemoryRepositoryError>;
    /// Rank a nonblank phrase within the query's existing scope and validity predicates.
    async fn search_ranked(
        &self,
        query: &MemorySearchQuery,
        limit: usize,
    ) -> Result<RankedMemories, MemoryRepositoryError>;
    async fn supersede(
        &self,
        id: &MemoryId,
        at: DateTime<Utc>,
    ) -> Result<Memory, MemoryRepositoryError>;

    /// Return the memory and memory-backed ancestors reachable through provenance
    /// and evolution references, bounded to avoid accidental graph explosions.
    async fn lineage(
        &self,
        id: &MemoryId,
        max_depth: usize,
    ) -> Result<Vec<Memory>, MemoryRepositoryError>;
}
