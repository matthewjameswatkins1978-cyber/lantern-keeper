use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;

use crate::{
    epistemic_dto::{
        BeliefRequest, ClaimRequest, CorrectionRequest, LiveClaimRequest, MemoryItemRequest,
        MemoryItemSearchRequest,
    },
    epistemic_ops::EpistemicOperationError,
    state::AppState,
};

fn error_response(error: EpistemicOperationError) -> (StatusCode, Json<serde_json::Value>) {
    let status = match error {
        EpistemicOperationError::Invalid(_) => StatusCode::BAD_REQUEST,
        EpistemicOperationError::NotFound => StatusCode::NOT_FOUND,
        EpistemicOperationError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        EpistemicOperationError::RevisionConflict(_) => StatusCode::CONFLICT,
        EpistemicOperationError::IdempotencyConflict(_) => StatusCode::CONFLICT,
        EpistemicOperationError::Repository(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let api: crate::source_dto::ApiError = error.into();
    (
        status,
        Json(serde_json::json!({"code": api.code, "message": api.message})),
    )
}

pub async fn capture_claim(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<ClaimRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    // Caller identity, then scope, then the write — the same guard order as the
    // correction route, so a claim cannot be captured under a scope the caller was
    // never granted. In the legacy mode an unauthenticated caller is unaffected; a
    // presented credential is always checked.
    let identity = service.identity();
    let caller = match crate::identity::caller_from_headers(identity, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure.response(),
    };
    if let Err(failure) = crate::identity::authorize_scope(
        identity,
        &caller,
        &request.scope,
        lighting_core::identity::Access::Write,
    )
    .await
    {
        return failure.response();
    }
    match service.capture_claim(request).await {
        Ok(claim) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"claim": claim})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn capture_live_claim(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<LiveClaimRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    if let Err(failure) =
        crate::identity::guard_write(service.identity(), &headers, Some(&request.scope)).await
    {
        return failure.response();
    }
    match service.capture_live_claim(request).await {
        Ok(result) => (StatusCode::CREATED, Json(serde_json::json!(result))),
        Err(error) => error_response(error),
    }
}

pub async fn list_claims(
    State(state): State<AppState>,
    Query(query): Query<crate::epistemic_dto::ClaimListQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_claims(query.unmapped).await {
        Ok(claims) => (StatusCode::OK, Json(serde_json::json!({"claims": claims}))),
        Err(error) => error_response(error),
    }
}

pub async fn record_correction(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<CorrectionRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    // Caller identity first, then scope, then the write. In the legacy mode an
    // unauthenticated caller keeps working under the documented operator
    // principal; a presented credential is always honoured, so identity can
    // never make a request less checked than it was.
    let identity = service.identity();
    let caller = match crate::identity::caller_from_headers(identity, &headers).await {
        Ok(caller) => caller,
        Err(failure) => return failure.response(),
    };
    if let Err(failure) = crate::identity::authorize_scope(
        identity,
        &caller,
        &request.scope,
        lighting_core::identity::Access::Write,
    )
    .await
    {
        return failure.response();
    }
    match service
        .record_correction_as(request, &caller.principal)
        .await
    {
        Ok(result) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"correction": result})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn compile_context(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<crate::epistemic_dto::ContextCompileRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    // Reads are guarded too. Retrieval is where tenancy leaks, and a scoped context
    // compile that is not authorized is a cross-scope read dressed as a search.
    if let Err(failure) =
        crate::identity::guard_read(service.identity(), &headers, Some(&request.scope)).await
    {
        return failure.response();
    }
    // A scope-carrying request MUST go through the scoped compile. The unscoped path treats
    // scope as a relevance bonus and fetches every belief, memory item and claim, which is a
    // cross-scope content leak rather than a ranking nuance (Ember F-B6: a foreign belief
    // rendered in full inside another scope's pack). Empty scope keeps the legacy unscoped
    // behaviour, because there is no tenancy being asserted.
    let compiled = if request.scope.is_empty() {
        service.compile_context(request).await
    } else {
        service.compile_context_scoped(request).await
    };
    match compiled {
        Ok(pack) => (StatusCode::OK, Json(serde_json::json!({"context": pack}))),
        Err(error) => error_response(error),
    }
}

pub async fn reconcile_claim(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::ReconcileClaimRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.reconcile_claim(&id, request).await {
        Ok(result) => (StatusCode::OK, Json(serde_json::json!(result))),
        Err(error) => error_response(error),
    }
}

pub async fn create_belief(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<BeliefRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    // BeliefRequest carries a scope, so this is a scope-bearing write: the router gate
    // guarantees a credential, this guarantees the caller may write *that* scope.
    if let Err(failure) =
        crate::identity::guard_write(service.identity(), &headers, Some(&request.scope)).await
    {
        return failure.response();
    }
    match service.create_belief(request).await {
        Ok(belief) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"belief": belief})),
        ),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
