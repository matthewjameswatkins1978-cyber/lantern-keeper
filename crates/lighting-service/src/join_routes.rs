//! Join admission routes (KNOCKKNOCK-001 draft.2 §5, native HTTP surface).
//!
//! Thin transport over the domain (`lighting_core::knockknock`) and the durable
//! join store. Every authority question is answered by
//! [`crate::join_facade::DecisionAuthority`] — handlers never re-implement the
//! checks. The actor recorded on a decision is ALWAYS the authenticated
//! transport principal; a body field naming an actor is refused (400), never
//! merged or validated-and-used.
//!
//! Refusals use the identity envelope (`{"error":{"code":..,"message":..}}`)
//! deliberately: these are authority refusals like the identity layer's, not
//! domain errors. The split from the flat domain envelope is the documented
//! F-B7 divergence; it is recorded here rather than silently extended.
//!
//! Join rows are ADMISSION state. Nothing here reads `join_request` for
//! authority; every authorization decision reads the provider's current grants.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use lighting_core::identity::{AccessPrincipal, PrincipalRole, ScopeGrant, credential_fingerprint};
use lighting_core::knockknock::{JoinRequest, VerifiedChannel, VerifiedRecipient, resume_verdict};
use lighting_core::{PrincipalId, Scope};
use lighting_store_surreal::knockknock_store::{JoinStoreError, MachineBinding};
use serde_json::{Map, Value};

use crate::identity::{AuthFailure, IdentityService, caller_from_headers};
use crate::join_facade::{DecisionAuthority, JoinRefusal, approve_machine_join};
use crate::state::AppState;

type ApiResult = (StatusCode, Json<Value>);

fn error(status: StatusCode, code: &str, message: &str) -> ApiResult {
    (
        status,
        Json(serde_json::json!({"error": {"code": code, "message": message}})),
    )
}

fn store_error(failure: JoinStoreError) -> ApiResult {
    match &failure {
        JoinStoreError::BindingUnverified => refusal_error(JoinRefusal::BindingUnverified),
        JoinStoreError::BindingConflict => error(
            StatusCode::CONFLICT,
            "join_binding_conflict",
            "proof or fingerprint already reserved",
        ),
        JoinStoreError::Domain(
            lighting_core::knockknock::KnockknockError::OutsideStewardCeiling { .. },
        ) => error(
            StatusCode::FORBIDDEN,
            "join_outside_ceiling",
            "approval exceeds the attested request",
        ),
        JoinStoreError::NotFound { request } => error(
            StatusCode::NOT_FOUND,
            "join_not_found",
            &format!("join {request} not found"),
        ),
        JoinStoreError::Conflict { expected, actual } => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": {
                "code": "join_revision_conflict",
                "message": format!("expected revision {expected}, live revision is {actual:?}"),
                "live_revision": actual,
            }})),
        ),
        JoinStoreError::IdempotencyConflict => error(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "idempotency key already used with a different intent",
        ),
        JoinStoreError::DuplicateIdentity { identity_key } => error(
            StatusCode::CONFLICT,
            "duplicate_identity",
            &format!("verified identity already has an open join or principal: {identity_key}"),
        ),
        JoinStoreError::Domain(lighting_core::knockknock::KnockknockError::NotPending {
            state,
        }) => error(
            StatusCode::CONFLICT,
            "join_not_pending",
            &format!("join is {}, not pending", state.as_str()),
        ),
        JoinStoreError::Domain(_) => error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            "invalid or expired join intent",
        ),
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "join_store_unavailable",
            "join store unavailable",
        ),
    }
}

fn refusal_error(refusal: JoinRefusal) -> ApiResult {
    let status = match refusal {
        JoinRefusal::TargetNotFound => StatusCode::NOT_FOUND,
        JoinRefusal::IdentityUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::FORBIDDEN,
    };
    error(status, refusal.code(), &refusal.message())
}

/// The caller, freshly loaded: authenticated principal + live grants + role.
/// Grants are read per request — caching them would break revocation's
/// "denies calls beginning after the acknowledged commit" rule.
struct LoadedCaller {
    principal: AccessPrincipal,
    grants: Vec<ScopeGrant>,
    identity: IdentityService,
}

