//! SurrealDB repository for derived Living Memory records.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use lighting_core::{
    Memory, MemoryId, MemoryKind, MemoryRepository, MemoryRepositoryError, MemorySearchQuery,
    MemoryStatus, ProjectId,
};
use surrealdb::types::{Datetime, Object, RecordId, RecordIdKey, ToSql};
use thiserror::Error;

use crate::connection::SurrealStore;

#[derive(Debug, Error)]
pub enum SurrealMemoryError {
    #[error("failed to execute query: {0}")]
    Query(#[source] surrealdb::Error),
    #[error("memory schema statement {statement} rejected in {context}: {detail}")]
    StatementRejected {
        context: &'static str,
        statement: usize,
        detail: String,
    },
    #[error("memory record could not be decoded")]
    Decode,
    #[error("memory was not found")]
    NotFound,
}

impl From<SurrealMemoryError> for MemoryRepositoryError {
    fn from(error: SurrealMemoryError) -> Self {
        match error {
            SurrealMemoryError::NotFound => MemoryRepositoryError::NotFound,
            SurrealMemoryError::Decode
            | SurrealMemoryError::Query(_)
            | SurrealMemoryError::StatementRejected { .. } => {
                MemoryRepositoryError::Operation(Box::new(error))
            }
        }
    }
}

/// `Query::await` reports transport and parse failures only. A statement the
/// server rejects arrives inside a successful response, so without this check a
/// rejected `DEFINE INDEX` would report success and the ranked lane would look
/// healthy while answering nothing — the failure mode EW3 found by running it.
/// Same guard as `receipt_store` and `epistemic_store`, kept local per store by
/// design.
fn refuse_statements(
    response: &mut surrealdb::IndexedResults,
    context: &'static str,
) -> Result<(), SurrealMemoryError> {
    let errors = response.take_errors();
    if let Some((statement, error)) = errors.into_iter().min_by_key(|(index, _)| *index) {
        return Err(SurrealMemoryError::StatementRejected {
            context,
            statement,
            detail: error.to_string(),
        });
    }
    Ok(())
}

/// Upper bound on rows any one ranked lane may return. The lane is a bounded
/// read, not an enumeration: `search` keeps the complete-enumeration contract
/// that export depends on, and this path must never be mistaken for it.
pub const MAX_RANKED_ROWS: usize = 64;

/// What the full-text index actually indexes. `content` alone would miss a
/// query that names the kind, and `SCHEMAFULL` rejects unknown fields, so the
/// projection is written on every store rather than computed at query time.
fn searchable_for(memory: &Memory) -> String {
    format!("{}\n{}", memory.content, memory.kind.as_str())
}

/// The predicate block every scoped read shares. One function so the baseline,
/// the exact lane and the BM25 lane cannot drift apart about scope, status or
/// the validity window — a ranking change must not widen a scope.
fn scoped_predicates(query: &MemorySearchQuery) -> String {
    let mut sql = String::new();
    if !query.include_inactive && query.as_of.is_none() {
        sql.push_str(" AND status = 'active'");
    }
    if query.as_of.is_some() {
        sql.push_str(" AND valid_from <= $as_of AND (valid_until IS NONE OR valid_until > $as_of)");
    }
    if query.project_id.is_some() {
        sql.push_str(" AND project_id = $project_id");
    }
    sql
}

/// Which lane answered a ranked read. Disclosed so a caller can tell an exact
/// answer from a scored one instead of inferring it from position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Clone)]
pub struct SurrealMemoryRepository {
    store: SurrealStore,
}

impl SurrealMemoryRepository {
    pub fn new(store: SurrealStore) -> Self {
        Self { store }
    }

    /// Bootstrap. Idempotent by construction (`IF NOT EXISTS` throughout), so a
    /// restore that replays bootstrap re-establishes the analyzer, the
    /// `searchable` field, the full-text index and its backfill instead of
    /// silently losing the ranked lane. Statement rejections surface here: a
    /// silently rejected index is indistinguishable from an empty corpus.
    pub async fn migrate(&self) -> Result<(), SurrealMemoryError> {
        let mut response = self
            .store
            .query(SCHEMA_MIGRATION_V4)
            .await
            .map_err(SurrealMemoryError::Query)?;
        refuse_statements(&mut response, "memory schema")?;
        Ok(())
    }

