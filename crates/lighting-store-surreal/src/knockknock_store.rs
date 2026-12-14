//! Durable join records for Project Knockknock (KNOCKKNOCK-001 draft.2 §4).
//!
//! The store holds the *question* — a pending join that grants nothing — and then applies the
//! *effect* through the existing access tables, in one transaction:
//!
//! ```text
//! BEGIN
//!   CREATE join_cas            -- unique (request, revision): the CAS guard
//!   UPDATE join_request        -- pending -> approved, revision advanced
//!   CREATE access_principal
//!   CREATE access_credential
//!   CREATE access_grant (per exact scope)
//!   CREATE join_receipt        -- unique idempotency_key
//! COMMIT
//! ```
//!
//! Two properties are load-bearing and are the reason this is a transaction rather than a
//! sequence of calls:
//!
//! * **A refusal leaves nothing behind.** If any statement fails, the commit does not happen, so
//!   a rejected approval cannot leave a principal without a credential, or a credential bound to
//!   a request that is still pending.
//! * **A losing concurrent writer is refused, not silently dropped.** The `join_cas` row is keyed
//!   on `(request, expected_revision)` with a unique index, so two stewards deciding the same
//!   request at the same revision cannot both commit; the loser gets a conflict and rereads.
//!
//! The CAS guard is an insert rather than an `UPDATE ... WHERE revision = $expected` because an
//! update that matches no row succeeds with zero rows affected, which is indistinguishable from
//! success at the call site. This follows the same pattern as `bounded_store`, deliberately: one
//! proven concurrency idiom in the repository, not two.

use chrono::{DateTime, Utc};
use lighting_core::Scope;
use lighting_core::identity::ScopeGrant;
use lighting_core::knockknock::{
    JoinOutcome, JoinRequest, JoinState, KnockknockError, VerifiedChannel,
};
use serde_json::Value;
use surrealdb::types::{Object, Value as SurrealValue};

use crate::{StoreConfig, SurrealStore};

/// Schema for the join tables. Additive: nothing here alters an existing table.
pub const JOIN_SCHEMA: &str = "\
DEFINE TABLE IF NOT EXISTS join_request SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS request ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS label ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS identity_key ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS channel ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS grants_json ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS binding_ref ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS state ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS principal ON join_request TYPE option<string>;
DEFINE FIELD IF NOT EXISTS intent_hash ON join_request TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON join_request TYPE int;
DEFINE FIELD IF NOT EXISTS expires_at ON join_request TYPE int;
DEFINE FIELD IF NOT EXISTS revision ON join_request TYPE int;
DEFINE FIELD IF NOT EXISTS decided_by ON join_request TYPE option<string>;
DEFINE FIELD IF NOT EXISTS decided_at ON join_request TYPE option<int>;
DEFINE FIELD IF NOT EXISTS decision_reason ON join_request TYPE option<string>;
DEFINE INDEX IF NOT EXISTS join_request_unique ON join_request FIELDS request UNIQUE;
DEFINE INDEX IF NOT EXISTS join_identity_unique ON join_request FIELDS identity_key UNIQUE;
DEFINE TABLE IF NOT EXISTS join_cas SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS request ON join_cas TYPE string;
DEFINE FIELD IF NOT EXISTS revision ON join_cas TYPE int;
DEFINE INDEX IF NOT EXISTS join_cas_unique ON join_cas FIELDS request, revision UNIQUE;
DEFINE TABLE IF NOT EXISTS join_receipt SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS request ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS principal ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS actor ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS idempotency_key ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS intent_hash ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS revision ON join_receipt TYPE int;
DEFINE FIELD IF NOT EXISTS outcome ON join_receipt TYPE string;
DEFINE FIELD IF NOT EXISTS effective_verified ON join_receipt TYPE bool;
DEFINE FIELD IF NOT EXISTS created_at ON join_receipt TYPE int;
DEFINE INDEX IF NOT EXISTS join_receipt_key ON join_receipt FIELDS idempotency_key UNIQUE;
";