async fn load_caller(state: &AppState, headers: &HeaderMap) -> Result<LoadedCaller, ApiResult> {
    let identity: Option<&IdentityService> = state
        .epistemic_service
        .as_ref()
        .and_then(|service| service.identity());
    let context = caller_from_headers(identity, headers)
        .await
        .map_err(|failure: AuthFailure| failure.response())?;
    if !context.authenticated {
        // Join administration is never anonymous, in any mode: the legacy
        // operator principal has no role record to load.
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "credential_required",
            "a bearer credential is required for join administration",
        ));
    }
    let Some(service) = identity else {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "identity_unavailable",
            "identity service is not wired",
        ));
    };
    let principal_id = PrincipalId::new(context.principal.clone()).map_err(|_| {
        error(
            StatusCode::UNAUTHORIZED,
            "credential_unknown",
            "caller principal is malformed",
        )
    })?;
    let principal = service
        .repository()
        .principal(&principal_id)
        .await
        .map_err(|_| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_unavailable",
                "identity store unavailable",
            )
        })?
        .ok_or_else(|| {
            error(
                StatusCode::UNAUTHORIZED,
                "credential_unknown",
                "caller principal not found",
            )
        })?;
    let grants = service
        .repository()
        .grants_for(&principal_id)
        .await
        .map_err(|_| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_unavailable",
                "identity store unavailable",
            )
        })?;
    Ok(LoadedCaller {
        principal,
        grants,
        identity: service.clone(),
    })
}

fn join_repo(
    state: &AppState,
) -> Result<&lighting_store_surreal::knockknock_store::SurrealJoinRepository, ApiResult> {
    state.join_repository.as_ref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "join_store_unavailable",
            "join store is not wired",
        )
    })
}

fn now_secs() -> i64 {
    Utc::now().timestamp()
}

/// Refuse actor-naming fields outright: the actor comes from transport.
/// (Decision recorded at integration: refuse rather than ignore — new routes
/// have no legacy clients sending these, and a loud refusal catches a caller
/// that believes it is naming an actor.)
fn reject_actor_fields(body: &Map<String, Value>) -> Result<(), ApiResult> {
    for forbidden in [
        "actor",
        "decided_by",
        "decidedBy",
        "principal_id",
        "delegated_by",
    ] {
        if body.contains_key(forbidden) {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "join_actor_forbidden",
                "actor is derived from the authenticated transport and must not be supplied",
            ));
        }
    }
    Ok(())
}

fn required_text(body: &Map<String, Value>, field: &str) -> Result<String, ApiResult> {
    body.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                &format!("field {field} is required and must be a non-blank string"),
            )
        })
}

fn parse_grants(value: Option<&Value>) -> Result<Vec<ScopeGrant>, ApiResult> {
    let Some(Value::Array(items)) = value else {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            "requested_grants must be an array",
        ));
    };
    let mut grants = Vec::new();
    for item in items {
        let object = item.as_object().ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "each grant must be an object",
            )
        })?;
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "scope" | "can_read" | "can_write"))
        {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "unknown grant field",
            ));
        }
        let scope_value = object.get("scope").ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "each grant needs a scope object",
            )
        })?;
        let scope_map = scope_value.as_object().ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "grant scope must be an object",
            )
        })?;
        let mut scope = Scope::new();
        for (key, value) in scope_map {
            let text = value.as_str().ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "join_request_invalid",
                    "scope values must be strings",
                )
            })?;
            scope.insert(key.clone(), text.to_owned());
        }
        let can_read = object
            .get("can_read")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "join_request_invalid",
                    "can_read must be a boolean",
                )
            })?;
        let can_write = object
            .get("can_write")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "join_request_invalid",
                    "can_write must be a boolean",
                )
            })?;
        grants.push(ScopeGrant::new(scope, can_read, can_write).map_err(|e| {
            error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                &format!("grant invalid: {e}"),
            )
        })?);
    }
    Ok(grants)
}

