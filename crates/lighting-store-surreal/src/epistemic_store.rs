//! SurrealDB persistence for Lantern's canonical epistemic records.
//!
//! The JSON payload keeps the domain contract engine-independent while the
//! small set of indexed projection fields supports idempotency and safe reads.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use lighting_core::{
    Belief, BeliefId, BeliefRevision, Claim, ClaimId, ContextPack, ContextPackId,
    CorrectionIdempotencyRecord, CorrectionWriteBatch, CorrectionWriteOutcome, DimensionDefinition,
    EpistemicRepository, EpistemicRepositoryError, GraphRelation, MemoryItem, MemoryItemSearch,
    PredicateDefinition, Proposal, ProposalId, Scope, ScopedMemoryItems, ScopedMemoryQuery, Trace,
    memory_item_authorized, scope_hash,
};
use surrealdb::types::Object;
use thiserror::Error;

use crate::connection::SurrealStore;
use crate::source_store::kind_to_string;

#[derive(Debug, Error)]
pub enum SurrealEpistemicError {
    #[error("epistemic query failed: {0}")]
    Query(#[source] surrealdb::Error),
    #[error("epistemic payload could not be encoded: {0}")]
    Encode(#[source] serde_json::Error),
    #[error("epistemic payload could not be decoded: {0}")]
    Decode(#[source] serde_json::Error),
    #[error("epistemic record payload is missing")]
    MissingPayload,
    #[error("epistemic dedupe key matched a different capture identity: {detail}")]
    IdentityMismatch { detail: String },
    #[error("{context} was rejected at statement {statement} and rolled back: {detail}")]
    StatementRejected {
        context: &'static str,
        statement: usize,
        detail: String,
    },
}

#[derive(Clone)]
pub struct SurrealEpistemicRepository {
    store: SurrealStore,
}

impl SurrealEpistemicRepository {
    pub fn new(store: SurrealStore) -> Self {
        Self { store }
    }

    pub async fn migrate(&self) -> Result<(), SurrealEpistemicError> {
        crate::schema::guard_future_store(&self.store)
            .await
            .map_err(SurrealEpistemicError::Query)?;
        let mut response = self
            .store
            .query(SCHEMA_MIGRATION_V9)
            .query(SCHEMA_MIGRATION_V10)
            .query(SCHEMA_MIGRATION_V11)
            .query(SCHEMA_MIGRATION_V12)
            .await
            .map_err(SurrealEpistemicError::Query)?;
        refuse_statements(&mut response, "migrate")?;
        crate::schema::stamp_schema_version(&self.store, 12)
            .await
            .map_err(SurrealEpistemicError::Query)
    }
}

thread_local! {
    /// Q18 test seam: while set on this thread, `apply_correction_batch`
    /// appends a THROW after every earlier statement has executed, so a test
    /// observes a real mid-batch failure and the transaction's rollback.
    /// Off by default; read only by the correction batch.
    pub static Q18_FAULT_INJECT: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// CAS THROW for the consumed-token guard (Q18 gap 3): aborts the whole
/// batch. A zero-row WHERE predicate alone would silently commit the rest of
/// the batch and must never masquerade as compare-and-set.
const CAS_THROW: &str = "IF (SELECT VALUE updated_at FROM type::record('belief', $previous_id))[0] != $expected_token THEN THROW 'revision conflict: belief revision token is no longer current'; END";

/// The belief-transition statements, shared by the direct transition and the
/// single-transaction correction batch so the two paths cannot drift.
fn belief_transition_statements(
    previous: Option<&Belief>,
    current: Option<&Belief>,
    stale_beliefs: &[Belief],
    revisions: &[BeliefRevision],
    expected_token: Option<DateTime<Utc>>,
) -> Vec<String> {
    let mut statements = Vec::new();
    // The THROW reads $previous_id, so it only belongs to the batch when
    // there is a previous row to CAS (create-only writes carry no token).
    if expected_token.is_some() && previous.is_some() {
        statements.push(CAS_THROW.to_owned());
    }
    if previous.is_some() {
        let cas_predicate = if expected_token.is_some() {
            " AND updated_at = $expected_token"
        } else {
            ""
        };
        statements.push(format!(
            "UPDATE belief SET payload = $previous_payload, stale = $previous_stale, state = $previous_state, updated_at = $previous_updated_at WHERE id = type::record('belief', $previous_id){cas_predicate}"
        ));
    }
    if let Some(current) = current {
        let statement = if previous.is_some_and(|previous| previous.id == current.id) {
            "UPDATE belief SET payload = $current_payload, stale = $current_stale, state = $current_state, updated_at = $current_updated_at WHERE id = type::record('belief', $current_id)"
        } else {
            "CREATE belief CONTENT { id: $current_id, payload: $current_payload, stale: $current_stale, state: $current_state, updated_at: $current_updated_at }"
        };
        statements.push(statement.to_owned());
    }
    for index in 0..stale_beliefs.len() {
        let payload_name = format!("stale_{index}_payload");
        let id_name = format!("stale_{index}_id");
        statements.push(format!(
            "UPDATE belief SET payload = ${payload_name}, stale = true, updated_at = ${id_name}_updated_at WHERE id = type::record('belief', ${id_name})"
        ));
    }
    statements.push(
        "CREATE trace CONTENT { id: $trace_id, payload: $trace_payload, created_at: $trace_created_at }"
            .to_owned(),
    );
    for index in 0..revisions.len() {
        let id_name = format!("revision_{index}_id");
        let belief_id_name = format!("revision_{index}_belief_id");
        let payload_name = format!("revision_{index}_payload");
        let created_at_name = format!("revision_{index}_created_at");
        statements.push(format!(
            "CREATE belief_revision CONTENT {{ id: ${id_name}, belief_id: ${belief_id_name}, payload: ${payload_name}, created_at: ${created_at_name} }}"
        ));
    }
    statements
}

/// Binds every variable the belief-transition statements reference.
fn bind_belief_transition<'a>(
    query: surrealdb::method::Query<'a, surrealdb::engine::any::Any>,
    previous: Option<&Belief>,
    current: Option<&Belief>,
    stale_beliefs: &[Belief],
    revisions: &[BeliefRevision],
    trace: &Trace,
    expected_token: Option<DateTime<Utc>>,
) -> Result<surrealdb::method::Query<'a, surrealdb::engine::any::Any>, SurrealEpistemicError> {
    let mut query = query;
    if let Some(previous) = previous {
        query = query
            .bind(("previous_id", previous.id.as_str()))
            .bind((
                "previous_payload",
                serde_json::to_string(previous).map_err(SurrealEpistemicError::Encode)?,
            ))
            .bind(("previous_stale", previous.stale))
            .bind(("previous_state", belief_state(previous)))
            .bind(("previous_updated_at", previous.updated_at));
    }
    if let Some(expected) = expected_token {
        query = query.bind(("expected_token", expected));
    }
    if let Some(current) = current {
        query = query
            .bind(("current_id", current.id.as_str()))
            .bind((
                "current_payload",
                serde_json::to_string(current).map_err(SurrealEpistemicError::Encode)?,
            ))
            .bind(("current_stale", current.stale))
            .bind(("current_state", belief_state(current)))
            .bind(("current_updated_at", current.updated_at));
    }
    for (index, stale) in stale_beliefs.iter().enumerate() {
        let id_name = format!("stale_{index}_id");
        query = query
            .bind((id_name.clone(), stale.id.as_str()))
            .bind((
                format!("stale_{index}_payload"),
                serde_json::to_string(stale).map_err(SurrealEpistemicError::Encode)?,
            ))
            .bind((format!("{id_name}_updated_at"), stale.updated_at));
    }
    let trace_payload = serde_json::to_string(trace).map_err(SurrealEpistemicError::Encode)?;
    query = query
        .bind(("trace_id", trace.id.as_str()))
        .bind(("trace_payload", trace_payload))
        .bind(("trace_created_at", trace.created_at));
    for (index, revision) in revisions.iter().enumerate() {
        query = query
            .bind((format!("revision_{index}_id"), revision.id.as_str()))
            .bind((
                format!("revision_{index}_belief_id"),
                revision.belief_id.as_str(),
            ))
            .bind((
                format!("revision_{index}_payload"),
                serde_json::to_string(revision).map_err(SurrealEpistemicError::Encode)?,
            ))
            .bind((format!("revision_{index}_created_at"), revision.created_at));
    }
    Ok(query)
}

#[async_trait]
impl EpistemicRepository for SurrealEpistemicRepository {
    async fn store_claim(&self, claim: Claim) -> Result<Claim, EpistemicRepositoryError> {
        if let Some(existing) = self
            .find_by_key("epistemic_claim", "dedupe_key", &claim.dedupe_key)
            .await
            .map_err(operation)?
        {
            return decode(existing).map_err(operation);
        }
        let payload = serde_json::to_string(&claim)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE epistemic_claim CONTENT { id: $id, payload: $payload, dedupe_key: $dedupe_key, created_at: $created_at }")
            .bind(("id", claim.id.as_str()))
            .bind(("payload", payload))
            .bind(("dedupe_key", claim.dedupe_key.clone()))
            .bind(("created_at", claim.created_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "store_claim").map_err(operation)?;
        Ok(claim)
    }

    async fn get_claim(&self, id: &ClaimId) -> Result<Option<Claim>, EpistemicRepositoryError> {
        self.get_by_id("epistemic_claim", id.as_str())
            .await
            .map(|record| record.map(decode).transpose())
            .map_err(operation)?
            .map_err(operation)
    }

    async fn list_claims(
        &self,
        unmapped_only: bool,
    ) -> Result<Vec<Claim>, EpistemicRepositoryError> {
        let records: Vec<Object> = self
            .store
            .query("SELECT * FROM epistemic_claim ORDER BY created_at ASC, id ASC")
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<Claim>, _>>()
            .map(|claims| {
                if unmapped_only {
                    claims
                        .into_iter()
                        .filter(|claim| claim.predicate_key.is_none())
                        .collect()
                } else {
                    claims
                }
            })
            .map_err(operation)
    }

    async fn store_belief(&self, belief: Belief) -> Result<Belief, EpistemicRepositoryError> {
        let payload = serde_json::to_string(&belief)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let state = serde_json::to_string(&belief.state)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE belief CONTENT { id: $id, payload: $payload, stale: $stale, state: $state, updated_at: $updated_at }")
            .bind(("id", belief.id.as_str()))
            .bind(("payload", payload))
            .bind(("stale", belief.stale))
            .bind(("state", state))
            .bind(("updated_at", belief.updated_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "store_belief").map_err(operation)?;
        Ok(belief)
    }

    async fn get_belief(&self, id: &BeliefId) -> Result<Option<Belief>, EpistemicRepositoryError> {
        self.get_by_id("belief", id.as_str())
            .await
            .map(|record| record.map(decode).transpose())
            .map_err(operation)?
            .map_err(operation)
    }

    async fn list_beliefs(
        &self,
        include_stale: bool,
    ) -> Result<Vec<Belief>, EpistemicRepositoryError> {
        let sql = if include_stale {
            "SELECT * FROM belief ORDER BY updated_at DESC, id ASC"
        } else {
            "SELECT * FROM belief WHERE stale = false ORDER BY updated_at DESC, id ASC"
        };
        let records: Vec<Object> = self
            .store
            .query(sql)
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    async fn list_beliefs_scoped(
        &self,
        scope: &Scope,
        include_stale: bool,
        limit: usize,
    ) -> Result<Vec<Belief>, EpistemicRepositoryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let sql = if include_stale {
            "SELECT * FROM belief WHERE scope = $scope ORDER BY updated_at DESC, id ASC LIMIT $limit"
        } else {
            "SELECT * FROM belief WHERE scope = $scope AND stale = false ORDER BY updated_at DESC, id ASC LIMIT $limit"
        };
        let records: Vec<Object> = self
            .store
            .query(sql)
            .bind(("scope", scope.clone()))
            .bind(("limit", limit))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    async fn store_correction_idempotency(
        &self,
        record: CorrectionIdempotencyRecord,
    ) -> Result<CorrectionIdempotencyRecord, EpistemicRepositoryError> {
        let payload = serde_json::to_string(&record)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let key = record.key.clone();
        let _created: Vec<Object> = self
            .store
            .query(
                "CREATE correction_idempotency CONTENT { key: $key, payload: $payload, created_at: $created_at }",
            )
            .bind(("key", key))
            .bind(("payload", payload))
            .bind(("created_at", record.created_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        Ok(record)
    }

    async fn get_correction_idempotency(
        &self,
        key: &str,
    ) -> Result<Option<CorrectionIdempotencyRecord>, EpistemicRepositoryError> {
        let records: Vec<Object> = self
            .store
            .query("SELECT * FROM correction_idempotency WHERE key = $key LIMIT 1")
            .bind(("key", key.to_owned()))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
            .map(|mut found| found.pop())
    }

    async fn mark_belief_stale(
        &self,
        id: &BeliefId,
        reason: &str,
        at: DateTime<Utc>,
    ) -> Result<Belief, EpistemicRepositoryError> {
        let mut belief = self
            .get_belief(id)
            .await?
            .ok_or(EpistemicRepositoryError::NotFound)?;
        belief.mark_stale(reason, at);
        let payload = serde_json::to_string(&belief)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("UPDATE belief SET payload = $payload, stale = true, updated_at = $updated_at WHERE id = type::record('belief', $id)")
            .bind(("id", id.as_str()))
            .bind(("payload", payload))
            .bind(("updated_at", at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "mark_belief_stale").map_err(operation)?;
        Ok(belief)
    }

    async fn apply_belief_transition_guarded(
        &self,
        previous: Option<Belief>,
        current: Option<Belief>,
        revisions: Vec<BeliefRevision>,
        trace: Trace,
        stale_beliefs: Vec<Belief>,
        expected_token: Option<DateTime<Utc>>,
    ) -> Result<Option<Belief>, EpistemicRepositoryError> {
        // A repeated Claim can intentionally produce a NoChange decision. In
        // that case there is no projection mutation to wrap in a transaction;
        // append the audit trace directly instead of issuing an empty
        // BEGIN/COMMIT batch, which some SurrealDB lanes reject.
        if previous.is_none()
            && current.is_none()
            && revisions.is_empty()
            && stale_beliefs.is_empty()
        {
            self.append_trace(trace).await?;
            return Ok(None);
        }
        let mut statements = vec!["BEGIN TRANSACTION".to_owned()];
        statements.extend(belief_transition_statements(
            previous.as_ref(),
            current.as_ref(),
            &stale_beliefs,
            &revisions,
            expected_token,
        ));
        let query_text = format!("{}; COMMIT TRANSACTION", statements.join("; "));
        let query = bind_belief_transition(
            self.store.query(query_text),
            previous.as_ref(),
            current.as_ref(),
            &stale_beliefs,
            &revisions,
            &trace,
            expected_token,
        )
        .map_err(operation)?;
        let mut response = query
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "apply_belief_transition").map_err(operation)?;
        Ok(current)
    }

    async fn get_claim_by_dedupe_key(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<Claim>, EpistemicRepositoryError> {
        self.find_by_key("epistemic_claim", "dedupe_key", dedupe_key)
            .await
            .map_err(operation)?
            .map(decode)
            .transpose()
            .map_err(operation)
    }

    /// Q18 gap 5: the whole correction write set in ONE transaction —
    /// dedupe lookups first (skipping the matching inserts), then
    /// source/episode/claim, the CAS-guarded projection transition with its
    /// trace and revisions, and the idempotency receipt. Any rejected
    /// statement (including the optional test-seam THROW) rolls the entire
    /// batch back and is surfaced by `refuse_statements`.
    async fn apply_correction_batch(
        &self,
        batch: CorrectionWriteBatch,
    ) -> Result<CorrectionWriteOutcome, EpistemicRepositoryError> {
        let CorrectionWriteBatch {
            source,
            source_exists,
            source_previous_id,
            episode,
            episode_exists,
            claim,
            claim_exists,
            previous,
            current,
            revisions,
            trace,
            stale_beliefs,
            expected_token,
            receipt,
            write_trace,
        } = batch;

        let mut statements = vec!["BEGIN TRANSACTION".to_owned()];
        if let (Some(source), false) = (source.as_ref(), source_exists) {
            statements.push(
                "CREATE source CONTENT { id: $source_id, kind: $source_kind, title: $source_title, content: $source_content, fingerprint: $source_fingerprint, created_at: $source_created_at, previous_version_id: $source_previous_id }"
                    .to_owned(),
            );
            let _ = source;
        }
        if let (Some(episode), false) = (episode.as_ref(), episode_exists) {
            statements.push(
                "CREATE episode CONTENT { id: $episode_id, title: $episode_title, source_id: $episode_source_id, start_byte: $episode_start_byte, end_byte: $episode_end_byte, created_at: $episode_created_at }"
                    .to_owned(),
            );
            let _ = episode;
        }
        if let (Some(claim), false) = (claim.as_ref(), claim_exists) {
            statements.push(
                "CREATE epistemic_claim CONTENT { id: $claim_id, payload: $claim_payload, dedupe_key: $claim_dedupe_key, created_at: $claim_created_at }"
                    .to_owned(),
            );
            let _ = claim;
        }
        if write_trace
            || previous.is_some()
            || current.is_some()
            || !revisions.is_empty()
            || !stale_beliefs.is_empty()
        {
            statements.extend(belief_transition_statements(
                previous.as_ref(),
                current.as_ref(),
                &stale_beliefs,
                &revisions,
                expected_token,
            ));
        }
        if receipt.is_some() {
            statements.push(
                "CREATE correction_idempotency CONTENT { key: $receipt_key, payload: $receipt_payload, created_at: $receipt_created_at }"
                    .to_owned(),
            );
        }
        if Q18_FAULT_INJECT.with(|flag| flag.get()) {
            statements.push("THROW 'q18 injected mid-batch failure'".to_owned());
        }
        statements.push("COMMIT TRANSACTION".to_owned());

        let query_text = statements.join("; ");
        let mut query = self.store.query(query_text);
        if let (Some(source), false) = (source.as_ref(), source_exists) {
            query = query
                .bind(("source_id", source.id().as_str()))
                .bind(("source_kind", kind_to_string(source.kind())))
                .bind(("source_title", source.title().as_str()))
                .bind(("source_content", source.content().as_str()))
                .bind(("source_fingerprint", source.fingerprint().as_str()))
                .bind(("source_created_at", source.created_at()))
                .bind(("source_previous_id", source_previous_id));
        }
        if let (Some(episode), false) = (episode.as_ref(), episode_exists) {
            query = query
                .bind(("episode_id", episode.id().as_str()))
                .bind(("episode_title", episode.title().as_str()))
                .bind((
                    "episode_source_id",
                    episode.source_range().source_id().as_str(),
                ))
                .bind((
                    "episode_start_byte",
                    episode.source_range().start_byte() as i64,
                ))
                .bind(("episode_end_byte", episode.source_range().end_byte() as i64))
                .bind(("episode_created_at", episode.created_at()));
        }
        if let (Some(claim), false) = (claim.as_ref(), claim_exists) {
            let payload = serde_json::to_string(claim)
                .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
            query = query
                .bind(("claim_id", claim.id.as_str()))
                .bind(("claim_payload", payload))
                .bind(("claim_dedupe_key", claim.dedupe_key.clone()))
                .bind(("claim_created_at", claim.created_at));
        }
        query = bind_belief_transition(
            query,
            previous.as_ref(),
            current.as_ref(),
            &stale_beliefs,
            &revisions,
            &trace,
            expected_token,
        )
        .map_err(operation)?;
        if let Some(receipt) = receipt.as_ref() {
            let payload = serde_json::to_string(receipt)
                .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
            query = query
                .bind(("receipt_key", receipt.key.clone()))
                .bind(("receipt_payload", payload))
                .bind(("receipt_created_at", receipt.created_at));
        }
        let mut response = query
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "apply_correction_batch").map_err(operation)?;
        Ok(CorrectionWriteOutcome {
            source_id: source
                .as_ref()
                .map(|source| source.id().as_str().to_owned())
                .unwrap_or_default(),
            episode_id: episode
                .as_ref()
                .map(|episode| episode.id().to_string())
                .unwrap_or_default(),
            claim_id: claim
                .as_ref()
                .map(|claim| claim.id.to_string())
                .unwrap_or_default(),
            belief: current,
        })
    }

    async fn list_belief_revisions(
        &self,
        belief_id: &BeliefId,
    ) -> Result<Vec<BeliefRevision>, EpistemicRepositoryError> {
        let records: Vec<Object> = self
            .store
            .query("SELECT * FROM belief_revision WHERE belief_id = $belief_id ORDER BY created_at ASC, id ASC")
            .bind(("belief_id", belief_id.as_str()))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    async fn store_context_pack(
        &self,
        pack: ContextPack,
    ) -> Result<ContextPack, EpistemicRepositoryError> {
        let payload = serde_json::to_string(&pack)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE context_pack CONTENT { id: $id, payload: $payload, created_at: $created_at }")
            .bind(("id", pack.id.as_str()))
            .bind(("payload", payload))
            .bind(("created_at", pack.created_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "store_context_pack").map_err(operation)?;
        Ok(pack)
    }

    async fn get_context_pack(
        &self,
        id: &ContextPackId,
    ) -> Result<Option<ContextPack>, EpistemicRepositoryError> {
        self.get_by_id("context_pack", id.as_str())
            .await
            .map(|record| record.map(decode).transpose())
            .map_err(operation)?
            .map_err(operation)
    }

    async fn store_memory_item(
        &self,
        item: MemoryItem,
    ) -> Result<MemoryItem, EpistemicRepositoryError> {
        if let Some(existing) = self
            .find_by_key("memory_item", "dedupe_key", &item.dedupe_key)
            .await
            .map_err(operation)?
        {
            let existing: MemoryItem = decode(existing).map_err(operation)?;
            // The dedupe key is the full capture identity (kind, scope, holder,
            // visible holders, content). A row that does not share that identity
            // is never returned for this capture, even if the stored key
            // collides: handing one scope or holder another capture's record is
            // the defect this guard exists to make impossible. Refusing here is
            // fail-closed — the caller gets an integrity error, never another
            // principal's record.
            if !existing.shares_capture_identity(&item) {
                return Err(operation(SurrealEpistemicError::IdentityMismatch {
                    detail: format!(
                        "dedupe key collides with a different capture (stored {}, incoming {})",
                        existing.id.as_str(),
                        item.id.as_str()
                    ),
                }));
            }
            return Ok(existing);
        }
        let payload = serde_json::to_string(&item)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE memory_item CONTENT { id: $id, payload: $payload, dedupe_key: $dedupe_key, content: $content, archived: $archived, salience: $salience, created_at: $created_at, scope_key: $scope_key, holder_actor_id: $holder_actor_id, visible_to_holders: $visible_to_holders }")
            .bind(("id", item.id.as_str()))
            .bind(("payload", payload))
            .bind(("dedupe_key", item.dedupe_key.clone()))
            .bind(("content", item.content.clone()))
            .bind(("archived", item.archived))
            .bind(("salience", item.salience))
            .bind(("created_at", item.created_at))
            .bind(("scope_key", item.scope_key.clone()))
            .bind(("holder_actor_id", item.holder_actor_id.clone()))
            .bind(("visible_to_holders", item.visible_to_holders.clone()))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "store_memory_item").map_err(operation)?;
        Ok(item)
    }

    async fn search_memory_items(
        &self,
        query: &MemoryItemSearch,
    ) -> Result<Vec<MemoryItem>, EpistemicRepositoryError> {
        let mut sql = String::from("SELECT * FROM memory_item WHERE 1 = 1");
        if !query.include_archived {
            sql.push_str(" AND archived = false");
        }
        if query.phrase.is_some() {
            sql.push_str(" AND content CONTAINS $phrase");
        }
        sql.push_str(" ORDER BY salience DESC, created_at DESC, id ASC");
        if query.limit > 0 {
            sql.push_str(" LIMIT $limit");
        }
        let mut request = self.store.query(sql);
        if let Some(phrase) = &query.phrase {
            request = request.bind(("phrase", phrase.clone()));
        }
        if query.limit > 0 {
            request = request.bind(("limit", query.limit));
        }
        let records: Vec<Object> = request
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    /// Native bounded scoped read.
    ///
    /// The exact `scope_key` equality bound and the holder predicate run inside
    /// the query, so only rows from the caller's own scope are materialized, and
    /// the `limit + 1` fetch keeps `capped` honest without a second COUNT.
    ///
    /// This SQL filter is a projection of [`memory_item_authorized`], never a
    /// second authority: every row it returns is re-authorized in Rust before it
    /// can be disclosed, and the adversarial corpus asserts this path and the
    /// trait's default path agree row for row.
    async fn search_memory_items_scoped(
        &self,
        query: &ScopedMemoryQuery,
    ) -> Result<ScopedMemoryItems, EpistemicRepositoryError> {
        let limit = query.limit.max(1);
        let scope_key = scope_hash(&query.access.scope);
        let mut sql = String::from(
            "SELECT * FROM memory_item WHERE archived = false AND scope_key = $scope_key \
             AND (holder_actor_id = $holder OR visible_to_holders CONTAINS $holder)",
        );
        if query.phrase.is_some() {
            sql.push_str(" AND content CONTAINS $phrase");
        }
        sql.push_str(" ORDER BY salience DESC, created_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope_key", scope_key))
            .bind(("holder", query.access.holder.clone()))
            .bind(("limit", limit + 1));
        if let Some(phrase) = &query.phrase {
            request = request.bind(("phrase", phrase.clone()));
        }
        let records: Vec<Object> = request
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        let mut items: Vec<MemoryItem> = records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)?
            .into_iter()
            .filter(|item: &MemoryItem| memory_item_authorized(item, &query.access))
            .collect();
        let capped = items.len() > limit;
        items.truncate(limit);
        Ok(ScopedMemoryItems { items, capped })
    }

    async fn append_trace(&self, trace: Trace) -> Result<Trace, EpistemicRepositoryError> {
        append_payload(
            &self.store,
            "trace",
            trace.id.as_str(),
            &trace,
            trace.created_at,
        )
        .await
    }

    async fn enqueue_proposal(
        &self,
        proposal: Proposal,
    ) -> Result<Proposal, EpistemicRepositoryError> {
        let payload = serde_json::to_string(&proposal)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE proposal CONTENT { id: $id, payload: $payload, status: $status, created_at: $created_at }")
            .bind(("id", proposal.id.as_str()))
            .bind(("payload", payload))
            .bind(("status", proposal.status.clone()))
            .bind(("created_at", proposal.created_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "enqueue_proposal").map_err(operation)?;
        Ok(proposal)
    }

    async fn list_proposals(
        &self,
        limit: usize,
    ) -> Result<Vec<Proposal>, EpistemicRepositoryError> {
        let query = if limit > 0 {
            "SELECT * FROM proposal WHERE status = 'pending' OR payload CONTAINS '\"status\":\"pending\"' ORDER BY created_at ASC, id ASC LIMIT $limit"
        } else {
            "SELECT * FROM proposal WHERE status = 'pending' OR payload CONTAINS '\"status\":\"pending\"' ORDER BY created_at ASC, id ASC"
        };
        let mut request = self.store.query(query);
        if limit > 0 {
            request = request.bind(("limit", limit));
        }
        let records: Vec<Object> = request
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    async fn get_proposal(
        &self,
        id: &ProposalId,
    ) -> Result<Option<Proposal>, EpistemicRepositoryError> {
        self.get_by_id("proposal", id.as_str())
            .await
            .map(|record| record.map(decode).transpose())
            .map_err(operation)?
            .map_err(operation)
    }

    async fn update_proposal(
        &self,
        proposal: Proposal,
    ) -> Result<Proposal, EpistemicRepositoryError> {
        let payload = serde_json::to_string(&proposal)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query(
                "UPDATE proposal SET payload = $payload, status = $status WHERE id = type::record('proposal', $id)",
            )
            .bind(("id", proposal.id.as_str()))
            .bind(("payload", payload))
            .bind(("status", proposal.status.clone()))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "update_proposal").map_err(operation)?;
        Ok(proposal)
    }

    async fn store_relation(
        &self,
        relation: GraphRelation,
    ) -> Result<GraphRelation, EpistemicRepositoryError> {
        if let Some(existing) = self
            .find_by_key("memory_relation", "dedupe_key", &relation.dedupe_key)
            .await
            .map_err(operation)?
        {
            return decode(existing).map_err(operation);
        }
        let payload = serde_json::to_string(&relation)
            .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
        let mut response = self.store
            .query("CREATE memory_relation CONTENT { id: $id, payload: $payload, dedupe_key: $dedupe_key, in_id: $in_id, out_id: $out_id, resolved: $resolved, created_at: $created_at }")
            .bind(("id", relation.id.as_str()))
            .bind(("payload", payload))
            .bind(("dedupe_key", relation.dedupe_key.clone()))
            .bind(("in_id", relation.in_id.clone()))
            .bind(("out_id", relation.out_id.clone()))
            .bind(("resolved", relation.resolved))
            .bind(("created_at", relation.created_at))
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        refuse_statements(&mut response, "store_relation").map_err(operation)?;
        Ok(relation)
    }

    async fn list_unresolved_relations(
        &self,
    ) -> Result<Vec<GraphRelation>, EpistemicRepositoryError> {
        let records: Vec<Object> = self
            .store
            .query("SELECT * FROM memory_relation WHERE resolved = false ORDER BY created_at ASC, id ASC")
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map_err(operation)
    }

    async fn list_relations(&self) -> Result<Vec<GraphRelation>, EpistemicRepositoryError> {
        let records: Vec<Object> = self
            .store
            .query("SELECT * FROM memory_relation ORDER BY created_at ASC, id ASC")
            .await
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
            .take(0)
            .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
        records
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<GraphRelation>, _>>()
            .map_err(operation)
    }

    async fn store_predicate_definition(
        &self,
        definition: PredicateDefinition,
    ) -> Result<PredicateDefinition, EpistemicRepositoryError> {
        if let Some(existing) = self
            .find_by_key("predicate_definition", "key", &definition.key)
            .await
            .map_err(operation)?
        {
            return decode(existing).map_err(operation);
        }
        append_registry_definition(
            &self.store,
            "predicate_definition",
            &definition.key,
            &definition,
            definition.created_at,
        )
        .await
    }

    async fn get_predicate_definition(
        &self,
        key: &str,
    ) -> Result<Option<PredicateDefinition>, EpistemicRepositoryError> {
        self.find_by_key("predicate_definition", "key", key)
            .await
            .map_err(operation)?
            .map(decode)
            .transpose()
            .map_err(operation)
    }

    async fn list_predicate_definitions(
        &self,
    ) -> Result<Vec<PredicateDefinition>, EpistemicRepositoryError> {
        list_registry_definitions(&self.store, "predicate_definition").await
    }

    async fn store_dimension_definition(
        &self,
        definition: DimensionDefinition,
    ) -> Result<DimensionDefinition, EpistemicRepositoryError> {
        if let Some(existing) = self
            .find_by_key("dimension_definition", "key", &definition.key)
            .await
            .map_err(operation)?
        {
            return decode(existing).map_err(operation);
        }
        append_registry_definition(
            &self.store,
            "dimension_definition",
            &definition.key,
            &definition,
            Utc::now(),
        )
        .await
    }

    async fn get_dimension_definition(
        &self,
        key: &str,
    ) -> Result<Option<DimensionDefinition>, EpistemicRepositoryError> {
        self.find_by_key("dimension_definition", "key", key)
            .await
            .map_err(operation)?
            .map(decode)
            .transpose()
            .map_err(operation)
    }

    async fn list_dimension_definitions(
        &self,
    ) -> Result<Vec<DimensionDefinition>, EpistemicRepositoryError> {
        list_registry_definitions(&self.store, "dimension_definition").await
    }
}

async fn append_registry_definition<T>(
    store: &SurrealStore,
    table: &str,
    key: &str,
    value: &T,
    created_at: DateTime<Utc>,
) -> Result<T, EpistemicRepositoryError>
where
    T: serde::Serialize + Clone,
{
    let payload = serde_json::to_string(value)
        .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
    let query = format!(
        "CREATE {table} CONTENT {{ id: $id, key: $key, payload: $payload, created_at: $created_at }}"
    );
    let mut response = store
        .query(query)
        .bind(("id", key.to_owned()))
        .bind(("key", key.to_owned()))
        .bind(("payload", payload))
        .bind(("created_at", created_at))
        .await
        .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
    refuse_statements(&mut response, "append_registry_definition").map_err(operation)?;
    Ok(value.clone())
}

async fn list_registry_definitions<T>(
    store: &SurrealStore,
    table: &str,
) -> Result<Vec<T>, EpistemicRepositoryError>
where
    T: serde::de::DeserializeOwned,
{
    let query = format!("SELECT * FROM {table} ORDER BY key ASC");
    let records: Vec<Object> = store
        .query(query)
        .await
        .map_err(|error| operation(SurrealEpistemicError::Query(error)))?
        .take(0)
        .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
    records
        .into_iter()
        .map(decode)
        .collect::<Result<Vec<_>, _>>()
        .map_err(operation)
}

async fn append_payload<T>(
    store: &SurrealStore,
    table: &str,
    id: &str,
    value: &T,
    created_at: DateTime<Utc>,
) -> Result<T, EpistemicRepositoryError>
where
    T: serde::Serialize + Clone,
{
    let payload = serde_json::to_string(value)
        .map_err(|error| operation(SurrealEpistemicError::Encode(error)))?;
    let query =
        format!("CREATE {table} CONTENT {{ id: $id, payload: $payload, created_at: $created_at }}");
    let mut response = store
        .query(query)
        .bind(("id", id))
        .bind(("payload", payload))
        .bind(("created_at", created_at))
        .await
        .map_err(|error| operation(SurrealEpistemicError::Query(error)))?;
    refuse_statements(&mut response, "append_payload").map_err(operation)?;
    Ok(value.clone())
}

impl SurrealEpistemicRepository {
    async fn find_by_key(
        &self,
        table: &str,
        field: &str,
        value: &str,
    ) -> Result<Option<Object>, SurrealEpistemicError> {
        let query = format!("SELECT * FROM {table} WHERE {field} = $value LIMIT 1");
        self.store
            .query(query)
            .bind(("value", value.to_owned()))
            .await
            .map_err(SurrealEpistemicError::Query)?
            .take(0)
            .map_err(SurrealEpistemicError::Query)
    }

    async fn get_by_id(
        &self,
        table: &str,
        id: &str,
    ) -> Result<Option<Object>, SurrealEpistemicError> {
        let query = format!("SELECT * FROM {table} WHERE id = type::record('{table}', $id)");
        self.store
            .query(query)
            .bind(("id", id.to_owned()))
            .await
            .map_err(SurrealEpistemicError::Query)?
            .take(0)
            .map_err(SurrealEpistemicError::Query)
    }
}

fn decode<T: serde::de::DeserializeOwned>(record: Object) -> Result<T, SurrealEpistemicError> {
    let payload = record
        .into_inner()
        .get("payload")
        .and_then(|value| value.clone().into_t::<String>().ok())
        .ok_or(SurrealEpistemicError::MissingPayload)?;
    serde_json::from_str(&payload).map_err(SurrealEpistemicError::Decode)
}

/// Refuses a response whose statements were rejected.
///
/// `Query::await` reports transport and parse failures only. A statement
/// rejected inside a `BEGIN … COMMIT` batch arrives in the response with the
/// whole transaction rolled back, so without this check a rolled-back write
/// returns `Ok` and the caller records an accepted write that does not exist.
fn refuse_statements(
    response: &mut surrealdb::IndexedResults,
    context: &'static str,
) -> Result<(), SurrealEpistemicError> {
    let errors = response.take_errors();
    if let Some((statement, error)) = errors.into_iter().min_by_key(|(index, _)| *index) {
        return Err(SurrealEpistemicError::StatementRejected {
            context,
            statement,
            detail: error.to_string(),
        });
    }
    Ok(())
}

fn operation(error: impl std::error::Error + Send + Sync + 'static) -> EpistemicRepositoryError {
    EpistemicRepositoryError::Operation(Box::new(error))
}

fn belief_state(belief: &Belief) -> &'static str {
    match belief.state {
        lighting_core::BeliefState::Active => "active",
        lighting_core::BeliefState::Disputed => "disputed",
        lighting_core::BeliefState::Superseded => "superseded",
        lighting_core::BeliefState::Archived => "archived",
    }
}

const SCHEMA_MIGRATION_V9: &str = r#"
DEFINE TABLE IF NOT EXISTS epistemic_claim SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON epistemic_claim TYPE string;
DEFINE FIELD IF NOT EXISTS dedupe_key ON epistemic_claim TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON epistemic_claim TYPE datetime;
DEFINE INDEX IF NOT EXISTS epistemic_claim_dedupe ON epistemic_claim FIELDS dedupe_key UNIQUE;

DEFINE TABLE IF NOT EXISTS belief SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON belief TYPE string;
DEFINE FIELD IF NOT EXISTS stale ON belief TYPE bool;
DEFINE FIELD IF NOT EXISTS state ON belief TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON belief TYPE datetime;
DEFINE INDEX IF NOT EXISTS belief_stale ON belief FIELDS stale;

DEFINE TABLE IF NOT EXISTS belief_revision SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS belief_id ON belief_revision TYPE string;
DEFINE FIELD IF NOT EXISTS payload ON belief_revision TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON belief_revision TYPE datetime;
DEFINE INDEX IF NOT EXISTS belief_revision_belief ON belief_revision FIELDS belief_id;

DEFINE TABLE IF NOT EXISTS context_pack SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON context_pack TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON context_pack TYPE datetime;

DEFINE TABLE IF NOT EXISTS memory_item SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON memory_item TYPE string;
DEFINE FIELD IF NOT EXISTS dedupe_key ON memory_item TYPE string;
DEFINE FIELD IF NOT EXISTS content ON memory_item TYPE string;
DEFINE FIELD IF NOT EXISTS archived ON memory_item TYPE bool;
DEFINE FIELD IF NOT EXISTS salience ON memory_item TYPE float;
DEFINE FIELD IF NOT EXISTS created_at ON memory_item TYPE datetime;
DEFINE INDEX IF NOT EXISTS memory_item_dedupe ON memory_item FIELDS dedupe_key UNIQUE;

DEFINE TABLE IF NOT EXISTS trace SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON trace TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON trace TYPE datetime;

DEFINE TABLE IF NOT EXISTS proposal SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON proposal TYPE string;
DEFINE FIELD IF NOT EXISTS status ON proposal TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON proposal TYPE datetime;

DEFINE TABLE IF NOT EXISTS memory_relation SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS payload ON memory_relation TYPE string;
DEFINE FIELD IF NOT EXISTS dedupe_key ON memory_relation TYPE string;
DEFINE FIELD IF NOT EXISTS in_id ON memory_relation TYPE string;
DEFINE FIELD IF NOT EXISTS out_id ON memory_relation TYPE string;
DEFINE FIELD IF NOT EXISTS resolved ON memory_relation TYPE bool;
DEFINE FIELD IF NOT EXISTS created_at ON memory_relation TYPE datetime;
DEFINE INDEX IF NOT EXISTS memory_relation_dedupe ON memory_relation FIELDS dedupe_key UNIQUE;
DEFINE INDEX IF NOT EXISTS memory_relation_resolved ON memory_relation FIELDS resolved;

DEFINE TABLE IF NOT EXISTS predicate_definition SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS key ON predicate_definition TYPE string;
DEFINE FIELD IF NOT EXISTS payload ON predicate_definition TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON predicate_definition TYPE datetime;
DEFINE INDEX IF NOT EXISTS predicate_definition_key ON predicate_definition FIELDS key UNIQUE;

DEFINE TABLE IF NOT EXISTS dimension_definition SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS key ON dimension_definition TYPE string;
DEFINE FIELD IF NOT EXISTS payload ON dimension_definition TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON dimension_definition TYPE datetime;
DEFINE INDEX IF NOT EXISTS dimension_definition_key ON dimension_definition FIELDS key UNIQUE;

  -- bootstrap stamp moved to crate::schema::stamp_schema_version (monotone; own version passed at the migrate call site)
"#;

const SCHEMA_MIGRATION_V10: &str = r#"
-- Allow legacy rows with no scope while the UPDATE below backfills them.
DEFINE FIELD IF NOT EXISTS scope ON belief TYPE option<object> VALUE encoding::json::decode(payload).scope;
DEFINE FIELD IF NOT EXISTS scope.* ON belief TYPE option<string>;
DEFINE INDEX IF NOT EXISTS belief_scope ON belief FIELDS scope;

UPDATE belief SET scope = encoding::json::decode(payload).scope WHERE scope = NONE;

  -- bootstrap stamp moved to crate::schema::stamp_schema_version (monotone; own version passed at the migrate call site)
"#;

const SCHEMA_MIGRATION_V11: &str = r#"
DEFINE TABLE IF NOT EXISTS correction_idempotency SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS key ON correction_idempotency TYPE string;
DEFINE FIELD IF NOT EXISTS payload ON correction_idempotency TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON correction_idempotency TYPE datetime;
DEFINE INDEX IF NOT EXISTS correction_idempotency_key ON correction_idempotency FIELDS key UNIQUE;

  -- bootstrap stamp moved to crate::schema::stamp_schema_version (monotone; own version passed at the migrate call site)
"#;

// Scoped soft memory: the projection fields that let a scoped read be bounded
// inside the query instead of after a full scan. Existing rows keep no value
// here and stay excluded from scoped reads, which is the fail-closed direction.
const SCHEMA_MIGRATION_V12: &str = r#"
DEFINE FIELD IF NOT EXISTS scope_key ON memory_item TYPE option<string>;
DEFINE FIELD IF NOT EXISTS holder_actor_id ON memory_item TYPE option<string>;
DEFINE FIELD IF NOT EXISTS visible_to_holders ON memory_item TYPE array<string>;
DEFINE INDEX IF NOT EXISTS memory_item_scope ON memory_item FIELDS scope_key;

  -- bootstrap stamp moved to crate::schema::stamp_schema_version (monotone; own version passed at the migrate call site)
"#;