#[derive(Debug)]
pub enum JoinStoreError {
    /// Storage/query failure. Never treated as "nothing happened".
    Query(String),
    /// A statement was rejected; carries the root cause rather than the transaction cascade.
    StatementRejected { statement: usize, detail: String },
    /// Someone else decided this request first.
    Conflict { expected: i64, actual: Option<i64> },
    /// The verified subject already has a join record or a principal.
    DuplicateIdentity { identity_key: String },
    /// Same idempotency key, different normalised intent.
    IdempotencyConflict,
    /// The join does not exist.
    NotFound { request: String },
    /// The domain layer refused the operation; nothing was written.
    Domain(KnockknockError),
}

impl std::fmt::Display for JoinStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Query(detail) => write!(formatter, "join store query failed: {detail}"),
            Self::StatementRejected { statement, detail } => {
                write!(formatter, "join statement {statement} rejected: {detail}")
            }
            Self::Conflict { expected, actual } => {
                write!(
                    formatter,
                    "join revision conflict: expected {expected}, actual {actual:?}"
                )
            }
            Self::DuplicateIdentity { identity_key } => {
                write!(formatter, "duplicate verified identity: {identity_key}")
            }
            Self::IdempotencyConflict => write!(formatter, "idempotency conflict"),
            Self::NotFound { request } => write!(formatter, "join {request} not found"),
            Self::Domain(error) => write!(formatter, "join refused: {error:?}"),
        }
    }
}

impl std::error::Error for JoinStoreError {}

impl From<KnockknockError> for JoinStoreError {
    fn from(error: KnockknockError) -> Self {
        Self::Domain(error)
    }
}

/// Everything a single atomic approval needs. Borrowed rather than owned so the caller keeps the
/// domain types it validated.
#[derive(Debug, Clone)]
pub struct ProvisionPlan<'a> {
    pub request_id: &'a str,
    pub expected_revision: i64,
    pub principal_id: &'a str,
    pub credential_fingerprint: &'a str,
    pub grants: &'a [ScopeGrant],
    pub actor: &'a str,
    pub idempotency_key: &'a str,
    /// Canonical hash of the requested effect; replay requires it to match exactly.
    pub intent_hash: &'a str,
    pub now_secs: i64,
}

/// What the caller may claim after a successful commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionReceipt {
    pub request_id: String,
    pub principal: String,
    pub state: JoinState,
    pub revision: i64,
    pub grants: usize,
    pub outcome: String,
    /// True only because the same transaction wrote the rows this receipt describes.
    pub effective_verified: bool,
}

#[derive(Clone)]
pub struct SurrealJoinRepository {
    store: SurrealStore,
}

impl SurrealJoinRepository {
    pub fn new(store: SurrealStore) -> Self {
        Self { store }
    }

    pub async fn migrate(&self) -> Result<(), JoinStoreError> {
        // Gate the additive DDL too: a future-version store must be refused
        // before ANY mutation, including CREATE TABLE IF NOT EXISTS.
        crate::schema::guard_future_store(&self.store)
            .await
            .map_err(query)?;
        let mut response = self.store.query(JOIN_SCHEMA).await.map_err(query)?;
        self.refuse(&mut response, "join migrate")
    }

    fn refuse(
        &self,
        response: &mut surrealdb::IndexedResults,
        label: &str,
    ) -> Result<(), JoinStoreError> {
        let errors = response.take_errors();
        if errors.is_empty() {
            return Ok(());
        }
        let mut collected: Vec<(usize, String)> = errors
            .into_iter()
            .map(|(index, error)| (index, error.to_string()))
            .collect();
        collected.sort_by_key(|(index, _)| *index);
        let cascade = |detail: &str| detail.contains("failed transaction");
        let (statement, detail) = collected
            .iter()
            .find(|(_, detail)| !cascade(detail))
            .or_else(|| collected.first())
            .cloned()
            .expect("non-empty error list");
        reject(statement, detail, label)
    }