    /// One scoped read. `projection` is the SELECT list and `tail` follows the
    /// shared predicate block. Every ranked lane goes through here, so the lanes
    /// cannot disagree with `search` about scope, status or the validity window:
    /// a ranking change must never widen a scope.
    async fn scoped_rows(
        &self,
        projection: &str,
        tail: &str,
        query: &MemorySearchQuery,
        phrase: Option<&str>,
    ) -> Result<Vec<Object>, MemoryRepositoryError> {
        let mut sql = format!("SELECT {projection} FROM memory WHERE 1 = 1");
        sql.push_str(&scoped_predicates(query));
        sql.push_str(tail);
        let mut request = self.store.query(sql);
        if let Some(project_id) = &query.project_id {
            request = request.bind(("project_id", project_id.to_string()));
        }
        if query.as_of.is_some() {
            request = request.bind(("as_of", query.as_of));
        }
        if let Some(phrase) = phrase {
            request = request.bind(("phrase", phrase.to_owned()));
            request = request.bind(("phrase_lower", phrase.to_lowercase()));
        }
        request
            .await
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?
            .take(0)
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))
    }

    /// Exact-first ranked search over one bounded scope.
    ///
    /// Exact content matches are returned first and BM25 fills the remaining
    /// budget, so a scored hit can never displace an exact one. This is a
    /// bounded read: at most `min(k, MAX_RANKED_ROWS)` rows, with `truncated`
    /// observed rather than assumed. Enumeration stays `search`'s job.
    pub async fn search_ranked(
        &self,
        query: &MemorySearchQuery,
        k: usize,
    ) -> Result<RankedMemories, MemoryRepositoryError> {
        let Some(phrase) = query
            .phrase
            .as_deref()
            .map(str::trim)
            .filter(|phrase| !phrase.is_empty())
        else {
            return Ok(RankedMemories::default());
        };
        let bound = k.min(MAX_RANKED_ROWS);
        if bound == 0 {
            return Ok(RankedMemories::default());
        }

        // One extra row per lane: truncation observed, never assumed.
        let fetch = bound + 1;
        let mut truncated = false;
        let mut hits: Vec<RankedMemory> = Vec::with_capacity(bound);
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

        // Lane 1 — exact. Fetch one past the budget so truncation is observed.
        let exact_rows = self
            .scoped_rows(
                "*",
                &format!(" AND content = $phrase ORDER BY known_at DESC, id ASC LIMIT {fetch}"),
                query,
                Some(phrase),
            )
            .await?;
        truncated |= exact_rows.len() > bound;
        for row in exact_rows.into_iter().take(bound) {
            let memory = decode_memory(row)
                .map_err(|error| MemoryRepositoryError::Operation(Box::new(error)))?;
            seen.insert(memory.id.to_string());
            hits.push(RankedMemory {
                memory,
                score: 1.0,
                lane: RankedLane::Exact,
            });
        }

        // Lane 2 — identifier: a case-insensitive literal substring. This is the
        // lane a partial name arrives through ("pochad" inside "Pochade"), and
        // because it is still literal a transposition stays a miss instead of
        // becoming a guess. Case-insensitivity is the whole of its widening, and
        // the lane is disclosed like every other.
        let mut remaining = bound.saturating_sub(hits.len());
        if remaining > 0 {
            let identifier_rows = self
                .scoped_rows(
                    "*",
                    &format!(
                        " AND string::lowercase(content) CONTAINS $phrase_lower \
                         ORDER BY known_at DESC, id ASC LIMIT {}",
                        remaining + 1
                    ),
                    query,
                    Some(phrase),
                )
                .await?;
            truncated |= identifier_rows.len() > remaining;
            for row in identifier_rows {
                if hits.len() >= bound {
                    break;
                }
                let memory = decode_memory(row)
                    .map_err(|error| MemoryRepositoryError::Operation(Box::new(error)))?;
                if seen.insert(memory.id.to_string()) {
                    hits.push(RankedMemory {
                        memory,
                        score: 1.0,
                        lane: RankedLane::Identifier,
                    });
                }
            }
            remaining = bound.saturating_sub(hits.len());
        }

        // Lane 3 — BM25 fills what the literal lanes left, never displacing them.
        if remaining > 0 {
            let bm25_rows = self
                .scoped_rows(
                    "*, search::score(1) AS _score",
                    &format!(
                        " AND searchable @1@ $phrase ORDER BY _score DESC, id ASC LIMIT {}",
                        remaining + 1
                    ),
                    query,
                    Some(phrase),
                )
                .await?;
            truncated |= bm25_rows.len() > remaining;
            for row in bm25_rows {
                if hits.len() >= bound {
                    break;
                }
                let score = row
                    .clone()
                    .into_inner()
                    .get("_score")
                    .and_then(|value| value.clone().into_t::<f64>().ok())
                    .unwrap_or(0.0);
                let memory = decode_memory(row)
                    .map_err(|error| MemoryRepositoryError::Operation(Box::new(error)))?;
                if seen.insert(memory.id.to_string()) {
                    hits.push(RankedMemory {
                        memory,
                        score,
                        lane: RankedLane::Bm25,
                    });
                }
            }
        }

        Ok(RankedMemories { hits, truncated })
    }
}