pub struct BeliefListQuery {
    #[serde(default)]
    pub include_stale: bool,
}

pub async fn list_beliefs(
    State(state): State<AppState>,
    Query(query): Query<BeliefListQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_beliefs(query.include_stale).await {
        Ok(beliefs) => (
            StatusCode::OK,
            Json(serde_json::json!({"beliefs": beliefs})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn get_belief(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.get_belief(&id).await {
        Ok(belief) => (StatusCode::OK, Json(serde_json::json!({"belief": belief}))),
        Err(error) => error_response(error),
    }
}

pub async fn belief_history(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.belief_history(&id).await {
        Ok(revisions) => (
            StatusCode::OK,
            Json(serde_json::json!({"revisions": revisions})),
        ),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
pub struct BeliefSearchQuery {
    pub query: String,
    #[serde(default)]
    pub include_stale: bool,
}

pub async fn search_beliefs(
    State(state): State<AppState>,
    Query(query): Query<BeliefSearchQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service
        .search_beliefs(&query.query, query.include_stale)
        .await
    {
        Ok(beliefs) => (
            StatusCode::OK,
            Json(serde_json::json!({"beliefs": beliefs})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn explain_belief(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.explain_belief(&id).await {
        Ok(explanation) => (StatusCode::OK, Json(serde_json::json!(explanation))),
        Err(error) => error_response(error),
    }
}

pub async fn list_stale_beliefs(
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_stale_beliefs().await {
        Ok(beliefs) => (
            StatusCode::OK,
            Json(serde_json::json!({"beliefs": beliefs})),
        ),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
pub struct ForemanQueueQuery {
    #[serde(default = "default_foreman_limit")]
    pub limit: usize,
}

fn default_foreman_limit() -> usize {
    10
}

pub async fn foreman_queue(
    State(state): State<AppState>,
    Query(query): Query<ForemanQueueQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.foreman_queue(query.limit).await {
        Ok(proposals) => (
            StatusCode::OK,
            Json(serde_json::json!({"proposals": proposals})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn foreman_review(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::ForemanReviewRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.foreman_review(&id, request).await {
        Ok(proposal) => (
            StatusCode::OK,
            Json(serde_json::json!({"proposal": proposal})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn mark_belief_stale(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::StaleBeliefRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.mark_belief_stale(&id, request.reason).await {
        Ok(belief) => (StatusCode::OK, Json(serde_json::json!({"belief": belief}))),
        Err(error) => error_response(error),
    }
}

pub async fn remember_soft(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<MemoryItemRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    // An absent scope means the write is deliberately unbound; the caller is still
    // resolved, so `Require` mode cannot be bypassed by omitting the scope, but there
    // is no tenancy to authorize when there is no scope.
    if let Err(failure) =
        crate::identity::guard_write(service.identity(), &headers, request.scope.as_ref()).await
    {
        return failure.response();
    }
    match service.remember_soft(request).await {
        Ok(memory_item) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"memory_item": memory_item})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn search_soft(
    State(state): State<AppState>,
    Json(request): Json<MemoryItemSearchRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.search_soft(request).await {
        Ok(memory_items) => (
            StatusCode::OK,
            Json(serde_json::json!({"memory_items": memory_items})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn store_relation(
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::RelationRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.store_relation(request).await {
        Ok(relation) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"relation": relation})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn list_unresolved_relations(
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_unresolved_relations().await {
        Ok(relations) => (
            StatusCode::OK,
            Json(serde_json::json!({"relations": relations})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn create_predicate_definition(
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::PredicateDefinitionRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.create_predicate_definition(request).await {
        Ok(predicate) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"predicate": predicate})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn list_predicate_definitions(
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_predicate_definitions().await {
        Ok(predicates) => (
            StatusCode::OK,
            Json(serde_json::json!({"predicates": predicates})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn get_predicate_definition(
    Path(key): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.get_predicate_definition(&key).await {
        Ok(predicate) => (
            StatusCode::OK,
            Json(serde_json::json!({"predicate": predicate})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn create_dimension_definition(
    State(state): State<AppState>,
    Json(request): Json<crate::epistemic_dto::DimensionDefinitionRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.create_dimension_definition(request).await {
        Ok(dimension) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"dimension": dimension})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn list_dimension_definitions(
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.list_dimension_definitions().await {
        Ok(dimensions) => (
            StatusCode::OK,
            Json(serde_json::json!({"dimensions": dimensions})),
        ),
        Err(error) => error_response(error),
    }
}

pub async fn get_dimension_definition(
    Path(key): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(service) = state.epistemic_service else {
        return error_response(EpistemicOperationError::Unavailable);
    };
    match service.get_dimension_definition(&key).await {
        Ok(dimension) => (
            StatusCode::OK,
            Json(serde_json::json!({"dimension": dimension})),
        ),
        Err(error) => error_response(error),
    }
}