fn join_json(join: &JoinRequest) -> Value {
    serde_json::json!({
        "request_id": join.request_id,
        "label": join.label,
        "identity_key": join.identity_key,
        "channel": join.channel.as_str(),
        "state": join.state.as_str(),
        "principal": join.principal,
        "requested_grants": join.requested_grants.iter().map(|g| serde_json::json!({
            "scope": g.scope, "can_read": g.can_read, "can_write": g.can_write,
        })).collect::<Vec<_>>(),
        "binding_ref": join.binding_ref,
        "machine_proof_expires_at": join.machine_proof_expires_at,
        "created_at": join.created_at,
        "expires_at": join.expires_at,
        "revision": join.revision,
        "decided_by": join.decided_by,
        "decided_at": join.decided_at,
        "decision_reason": join.decision_reason,
        "effective_grants": join.effective_grants().iter().map(|g| serde_json::json!({
            "scope": g.scope, "can_read": g.can_read, "can_write": g.can_write,
        })).collect::<Vec<_>>(),
    })
}

/// Authenticate the opener and check scope before refusing unverified admission.
pub async fn open_join(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    let object = match body.as_object() {
        Some(object) => object.clone(),
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "body must be an object",
            );
        }
    };
    if let Err(failure) = reject_actor_fields(&object) {
        return failure;
    }
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    let requested = match parse_grants(object.get("requested_grants")) {
        Ok(grants) => grants,
        Err(failure) => return failure,
    };
    let allowed = if caller.principal.role == PrincipalRole::Enroller {
        authority.may_enrol(&requested)
    } else {
        authority.may_decide(&requested)
    };
    if let Err(refusal) = allowed {
        return refusal_error(refusal);
    }
    refusal_error(JoinRefusal::BindingUnverified)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineEnrollment {
    request_id: String,
    label: String,
    subject: String,
    proof_id: String,
    credential_fingerprint: String,
    proof_expires_at: i64,
    requested_grants: Value,
}

fn stable_machine_key(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

/// Machine-only ingress. The broker must obtain the stable subject from its host
/// and compute the fingerprint from the bearer it has already stored in its vault.
pub async fn enroll_machine_recipient(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<MachineEnrollment>,
) -> ApiResult {
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    if let Err(refusal) = authority.may_enrol(&[]) {
        return refusal_error(refusal);
    }
    let now = now_secs();
    if !stable_machine_key(&input.request_id)
        || !stable_machine_key(&input.subject)
        || !stable_machine_key(&input.proof_id)
        || input.label.trim().is_empty()
        || input.label.len() > 128
        || input.label.chars().any(char::is_control)
        || input.credential_fingerprint.len() != 64
        || !input
            .credential_fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || input.proof_expires_at > now + 600
    {
        return error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            "invalid machine enrollment intent",
        );
    }
    let mut requested = match parse_grants(Some(&input.requested_grants)) {
        Ok(grants) => grants,
        Err(failure) => return failure,
    };
    if requested.is_empty()
        || requested
            .iter()
            .any(|grant| grant.scope.is_empty() || (!grant.can_read && !grant.can_write))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            "enrollment requires nonempty exact grants",
        );
    }
    if let Err(refusal) = authority.may_enrol(&requested) {
        return refusal_error(refusal);
    }
    requested.sort_by(|a, b| a.scope.cmp(&b.scope));
    let issuer = caller.principal.id.to_string();
    let recipient =
        match VerifiedRecipient::new(&issuer, &input.subject, VerifiedChannel::EnrollerMachine) {
            Ok(recipient) => recipient,
            Err(_) => return refusal_error(JoinRefusal::BindingUnverified),
        };
    let request = match JoinRequest::open(
        &input.request_id,
        input.label.trim(),
        &recipient,
        requested,
        &input.proof_id,
        now,
    ) {
        Ok(request) => request,
        Err(failure) => return store_error(failure.into()),
    };
    let binding = MachineBinding {
        issuer,
        proof_id: input.proof_id,
        fingerprint: input.credential_fingerprint,
        expires_at: input.proof_expires_at,
    };
    let intent = serde_json::json!([
        request.request_id,
        request.identity_key,
        request.label,
        request.requested_grants,
        binding,
    ]);
    let intent_hash =
        credential_fingerprint(&intent.to_string()).expect("serialized intent is nonblank");
    let repo = match join_repo(&state) {
        Ok(repo) => repo,
        Err(failure) => return failure,
    };
    if let Err(failure) = repo.expire_due(now).await {
        return store_error(failure);
    }
    match repo.request(&request.request_id).await {
        Ok(None) => {
            if binding.expires_at <= now {
                return refusal_error(JoinRefusal::BindingUnverified);
            }
            match caller
                .identity
                .repository()
                .credential(&binding.fingerprint)
                .await
            {
                Ok(None) => {}
                Ok(Some(_)) => return store_error(JoinStoreError::BindingConflict),
                Err(_) => return refusal_error(JoinRefusal::IdentityUnavailable),
            }
        }
        Ok(Some(_)) => {}
        Err(failure) => return store_error(failure),
    }
    if let Err(failure) = repo
        .open_machine_at(&request, &intent_hash, &binding, now)
        .await
    {
        return store_error(failure);
    }
    match repo.request(&request.request_id).await {
        Ok(Some((_, stored))) => (
            StatusCode::OK,
            Json(serde_json::json!({"join": join_json(&stored)})),
        ),
        Ok(None) => refusal_error(JoinRefusal::IdentityUnavailable),
        Err(failure) => store_error(failure),
    }
}