#[async_trait]
impl MemoryRepository for SurrealMemoryRepository {
    async fn store(&self, memory: Memory) -> Result<Memory, MemoryRepositoryError> {
        let record: Option<Object> = self
            .store
            .query(
                r#"
                CREATE memory CONTENT {
                    id: $id,
                    content: $content,
                    searchable: $searchable,
                    kind: $kind,
                    status: $status,
                    project_id: $project_id,
                    confidence: $confidence,
                    importance: $importance,
                    recorded_at: $recorded_at,
                    known_at: $known_at,
                    observed_at: $observed_at,
                    valid_from: $valid_from,
                    valid_until: $valid_until,
                    superseded_at: $superseded_at,
                    derived_from: $derived_from,
                    updates: $updates,
                    extends: $extends,
                    supersedes: $supersedes,
                    contradicts: $contradicts,
                    supports: $supports,
                    agent: $agent
                } RETURN AFTER;
                "#,
            )
            .bind(("id", memory.id.as_str()))
            .bind(("content", memory.content.clone()))
            .bind(("searchable", searchable_for(&memory)))
            .bind(("kind", memory.kind.as_str()))
            .bind(("status", memory.status.as_str()))
            .bind((
                "project_id",
                memory.project_id.as_ref().map(ToString::to_string),
            ))
            .bind(("confidence", memory.confidence))
            .bind(("importance", memory.importance))
            .bind(("recorded_at", memory.recorded_at))
            .bind(("known_at", memory.known_at))
            .bind(("observed_at", memory.observed_at))
            .bind(("valid_from", memory.valid_from))
            .bind(("valid_until", memory.valid_until))
            .bind(("superseded_at", memory.superseded_at))
            .bind(("derived_from", memory.derived_from.clone()))
            .bind(("updates", memory.updates.clone()))
            .bind(("extends", memory.extends.clone()))
            .bind(("supersedes", memory.supersedes.clone()))
            .bind(("contradicts", memory.contradicts.clone()))
            .bind(("supports", memory.supports.clone()))
            .bind(("agent", memory.agent.clone()))
            .await
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?
            .take(0)
            .map_err(|e| {
                MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e)))
            })?;

        if record.is_some() {
            Ok(memory)
        } else {
            Err(MemoryRepositoryError::Operation(Box::new(
                SurrealMemoryError::Decode,
            )))
        }
    }

    async fn get(&self, id: &MemoryId) -> Result<Option<Memory>, MemoryRepositoryError> {
        let record: Option<Object> = self
            .store
            .query("SELECT * FROM memory WHERE id = type::record('memory', $id)")
            .bind(("id", id.as_str()))
            .await
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?
            .take(0)
            .map_err(|e| {
                MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e)))
            })?;

        record.map(decode_memory).transpose().map_err(Into::into)
    }

    async fn search(
        &self,
        query: &MemorySearchQuery,
    ) -> Result<Vec<Memory>, MemoryRepositoryError> {
        let mut sql = String::from("SELECT * FROM memory WHERE 1 = 1");
        sql.push_str(&scoped_predicates(query));
        if query.phrase.is_some() {
            sql.push_str(" AND content CONTAINS $phrase");
        }
        sql.push_str(" ORDER BY importance DESC, confidence DESC, known_at DESC, id ASC");
        if let Some(limit) = query.limit {
            // Applied after ORDER BY: a ranked top-k, never a pre-ranking cut.
            // usize formatting carries no user-controlled text.
            sql.push_str(&format!(" LIMIT {limit}"));
        }

        let mut request = self.store.query(sql);
        if let Some(project_id) = &query.project_id {
            request = request.bind(("project_id", project_id.to_string()));
        }
        if let Some(phrase) = &query.phrase {
            request = request.bind(("phrase", phrase.clone()));
        }
        if let Some(as_of) = query.as_of {
            request = request.bind(("as_of", as_of));
        }

        let records: Vec<Object> = request
            .await
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?
            .take(0)
            .map_err(|e| {
                MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e)))
            })?;

        records
            .into_iter()
            .map(decode_memory)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    async fn supersede(
        &self,
        id: &MemoryId,
        at: DateTime<Utc>,
    ) -> Result<Memory, MemoryRepositoryError> {
        let record: Option<Object> = self
            .store
            .query(
                "UPDATE memory SET status = 'superseded', valid_until = $at, superseded_at = $at WHERE id = type::record('memory', $id) RETURN AFTER",
            )
            .bind(("id", id.as_str()))
            .bind(("at", at))
            .await
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?
            .take(0)
            .map_err(|e| MemoryRepositoryError::Operation(Box::new(SurrealMemoryError::Query(e))))?;

        record
            .ok_or(MemoryRepositoryError::NotFound)
            .and_then(|record| decode_memory(record).map_err(Into::into))
    }

    async fn lineage(
        &self,
        id: &MemoryId,
        max_depth: usize,
    ) -> Result<Vec<Memory>, MemoryRepositoryError> {
        let mut result = Vec::new();
        let mut frontier = vec![(id.clone(), 0usize)];
        let mut visited = std::collections::HashSet::new();

        while let Some((current, depth)) = frontier.pop() {
            if depth > max_depth || !visited.insert(current.to_string()) {
                continue;
            }
            let Some(memory) = self.get(&current).await? else {
                continue;
            };
            let references = memory
                .derived_from
                .iter()
                .chain(memory.updates.iter())
                .chain(memory.extends.iter())
                .chain(memory.supersedes.iter())
                .chain(memory.contradicts.iter())
                .chain(memory.supports.iter());
            for reference in references {
                if let Ok(memory_id) = MemoryId::new(reference.clone()) {
                    frontier.push((memory_id, depth + 1));
                }
            }
            result.push(memory);
        }

        Ok(result)
    }
}