    /// Persist a pending join. Idempotent on `request_id`: a retry with the same intent returns
    /// `Unchanged`, a retry with different intent is a conflict. A pending join writes no access
    /// rows whatsoever, which is the property that makes the state meaningful.
    pub async fn open(
        &self,
        request: &JoinRequest,
        intent_hash: &str,
    ) -> Result<JoinOutcome, JoinStoreError> {
        if let Some(existing) = self.request(&request.request_id).await? {
            if existing.0 == intent_hash {
                return Ok(JoinOutcome::Unchanged {
                    state: existing.1.state,
                    revision: existing.1.revision,
                });
            }
            return Err(JoinStoreError::IdempotencyConflict);
        }

        // A terminal decision must not occupy the identity slot forever. The unique index means
        // "at most one OPEN identity", not "one identity ever": a denied or expired knock granted
        // nothing, so locking that verified subject out permanently would be the worst of both
        // outcomes. Closed rows keep their history and release the slot by taking a suffixed key.
        let mut response = self
            .store
            .query(
                "UPDATE join_request SET identity_key = identity_key + '#closed:' + request
                 WHERE identity_key = $identity_key AND (state = 'denied' OR state = 'expired');",
            )
            .bind(("identity_key", request.identity_key.clone()))
            .await
            .map_err(query)?;
        self.refuse(&mut response, "release closed identity slot")?;
        let grants_json = serde_json::to_string(&request.requested_grants)
            .map_err(|error| JoinStoreError::Query(error.to_string()))?;
        let mut response = self
            .store
            .query(
                "CREATE join_request CONTENT {
                    request: $request,
                    label: $label,
                    identity_key: $identity_key,
                    channel: $channel,
                    grants_json: $grants_json,
                    binding_ref: $binding_ref,
                    state: $state,
                    principal: NONE,
                    intent_hash: $intent_hash,
                    created_at: $created_at,
                    expires_at: $expires_at,
                    revision: $revision,
                    decided_by: NONE,
                    decided_at: NONE,
                    decision_reason: NONE
                 };",
            )
            .bind(("request", request.request_id.clone()))
            .bind(("label", request.label.clone()))
            .bind(("identity_key", request.identity_key.clone()))
            .bind(("channel", request.channel.as_str().to_owned()))
            .bind(("grants_json", grants_json))
            .bind(("binding_ref", request.binding_ref.clone()))
            .bind(("state", request.state.as_str().to_owned()))
            .bind(("intent_hash", intent_hash.to_owned()))
            .bind(("created_at", request.created_at))
            .bind(("expires_at", request.expires_at))
            .bind(("revision", request.revision))
            .await
            .map_err(query)?;
        match self.refuse(&mut response, "open join") {
            Ok(()) => Ok(JoinOutcome::Pending {
                revision: request.revision,
                expires_at: request.expires_at,
            }),
            // A unique-index violation on the identity key is a duplicate identity, not a
            // generic storage failure: report it as such so the caller can resolve the name.
            Err(JoinStoreError::StatementRejected { detail, .. })
                if detail.contains("join_identity_unique") =>
            {
                Err(JoinStoreError::DuplicateIdentity {
                    identity_key: request.identity_key.clone(),
                })
            }
            // Two concurrent opens for one request: the loser rereads and reports the winner.
            Err(JoinStoreError::StatementRejected { detail, .. })
                if detail.contains("join_request_unique") =>
            {
                match self.request(&request.request_id).await? {
                    Some((existing_intent, existing)) if existing_intent == intent_hash => {
                        Ok(JoinOutcome::Unchanged {
                            state: existing.state,
                            revision: existing.revision,
                        })
                    }
                    Some(_) => Err(JoinStoreError::IdempotencyConflict),
                    None => Err(JoinStoreError::Query(
                        "unique violation but no join record".to_owned(),
                    )),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Read a join and the intent hash it was opened with.
    pub async fn request(
        &self,
        request_id: &str,
    ) -> Result<Option<(String, JoinRequest)>, JoinStoreError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM join_request WHERE request = $request LIMIT 1")
            .bind(("request", request_id.to_owned()))
            .await
            .map_err(query)?
            .take(0)
            .map_err(query)?;
        rows.into_iter().next().map(decode_join).transpose()
    }

    /// List joins, oldest first, bounded. Admission records only — authority
    /// is never read from these rows (see module docs); this exists so a
    /// steward can see what is pending.
    pub async fn list_requests(&self, limit: usize) -> Result<Vec<JoinRequest>, JoinStoreError> {
        let limit = (limit as i64).clamp(1, 200);
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM join_request ORDER BY created_at ASC, request ASC LIMIT $limit")
            .bind(("limit", limit))
            .await
            .map_err(query)?
            .take(0)
            .map_err(query)?;
        rows.into_iter()
            .map(decode_join)
            .collect::<Result<Vec<_>, _>>()
            .map(|rows| rows.into_iter().map(|(_, join)| join).collect())
    }

    /// Approve a pending join and provision its access in one transaction.
    ///
    /// The transaction is the unit of meaning: a caller may claim "approved and provisioned" only
    /// when this returns, because the same commit wrote the principal, the credential binding, the
    /// grants, the join state and the receipt.
    pub async fn approve(
        &self,
        plan: &ProvisionPlan<'_>,
    ) -> Result<ProvisionReceipt, JoinStoreError> {
        // Replay before writing: same key + same intent returns the original receipt; a different
        // intent under the same key is a conflict, never a second application.
        if let Some(existing) = self.receipt(plan.idempotency_key).await? {
            if existing.intent_hash == plan.intent_hash
                && existing.actor == plan.actor
                && existing.request == plan.request_id
                && existing.principal == plan.principal_id
            {
                return Ok(ProvisionReceipt {
                    request_id: existing.request,
                    principal: existing.principal,
                    state: JoinState::Approved,
                    revision: existing.revision,
                    grants: existing.grants,
                    outcome: "UNCHANGED".to_owned(),
                    effective_verified: existing.effective_verified,
                });
            }
            return Err(JoinStoreError::IdempotencyConflict);
        }

        let Some((_, join)) = self.request(plan.request_id).await? else {
            return Err(JoinStoreError::NotFound {
                request: plan.request_id.to_owned(),
            });
        };

        // The caller's expectation must match the revision we actually read, or the CAS row
        // below would guard a revision nobody is transitioning (a unique insert on a
        // never-existing revision succeeds, so a stale caller would otherwise be applied).
        if join.revision != plan.expected_revision {
            return Err(JoinStoreError::Conflict {
                expected: plan.expected_revision,
                actual: Some(join.revision),
            });
        }

        if join.state != JoinState::Pending {
            return Err(JoinStoreError::Domain(KnockknockError::NotPending {
                state: join.state,
            }));
        }
        if join.expires_at <= plan.now_secs {
            return Err(JoinStoreError::Domain(KnockknockError::Expired));
        }
        if plan.grants.is_empty() {
            return Err(JoinStoreError::Domain(
                KnockknockError::ApprovalGrantsNothing,
            ));
        }

        let mut statements = vec!["BEGIN TRANSACTION".to_owned()];
        // 1. CAS guard: unique (request, revision).
        statements.push(
            "CREATE join_cas CONTENT { request: $request, revision: $expected_revision }"
                .to_owned(),
        );
        // 2. Advance exactly one still-pending, unexpired join. Denial/expiry can race with
        //    approval without inserting a CAS row, so a zero-match UPDATE must abort the batch.
        statements.push(
            "LET $transition = (UPDATE join_request SET state = 'approved', revision = $next_revision,
             principal = $principal, decided_by = $actor, decided_at = $now
             WHERE request = $request AND revision = $expected_revision AND state = 'pending'
             AND expires_at > $now RETURN AFTER)"
                .to_owned(),
        );
        statements.push(
            "IF array::len($transition) != 1 { THROW 'join approval state conflict'; }".to_owned(),
        );
        // 3. Principal.
        statements.push(
            // Role is written explicitly and is always Ordinary here: a join admits an ordinary
            // agent. Steward, owner, enroller and broker roles are never created by approval, so a
            // steward cannot mint peers through the join surface.
            "CREATE type::record('access_principal', $principal_record) CONTENT {
                principal: $principal, state: 'active', role: 'ordinary', revision: 0,
                updated_at: $now_datetime
             }"
            .to_owned(),
        );
        // 4. Credential binding (digest only; the raw bearer never reaches storage).
        statements.push(
            "CREATE type::record('access_credential', $credential_record) CONTENT {
                token_sha256: $fingerprint, principal: $principal, state: 'active',
                created_at: $now_datetime, revoked_at: NONE
             }"
            .to_owned(),
        );
        // 5. One grant row per exact scope.
        for index in 0..plan.grants.len() {
            statements.push(format!(
                "CREATE type::record('access_grant', $grant_record_{index}) CONTENT {{
                    principal: $principal, scope: $grant_scope_{index},
                    can_read: $grant_can_read_{index}, can_write: $grant_can_write_{index}
                 }}"
            ));
        }
        // 6. Receipt in the same commit.
        statements.push(
            "CREATE join_receipt CONTENT {
                request: $request, principal: $principal, actor: $actor,
                idempotency_key: $idempotency_key, intent_hash: $intent_hash,
                revision: $next_revision, outcome: 'APPLIED',
                effective_verified: true, created_at: $now
             }"
            .to_owned(),
        );
        statements.push("COMMIT TRANSACTION".to_owned());

        let next_revision = join.revision + 1;
        let now_datetime =
            DateTime::<Utc>::from_timestamp(plan.now_secs, 0).unwrap_or_else(Utc::now);
        let mut query = self.store.query(statements.join(";\n"));
        query = query
            .bind(("request", plan.request_id.to_owned()))
            .bind(("expected_revision", join.revision))
            .bind(("next_revision", next_revision))
            .bind(("principal", plan.principal_id.to_owned()))
            .bind((
                "principal_record",
                credential_record_id("principal", plan.principal_id),
            ))
            .bind((
                "credential_record",
                credential_record_id("credential", plan.credential_fingerprint),
            ))
            .bind(("fingerprint", plan.credential_fingerprint.to_owned()))
            .bind(("actor", plan.actor.to_owned()))
            .bind(("idempotency_key", plan.idempotency_key.to_owned()))
            .bind(("intent_hash", plan.intent_hash.to_owned()))
            .bind(("now", plan.now_secs))
            .bind(("now_datetime", now_datetime));
        for (index, grant) in plan.grants.iter().enumerate() {
            query = query
                .bind((
                    format!("grant_record_{index}"),
                    credential_record_id("grant", &format!("{}|{}", plan.principal_id, index)),
                ))
                .bind((format!("grant_scope_{index}"), grant.scope.clone()))
                .bind((format!("grant_can_read_{index}"), grant.can_read))
                .bind((format!("grant_can_write_{index}"), grant.can_write));
        }

        let mut response = query.await.map_err(store_failure)?;
        match self.refuse(&mut response, "approve join") {
            Ok(()) => Ok(ProvisionReceipt {
                request_id: plan.request_id.to_owned(),
                principal: plan.principal_id.to_owned(),
                state: JoinState::Approved,
                revision: next_revision,
                grants: plan.grants.len(),
                outcome: "APPLIED".to_owned(),
                effective_verified: true,
            }),
            Err(JoinStoreError::StatementRejected { detail, .. })
                if detail.contains("write conflict")
                    || detail.contains("Transaction conflict")
                    || detail.contains("join approval state conflict") =>
            {
                // The engine refused the commit because a concurrent writer committed first.
                // Report the live revision so the caller rereads rather than guessing.
                let actual = self
                    .request(plan.request_id)
                    .await?
                    .map(|(_, join)| join.revision);
                Err(JoinStoreError::Conflict {
                    expected: plan.expected_revision,
                    actual,
                })
            }
            Err(JoinStoreError::StatementRejected { detail, .. })
                if detail.contains("join_cas_unique") =>
            {
                // Someone else decided first; report the live revision so the caller can reread
                // rather than guessing what changed.
                let actual = self
                    .request(plan.request_id)
                    .await?
                    .map(|(_, join)| join.revision);
                Err(JoinStoreError::Conflict {
                    expected: plan.expected_revision,
                    actual,
                })
            }
            Err(JoinStoreError::StatementRejected { detail, .. })
                if detail.contains("join_receipt_key") =>
            {
                Err(JoinStoreError::IdempotencyConflict)
            }
            Err(error) => Err(error),
        }
    }

    /// Deny (or cancel) a pending join. One statement, because the decision is one row: no
    /// principal, no credential and no grant are involved, so there is nothing to be atomic with.
    ///
    /// The identity key takes its closed suffix in the SAME update that records the refusal, so the
    /// uniqueness slot is released at the moment of decision. Mimo's K02 guard is the reason the
    /// suffix is confined to denied/expired rows: an APPROVED row must keep its pure identity key,
    /// because grants change under the same identity and binding (R -> RW -> R -> regrant) and
    /// suffixed approved rows would break identity continuity exactly where the spec tests it.
    pub async fn deny(
        &self,
        request_id: &str,
        expected_revision: i64,
        actor: &str,
        reason: &str,
        now_secs: i64,
    ) -> Result<JoinOutcome, JoinStoreError> {
        let Some((_, join)) = self.request(request_id).await? else {
            return Err(JoinStoreError::NotFound {
                request: request_id.to_owned(),
            });
        };
        if join.state != JoinState::Pending {
            return Err(JoinStoreError::Domain(KnockknockError::NotPending {
                state: join.state,
            }));
        }
        if join.revision != expected_revision {
            return Err(JoinStoreError::Conflict {
                expected: expected_revision,
                actual: Some(join.revision),
            });
        }
        let mut response = self
            .store
            .query(
                "UPDATE join_request SET state = 'denied', revision = $next, decided_by = $actor,
                 decided_at = $now, decision_reason = $reason,
                 identity_key = identity_key + '#closed:' + request
                 WHERE request = $request AND revision = $expected AND state = 'pending';",
            )
            .bind(("request", request_id.to_owned()))
            .bind(("expected", expected_revision))
            .bind(("next", expected_revision + 1))
            .bind(("actor", actor.to_owned()))
            .bind(("reason", reason.to_owned()))
            .bind(("now", now_secs))
            .await
            .map_err(query)?;
        self.refuse(&mut response, "deny join")?;
        let updated: Vec<Object> = response.take(0).map_err(query)?;
        if updated.is_empty() {
            // Lost the race with another decision: report the live revision rather than claiming a
            // denial that did not commit.
            let actual = self
                .request(request_id)
                .await?
                .map(|(_, join)| join.revision);
            return Err(JoinStoreError::Conflict {
                expected: expected_revision,
                actual,
            });
        }
        Ok(JoinOutcome::Applied {
            state: JoinState::Denied,
            revision: expected_revision + 1,
        })
    }
    /// Settle every pending join whose TTL has passed, and release its identity slot.
    ///
    /// Without this the slot release only happened on contact (the next knock for that identity),
    /// so a lapsed invitation could hold a verified subject's slot indefinitely. Expiry is a
    /// stored transition here, not an inference: a reader never has to decide whether `pending`
    /// with a past `expires_at` means pending or expired.
    ///
    /// Returns the number of rows transitioned, so a caller can report a real number instead of
    /// asserting that a sweep happened.
    pub async fn expire_due(&self, now_secs: i64) -> Result<usize, JoinStoreError> {
        let mut response = self
            .store
            .query(
                "UPDATE join_request SET state = 'expired', revision = revision + 1,
                 identity_key = identity_key + '#closed:' + request
                 WHERE state = 'pending' AND expires_at <= $now;",
            )
            .bind(("now", now_secs))
            .await
            .map_err(query)?;
        self.refuse(&mut response, "expire due joins")?;
        let updated: Vec<Object> = response.take(0).map_err(query)?;
        Ok(updated.len())
    }
    async fn receipt(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<StoredReceipt>, JoinStoreError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM join_receipt WHERE idempotency_key = $key LIMIT 1")
            .bind(("key", idempotency_key.to_owned()))
            .await
            .map_err(query)?
            .take(0)
            .map_err(query)?;
        rows.into_iter().next().map(decode_receipt).transpose()
    }
}