pub async fn get_join(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> ApiResult {
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    let repo = match join_repo(&state) {
        Ok(repo) => repo,
        Err(failure) => return failure,
    };
    if let Err(e) = repo.expire_due(now_secs()).await {
        return store_error(e);
    }
    let stored = match repo.request(&request_id).await {
        Ok(Some(stored)) => stored.1,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "join_not_found",
                &format!("join {request_id} not found"),
            );
        }
        Err(e) => return store_error(e),
    };
    let is_subject = stored
        .principal
        .as_deref()
        .is_some_and(|principal| principal == caller.principal.id.as_str());
    if !is_subject || caller.principal.may_administer() {
        let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
        if let Err(refusal) = authority
            .may_access_join(caller.identity.repository(), &stored)
            .await
        {
            return refusal_error(refusal);
        }
    }
    let attempts: usize = query
        .get("attempts")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let verdict = resume_verdict(&stored, now_secs(), attempts);
    (
        StatusCode::OK,
        Json(serde_json::json!({"join": join_json(&stored), "resume": format!("{verdict:?}")})),
    )
}

pub async fn list_joins(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> ApiResult {
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    if !caller.principal.may_administer() {
        return refusal_error(JoinRefusal::NotAdministrator {
            role: caller.principal.role,
        });
    }
    let repo = match join_repo(&state) {
        Ok(repo) => repo,
        Err(failure) => return failure,
    };
    if let Err(e) = repo.expire_due(now_secs()).await {
        return store_error(e);
    }
    let limit: usize = query
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);
    let rows = match repo.list_requests(limit).await {
        Ok(rows) => rows,
        Err(failure) => return store_error(failure),
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    match authority
        .visible_joins(caller.identity.repository(), &rows)
        .await
    {
        Ok(rows) => (
            StatusCode::OK,
            Json(
                serde_json::json!({"joins": rows.into_iter().map(join_json).collect::<Vec<_>>() }),
            ),
        ),
        Err(refusal) => refusal_error(refusal),
    }
}

/// Decide a pending join. Actor is the authenticated caller; idempotency is
/// decided by the store receipt, with the client's key passed through verbatim.
pub async fn decide_join(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let object = match body.as_object() {
        Some(object) => object.clone(),
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "body must be an object",
            );
        }
    };
    if let Err(failure) = reject_actor_fields(&object) {
        return failure;
    }
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    if let Err(refusal) = authority.may_decide(&[]) {
        return refusal_error(refusal);
    }
    let repo = match join_repo(&state) {
        Ok(repo) => repo,
        Err(failure) => return failure,
    };
    if let Err(e) = repo.expire_due(now_secs()).await {
        return store_error(e);
    }
    let stored = match repo.request(&request_id).await {
        Ok(Some(stored)) => stored.1,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "join_not_found",
                &format!("join {request_id} not found"),
            );
        }
        Err(e) => return store_error(e),
    };
    if let Err(refusal) = authority
        .may_access_join(caller.identity.repository(), &stored)
        .await
    {
        return refusal_error(refusal);
    }
    let expected_revision = match object.get("expected_revision").and_then(Value::as_i64) {
        Some(revision) => revision,
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "expected_revision is required",
            );
        }
    };
    let decision_kind = match required_text(&object, "decision") {
        Ok(kind) => kind,
        Err(failure) => return failure,
    };
    let actor = caller.principal.id.to_string();

    match decision_kind.as_str() {
        "approve" => {
            let grants = match object.get("grants") {
                Some(value) => match parse_grants(Some(value)) {
                    Ok(grants) => grants,
                    Err(failure) => return failure,
                },
                None => stored.requested_grants.clone(),
            };
            if let Err(refusal) = authority.may_decide(&grants) {
                return refusal_error(refusal);
            }
            if object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "decision" | "expected_revision" | "idempotency_key" | "grants"
                )
            }) {
                return error(
                    StatusCode::BAD_REQUEST,
                    "join_request_invalid",
                    "unknown approval field",
                );
            }
            let key = match required_text(&object, "idempotency_key") {
                Ok(key) => key,
                Err(failure) => return failure,
            };
            match approve_machine_join(
                caller.identity.repository(),
                repo,
                &stored,
                expected_revision,
                &key,
                &actor,
                grants,
            )
            .await
            {
                Ok(receipt) => (StatusCode::OK, Json(receipt)),
                Err(failure) => store_error(failure),
            }
        }
        "deny" => {
            let reason = match required_text(&object, "reason") {
                Ok(reason) => reason,
                Err(failure) => return failure,
            };
            match repo
                .deny(&request_id, expected_revision, &actor, &reason, now_secs())
                .await
            {
                Ok(outcome) => (
                    StatusCode::OK,
                    Json(
                        serde_json::json!({"join_id": request_id, "outcome": format!("{outcome:?}")}),
                    ),
                ),
                Err(e) => store_error(e),
            }
        }
        other => error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            &format!("decision must be approve or deny, got {other}"),
        ),
    }
}

