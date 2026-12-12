use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;

use crate::state::AppState;

/// Response returned by `GET /health/live`.
#[derive(Serialize)]
pub struct LivenessResponse {
    pub alive: bool,
}

/// Response returned by `GET /api/v1/version`.
#[derive(Serialize)]
pub struct VersionResponse {
    pub service: &'static str,
    pub project: &'static str,
    pub version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datastore_mode: Option<String>,
    pub surrealdb_expected_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surrealdb_observed_version: Option<String>,
    /// Whether a caller credential is required (`require`) or merely honoured (`off`).
    /// Reported because the mode defaults to `off`: without this an operator cannot tell an
    /// enforced deployment from an unenforced one, which is the exact confusion that let the
    /// boundary be inert in production before it was wired.
    pub auth_mode: &'static str,
    /// Whether an identity service is actually attached. A `require` mode with no service is
    /// a configuration that looks enforced and does nothing, so the two facts are reported
    /// separately instead of one implying the other.
    pub identity_wired: bool,
    /// Highest native schema version this build writes and restores. Reported so an operator
    /// can compare it against an export's declared `schema_version` BEFORE attempting a
    /// restore: a restore refuses a newer export, and discovering that from a failed recovery
    /// rather than from `/api/v1/version` is a worse time to learn it.
    pub native_schema_version: i64,
}

/// Response returned by `GET /health/ready`.
#[derive(Serialize)]
pub struct ReadinessResponse {
    pub ready: bool,
    pub reason: String,
}

/// Small public-demo health response. It deliberately contains no endpoint,
/// storage, environment, or credential details.
#[derive(Serialize)]
pub struct PublicHealthResponse {
    pub product: &'static str,
    pub status: &'static str,
    pub mode: &'static str,
    pub version: &'static str,
    pub live_cognition: bool,
}

/// Liveness probe. Always returns 200 — reports that the process is alive.
pub async fn live() -> Json<LivenessResponse> {
    Json(LivenessResponse { alive: true })
}

/// Public-demo health. Provider availability is intentionally not inferred
/// from credentials here; the public build is replay-only.
pub async fn public_health(
    State(state): State<AppState>,
) -> (StatusCode, Json<PublicHealthResponse>) {
    let status = if state.is_ready() {
        "ready"
    } else {
        "starting"
    };
    (
        if state.is_ready() {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(PublicHealthResponse {
            product: "Lantern Warden",
            status,
            mode: "public-demo",
            version: env!("CARGO_PKG_VERSION"),
            live_cognition: false,
        }),
    )
}

/// Service version information.
pub async fn version(State(state): State<AppState>) -> Json<VersionResponse> {
    let identity = state
        .epistemic_service
        .as_ref()
        .and_then(|service| service.identity());
    Json(VersionResponse {
        service: "Lighting",
        project: "Lantern Keeper",
        version: env!("CARGO_PKG_VERSION"),
        datastore_mode: state.datastore_mode.clone(),
        surrealdb_expected_version: state.surrealdb_expected_version,
        surrealdb_observed_version: state.surrealdb_observed_version.clone(),
        auth_mode: identity.map_or("off", |service| service.mode().as_str()),
        identity_wired: identity.is_some(),
        native_schema_version: lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION,
    })
}

/// Readiness probe.
///
/// Returns 200 only after the service has connected to SurrealDB and applied /
/// verified its schema migration. Storage state is reported honestly.
pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<ReadinessResponse>) {
    if state.is_ready() {
        (
            StatusCode::OK,
            Json(ReadinessResponse {
                ready: true,
                reason: "durable Source storage is ready".to_owned(),
            }),
        )
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadinessResponse {
                ready: false,
                reason: "storage is not configured".to_owned(),
            }),
        )
    }
}