#[derive(Debug, Clone)]
pub struct StoredReceipt {
    pub request: String,
    pub principal: String,
    pub intent_hash: String,
    pub actor: String,
    pub revision: i64,
    pub grants: usize,
    pub outcome: String,
    pub effective_verified: bool,
}

fn query(error: impl std::fmt::Display) -> JoinStoreError {
    JoinStoreError::Query(error.to_string())
}

/// Same conversion under a name that is not shadowed by a local query builder.
fn store_failure(error: impl std::fmt::Display) -> JoinStoreError {
    JoinStoreError::Query(error.to_string())
}

fn reject(statement: usize, detail: String, label: &str) -> Result<(), JoinStoreError> {
    if detail.contains("already contains") || detail.contains("Database record") {
        // Unique index violations are expected control flow, not storage failure; the caller maps
        // them to a specific refusal by matching the index name.
        return Err(JoinStoreError::StatementRejected { statement, detail });
    }
    let _ = label;
    Err(JoinStoreError::StatementRejected { statement, detail })
}

/// Deterministic record ids: the same logical row always maps to the same record, so a retry
/// cannot create a duplicate.
fn credential_record_id(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

fn text_field(object: &Object, key: &str) -> Option<String> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<String>().ok())
}

fn int_field(object: &Object, key: &str) -> Option<i64> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<i64>().ok())
}