/// Change a principal's role. Owner only (DecisionAuthority::may_change_role).
pub async fn change_role(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(principal_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let object = match body.as_object() {
        Some(object) => object.clone(),
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "body must be an object",
            );
        }
    };
    if let Err(failure) = reject_actor_fields(&object) {
        return failure;
    }
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    if let Err(refusal) = authority.may_change_role() {
        return refusal_error(refusal);
    }
    let role_text = match required_text(&object, "role") {
        Ok(role) => role,
        Err(failure) => return failure,
    };
    let new_role = match PrincipalRole::parse(&role_text) {
        Some(role) => role,
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_role_unrecognised",
                &format!(
                    "role {role_text:?} is not recognised (owner|steward|ordinary|enroller|broker)"
                ),
            );
        }
    };
    let expected_revision = match object.get("expected_revision").and_then(Value::as_u64) {
        Some(revision) => revision,
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "expected_revision is required",
            );
        }
    };
    let Some(identity) = state.epistemic_service.as_ref().and_then(|s| s.identity()) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "identity_unavailable",
            "identity service is not wired",
        );
    };
    let target_id = match PrincipalId::new(principal_id.clone()) {
        Ok(id) => id,
        Err(_) => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "principal id malformed",
            );
        }
    };
    // Existence read only (404 for unknown ids). The revision guard is the
    // store's single guarded UPDATE — no read-then-compare in the handler:
    // a compare before an unguarded upsert loses concurrent increments.
    match identity.repository().principal(&target_id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "join_principal_not_found",
                &format!("principal {principal_id} not found"),
            );
        }
        Err(_) => {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_unavailable",
                "identity store unavailable",
            );
        }
    }
    match identity
        .repository()
        .set_role_with_revision(&target_id, new_role, expected_revision)
        .await
    {
        Ok(Some(revision)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "principal": target_id.to_string(),
                "role": new_role.as_str(),
                "revision": revision,
            })),
        ),
        Ok(None) => {
            // Nothing was written; reread for the live revision (or 404 if
            // the principal vanished between the existence read and now).
            match identity.repository().principal(&target_id).await {
                Ok(Some(live)) => (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error": {
                        "code": "join_revision_conflict",
                        "message": format!("expected revision {expected_revision}, live revision is {}", live.revision),
                        "live_revision": live.revision,
                    }})),
                ),
                Ok(None) => error(
                    StatusCode::NOT_FOUND,
                    "join_principal_not_found",
                    &format!("principal {principal_id} not found"),
                ),
                Err(_) => error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "identity_unavailable",
                    "identity store unavailable",
                ),
            }
        }
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "identity_unavailable",
            "identity store unavailable",
        ),
    }
}