fn decode_memory(record: Object) -> Result<Memory, SurrealMemoryError> {
    let fields = record.into_inner();
    let id = fields
        .get("id")
        .and_then(|value| value.clone().into_t::<RecordId>().ok())
        .map(|record| record_key_to_string(&record.key))
        .and_then(|value| MemoryId::new(value).ok())
        .ok_or(SurrealMemoryError::Decode)?;
    let content = required::<String>(&fields, "content")?;
    let kind = MemoryKind::parse(&required::<String>(&fields, "kind")?)
        .ok_or(SurrealMemoryError::Decode)?;
    let status = MemoryStatus::parse(&required::<String>(&fields, "status")?)
        .ok_or(SurrealMemoryError::Decode)?;
    let project_id = optional::<String>(&fields, "project_id")?
        .map(|value| ProjectId::new(value).map_err(|_| SurrealMemoryError::Decode))
        .transpose()?;

    Ok(Memory {
        id,
        content,
        kind,
        status,
        project_id,
        confidence: required::<f32>(&fields, "confidence")?,
        importance: required::<f32>(&fields, "importance")?,
        recorded_at: required_datetime(&fields, "recorded_at")?,
        known_at: required_datetime(&fields, "known_at")?,
        observed_at: optional_datetime(&fields, "observed_at")?,
        valid_from: required_datetime(&fields, "valid_from")?,
        valid_until: optional_datetime(&fields, "valid_until")?,
        superseded_at: optional_datetime(&fields, "superseded_at")?,
        derived_from: required::<Vec<String>>(&fields, "derived_from")?,
        updates: optional::<Vec<String>>(&fields, "updates")?.unwrap_or_default(),
        extends: optional::<Vec<String>>(&fields, "extends")?.unwrap_or_default(),
        supersedes: required::<Vec<String>>(&fields, "supersedes")?,
        contradicts: required::<Vec<String>>(&fields, "contradicts")?,
        supports: required::<Vec<String>>(&fields, "supports")?,
        agent: required::<String>(&fields, "agent")?,
    })
}