fn bool_field(object: &Object, key: &str) -> Option<bool> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<bool>().ok())
}

fn decode_join(object: Object) -> Result<(String, JoinRequest), JoinStoreError> {
    let request = text_field(&object, "request")
        .ok_or_else(|| JoinStoreError::Query("join_request.request missing".to_owned()))?;
    let grants_json = text_field(&object, "grants_json").unwrap_or_else(|| "[]".to_owned());
    let requested_grants: Vec<ScopeGrant> = serde_json::from_str(&grants_json)
        .map_err(|error| JoinStoreError::Query(error.to_string()))?;
    let state = text_field(&object, "state")
        .and_then(|value| JoinState::parse(&value))
        .ok_or_else(|| JoinStoreError::Query("join_request.state invalid".to_owned()))?;
    let channel = text_field(&object, "channel")
        .and_then(|value| match value.as_str() {
            "enroller_machine" => Some(VerifiedChannel::EnrollerMachine),
            "owner_consent" => Some(VerifiedChannel::OwnerConsent),
            "steward_invitation" => Some(VerifiedChannel::StewardInvitation),
            _ => None,
        })
        .ok_or_else(|| JoinStoreError::Query("join_request.channel invalid".to_owned()))?;
    let intent_hash = text_field(&object, "intent_hash").unwrap_or_default();
    Ok((
        intent_hash,
        JoinRequest {
            request_id: request,
            label: text_field(&object, "label").unwrap_or_default(),
            identity_key: text_field(&object, "identity_key").unwrap_or_default(),
            channel,
            requested_grants,
            binding_ref: text_field(&object, "binding_ref").unwrap_or_default(),
            state,
            principal: text_field(&object, "principal"),
            created_at: int_field(&object, "created_at").unwrap_or(0),
            expires_at: int_field(&object, "expires_at").unwrap_or(0),
            revision: int_field(&object, "revision").unwrap_or(0),
            decided_by: text_field(&object, "decided_by"),
            decided_at: int_field(&object, "decided_at"),
            decision_reason: text_field(&object, "decision_reason"),
        },
    ))
}