/// Revoke one individual bearer credential belonging to `principal_id`.
/// Owner or steward only (`DecisionAuthority::role().may_administer()`);
/// only an owner may revoke an owner's credential. Accepts only the SHA-256
/// `token_sha256` digest, never a raw bearer token.
pub async fn revoke_credential(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(principal_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let object = match body.as_object() {
        Some(object) => object.clone(),
        None => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "body must be an object",
            );
        }
    };
    if let Err(failure) = reject_actor_fields(&object) {
        return failure;
    }
    let caller = match load_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure,
    };
    if !caller.principal.may_administer() {
        return refusal_error(JoinRefusal::NotAdministrator {
            role: caller.principal.role,
        });
    }
    let token_sha256 = match required_text(&object, "token_sha256") {
        Ok(digest) => digest,
        Err(failure) => return failure,
    };
    if token_sha256.len() != 64
        || !token_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return error(
            StatusCode::BAD_REQUEST,
            "join_request_invalid",
            "token_sha256 must be 64 lowercase hex characters (never a raw bearer)",
        );
    }
    let Some(identity) = state.epistemic_service.as_ref().and_then(|s| s.identity()) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "identity_unavailable",
            "identity service is not wired",
        );
    };
    let target_id = match PrincipalId::new(principal_id.clone()) {
        Ok(id) => id,
        Err(_) => {
            return error(
                StatusCode::BAD_REQUEST,
                "join_request_invalid",
                "principal id malformed",
            );
        }
    };
    let authority = DecisionAuthority::new(&caller.principal, &caller.grants);
    if let Err(refusal) = authority
        .manage_target(identity.repository(), &target_id)
        .await
    {
        return refusal_error(refusal);
    }
    let credential = match identity.repository().credential(&token_sha256).await {
        Ok(Some(cred)) if cred.principal == target_id => cred,
        Ok(Some(_)) | Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "credential_not_found",
                "credential not found for principal",
            );
        }
        Err(_) => {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_unavailable",
                "identity store unavailable",
            );
        }
    };
    let _ = credential;
    match identity.repository().revoke_credential(&token_sha256).await {
        Ok(revoked) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "principal": target_id.to_string(),
                "token_sha256": token_sha256,
                "revoked": revoked,
                "already_revoked": !revoked,
            })),
        ),
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "identity_unavailable",
            "identity store unavailable",
        ),
    }
}

// Keep BTreeSet referenced for the allowed-field documentation above.
#[allow(dead_code)]
fn _allowed_fields() -> BTreeSet<&'static str> {
    [
        "request_id",
        "label",
        "issuer",
        "subject",
        "binding_ref",
        "requested_grants",
        "decision",
        "grants",
        "reason",
        "expected_revision",
        "idempotency_key",
        "binding_digest",
        "role",
        "token_sha256",
    ]
    .into_iter()
    .collect()
}