fn required<T: surrealdb::types::SurrealValue + 'static>(
    fields: &std::collections::BTreeMap<String, surrealdb::types::Value>,
    name: &str,
) -> Result<T, SurrealMemoryError> {
    fields
        .get(name)
        .and_then(|value| value.clone().into_t::<T>().ok())
        .ok_or(SurrealMemoryError::Decode)
}

fn optional<T: surrealdb::types::SurrealValue + 'static>(
    fields: &std::collections::BTreeMap<String, surrealdb::types::Value>,
    name: &str,
) -> Result<Option<T>, SurrealMemoryError> {
    Ok(fields
        .get(name)
        .and_then(|value| value.clone().into_t::<Option<T>>().ok())
        .flatten())
}

fn required_datetime(
    fields: &std::collections::BTreeMap<String, surrealdb::types::Value>,
    name: &str,
) -> Result<DateTime<Utc>, SurrealMemoryError> {
    required::<Datetime>(fields, name).map(Into::into)
}

fn optional_datetime(
    fields: &std::collections::BTreeMap<String, surrealdb::types::Value>,
    name: &str,
) -> Result<Option<DateTime<Utc>>, SurrealMemoryError> {
    Ok(optional::<Datetime>(fields, name)?.map(Into::into))
}

fn record_key_to_string(key: &RecordIdKey) -> String {
    match key {
        RecordIdKey::String(value) => value.clone(),
        RecordIdKey::Uuid(value) => value.to_string(),
        RecordIdKey::Number(value) => value.to_string(),
        other => other.to_sql(),
    }
}

const SCHEMA_MIGRATION_V4: &str = r#"
DEFINE TABLE IF NOT EXISTS memory SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS content ON memory TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON memory TYPE string;
DEFINE FIELD IF NOT EXISTS status ON memory TYPE string;
DEFINE FIELD IF NOT EXISTS project_id ON memory TYPE option<string>;
DEFINE FIELD IF NOT EXISTS confidence ON memory TYPE float;
DEFINE FIELD IF NOT EXISTS importance ON memory TYPE float;
DEFINE FIELD IF NOT EXISTS recorded_at ON memory TYPE datetime;
DEFINE FIELD IF NOT EXISTS known_at ON memory TYPE datetime;
DEFINE FIELD IF NOT EXISTS observed_at ON memory TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS valid_from ON memory TYPE datetime;
DEFINE FIELD IF NOT EXISTS valid_until ON memory TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS superseded_at ON memory TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS derived_from ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS updates ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS extends ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS supersedes ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS contradicts ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS supports ON memory TYPE array;
DEFINE FIELD IF NOT EXISTS agent ON memory TYPE string;
DEFINE INDEX IF NOT EXISTS memory_project ON memory FIELDS project_id;
DEFINE INDEX IF NOT EXISTS memory_status ON memory FIELDS status;
DEFINE INDEX IF NOT EXISTS memory_kind ON memory FIELDS kind;
-- Ranked lane (LK-12B). The analyzer, the `searchable` projection, its index and
-- the backfill all live in bootstrap so a restore that replays bootstrap gets the
-- lane back; defining them in a query path would lose the index on recovery and
-- leave search silently weaker. FULLTEXT takes one column on this engine, hence
-- the concatenated projection, and `IF NOT EXISTS` makes the whole block
-- idempotent.
DEFINE ANALYZER IF NOT EXISTS lantern_ws TOKENIZERS blank,class FILTERS lowercase;
DEFINE FIELD IF NOT EXISTS searchable ON memory TYPE string;
DEFINE INDEX IF NOT EXISTS memory_fts ON memory FIELDS searchable FULLTEXT ANALYZER lantern_ws BM25;
UPDATE memory SET searchable = string::concat(content, ' ', kind) WHERE searchable IS NONE;
UPSERT __lighting_schema:bootstrap CONTENT {
    project: "Lantern Keeper",
    service: "Lighting",
    schema_version: 5,
    updated_at: time::now()
};
"#;