fn decode_receipt(object: Object) -> Result<StoredReceipt, JoinStoreError> {
    Ok(StoredReceipt {
        request: text_field(&object, "request")
            .ok_or_else(|| JoinStoreError::Query("join_receipt.request missing".to_owned()))?,
        principal: text_field(&object, "principal").unwrap_or_default(),
        intent_hash: text_field(&object, "intent_hash").unwrap_or_default(),
        actor: text_field(&object, "actor").unwrap_or_default(),
        revision: int_field(&object, "revision").unwrap_or(0),
        grants: int_field(&object, "grants").unwrap_or(0) as usize,
        outcome: text_field(&object, "outcome").unwrap_or_default(),
        effective_verified: bool_field(&object, "effective_verified").unwrap_or(false),
    })
}

/// Convenience for tests and callers that only need a repository over a fresh config.
pub async fn open_join_repository(
    config: StoreConfig,
) -> Result<SurrealJoinRepository, JoinStoreError> {
    let store = SurrealStore::connect(&config)
        .await
        .map_err(|error| JoinStoreError::Query(error.to_string()))?;
    let repository = SurrealJoinRepository::new(store);
    repository.migrate().await?;
    Ok(repository)
}

fn _schema_scope(_scope: &Scope, _value: &SurrealValue, _raw: &Value) {}
