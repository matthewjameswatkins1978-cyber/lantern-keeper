//! Route-level identity enforcement, on the wire rather than at the service seam.
//!
//! The library tests prove the boundary decides correctly; this proves the *route*
//! actually asks it. Two write routes are covered — correction and claim capture —
//! because a guard that exists on one route and not its neighbour is worse than no
//! guard at all: it looks protected.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use chrono::Utc;
use lighting_core::identity::{
    AccessPrincipal, Credential, CredentialState, PrincipalState, ScopeGrant,
    credential_fingerprint,
};
use lighting_core::{PrincipalId, Scope};
use lighting_service::epistemic_ops::EpistemicService;
use lighting_service::{AppState, build_router, identity::IdentityMode};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealMemoryRepository,
    SurrealStore,
};
use tower::ServiceExt;
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-route-identity-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "route_identity".to_owned();
    config.database = "routes".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn lantern() -> Scope {
    scope(&[("workshop", "lantern")])
}

fn other() -> Scope {
    scope(&[("workshop", "other")])
}

struct Harness {
    app: axum::Router,
    _path: PathBuf,
}

async fn harness(label: &str, mode: IdentityMode) -> Result<Harness, Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;

    let identity_repo = SurrealIdentityRepository::new(store.clone());
    identity_repo.migrate().await?;

    // One principal, granted the lantern scope for reading and writing.
    let principal = PrincipalId::new("alice")?;
    identity_repo
        .upsert_principal(&AccessPrincipal {
            role: lighting_core::identity::PrincipalRole::Ordinary,
            id: principal.clone(),
            state: PrincipalState::Active,
            revision: 1,
            updated_at: Utc::now(),
        })
        .await?;
    identity_repo
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint("synthetic-alice-secret")?,
            principal: principal.clone(),
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;
    identity_repo
        .set_grant(&principal, &ScopeGrant::new(lantern(), true, true)?)
        .await?;

    // One identity service shared by both write lanes, so the harness cannot accidentally
    // test a lane that was wired differently from production.
    let identity_service = lighting_service::identity::IdentityService::new(identity_repo, mode);

    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    let memory = lighting_service::memory_ops::MemoryService::new(Arc::new(
        SurrealMemoryRepository::new(store.clone()),
    ))
    .with_identity(identity_service.clone());

    let epistemic = EpistemicService::new(Arc::new(SurrealEpistemicRepository::new(store)))
        .with_identity(identity_service);

    let mut state = AppState::new_unready();
    state.epistemic_service = Some(epistemic);
    state.memory_service = Some(memory);
    state.mark_ready();

    Ok(Harness {
        app: build_router(state),
        _path: path,
    })
}

fn claim_body(scope: &Scope) -> String {
    serde_json::json!({
        "subject_key": "unit-a",
        "value": "green",
        "predicate_key": "status",
        "scope": scope,
        "originator_actor_id": "agent:tester",
        "speaker_actor_id": "agent:tester"
    })
    .to_string()
}

async fn post_claim(
    harness: &Harness,
    body: String,
    authorization: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/claims")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    let response = harness
        .app
        .clone()
        .oneshot(builder.body(Body::from(body)).expect("request"))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn code(body: &serde_json::Value) -> &str {
    body.get("error")
        .and_then(|error| error.get("code"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
}

#[tokio::test]
async fn require_mode_refuses_a_claim_without_a_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("require-anon", IdentityMode::Require).await?;
    let (status, body) = post_claim(&harness, claim_body(&lantern()), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_required");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn require_mode_refuses_a_claim_for_an_ungranted_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("require-wrong-scope", IdentityMode::Require).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn require_mode_admits_a_claim_on_a_granted_scope() -> Result<(), Box<dyn std::error::Error>>
{
    let harness = harness("require-allowed", IdentityMode::Require).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&lantern()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "a granted scope must pass the identity guard, got {} body: {body}",
        status.as_u16()
    );
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn off_mode_still_refuses_a_bad_credential_on_a_write_route()
-> Result<(), Box<dyn std::error::Error>> {
    // The legacy default must not become a bypass: presenting a credential that is
    // not valid is refused even when enforcement is off, otherwise "off" would mean
    // "any credential is fake-accepted", which is worse than no credential at all.
    let harness = harness("off-bad-credential", IdentityMode::Off).await?;
    let (status, body) = post_claim(
        &harness,
        claim_body(&lantern()),
        Some("Bearer not-a-real-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_unknown");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

fn live_claim_body(scope: &Scope) -> String {
    serde_json::json!({
        "evidence_text": "unit-a status is green",
        "content": "green",
        "subject_key": "unit-a",
        "predicate_key": "status",
        "scope": scope
    })
    .to_string()
}

fn memory_item_body(scope: &Scope) -> String {
    serde_json::json!({
        "kind": "lesson",
        "content": "verify the restore, not the backup",
        "scope": scope
    })
    .to_string()
}

async fn post(
    harness: &Harness,
    uri: &str,
    body: String,
    authorization: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    let response = harness
        .app
        .clone()
        .oneshot(builder.body(Body::from(body)).expect("request"))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn correction_body(scope: &Scope) -> String {
    serde_json::json!({
        "correction_text": "unit-a status is actually green",
        "replacement_value": "green",
        "scope": scope
    })
    .to_string()
}

#[tokio::test]
async fn every_scope_bearing_write_route_requires_a_credential()
-> Result<(), Box<dyn std::error::Error>> {
    // The guard must be on every scope-bearing write route, not just the ones that were
    // convenient. A route that looks protected and is not is the failure this catches,
    // and the corrections route was guarded-but-unswept until this list included it.
    let harness = harness("all-writes", IdentityMode::Require).await?;

    for (uri, body) in [
        ("/api/v1/claims", claim_body(&lantern())),
        ("/api/v1/claims/live", live_claim_body(&lantern())),
        ("/api/v1/memory-items", memory_item_body(&lantern())),
        ("/api/v1/corrections", correction_body(&lantern())),
    ] {
        let (status, response) = post(&harness, uri, body, None).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{uri} must require a credential in Require mode; body: {response}"
        );
        assert_eq!(code(&response), "credential_required", "{uri}");
    }

    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn a_correction_for_an_ungranted_scope_is_forbidden() -> Result<(), Box<dyn std::error::Error>>
{
    let harness = harness("correction-wrong-scope", IdentityMode::Require).await?;
    let (status, body) = post(
        &harness,
        "/api/v1/corrections",
        correction_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn a_soft_memory_write_for_an_ungranted_scope_is_forbidden()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("soft-wrong-scope", IdentityMode::Require).await?;
    let (status, body) = post(
        &harness,
        "/api/v1/memory-items",
        memory_item_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn a_soft_memory_write_on_a_granted_scope_passes_the_guard()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("soft-allowed", IdentityMode::Require).await?;
    let (status, body) = post(
        &harness,
        "/api/v1/memory-items",
        memory_item_body(&lantern()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "a granted scope must pass, got {} body: {body}",
        status.as_u16()
    );
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

fn context_body(scope: &Scope) -> String {
    serde_json::json!({
        "query": "status of unit-a",
        "scope": scope
    })
    .to_string()
}

#[tokio::test]
async fn the_scoped_context_read_is_guarded_like_a_write_route()
-> Result<(), Box<dyn std::error::Error>> {
    // Retrieval is where tenancy leaks. A scoped context compile that is not
    // authorized is a cross-scope read dressed as a search, so it gets the same guard
    // as the write routes — with Read access rather than Write.
    let harness = harness("context-guard", IdentityMode::Require).await?;

    let (status, body) = post(
        &harness,
        "/api/v1/epistemic/context",
        context_body(&lantern()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_required");

    let (status, body) = post(
        &harness,
        "/api/v1/epistemic/context",
        context_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");

    let (status, body) = post(
        &harness,
        "/api/v1/epistemic/context",
        context_body(&lantern()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "a granted scope must pass the read guard, got {} body: {body}",
        status.as_u16()
    );

    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

fn remember_body() -> String {
    serde_json::json!({"content": "a remembered fact", "kind": "fact"}).to_string()
}

#[tokio::test]
async fn every_memory_lane_route_requires_a_credential() -> Result<(), Box<dyn std::error::Error>> {
    // The memory lane carries no scope — only project_id — so its guard is
    // authentication without tenancy. Untested guards are the ones that turn out not to
    // be wired, which is exactly what happened to the epistemic routes in production.
    let harness = harness("memory-lane", IdentityMode::Require).await?;

    for (uri, body) in [
        ("/api/v1/memories", remember_body()),
        ("/api/v1/memories/recall", "{}".to_owned()),
        ("/api/v1/memories/context", "{}".to_owned()),
        ("/api/v1/memories/memory-1/supersede", "{}".to_owned()),
    ] {
        let (status, response) = post(&harness, uri, body, None).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{uri} must require a credential in Require mode; body: {response}"
        );
        assert_eq!(code(&response), "credential_required", "{uri}");
    }

    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn a_memory_write_passes_the_guard_with_a_live_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("memory-allowed", IdentityMode::Require).await?;
    let (status, body) = post(
        &harness,
        "/api/v1/memories",
        remember_body(),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn off_mode_keeps_the_memory_lane_permissive() -> Result<(), Box<dyn std::error::Error>> {
    // The legacy default must stay byte-for-byte the old behaviour for anonymous
    // callers, or flipping nothing would still break every existing client.
    let harness = harness("memory-legacy", IdentityMode::Off).await?;
    let (status, body) = post(&harness, "/api/v1/memories", remember_body(), None).await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn the_router_gate_covers_a_route_with_no_guard_of_its_own()
-> Result<(), Box<dyn std::error::Error>> {
    // /api/v1/ledger/events has no per-handler guard and its service has no identity
    // wiring. The point of the router gate is that such a route is still covered —
    // and the body here is deliberately invalid, so a 401 also proves the gate runs
    // BEFORE request deserialization rather than after it.
    let harness = harness("gate-ledger", IdentityMode::Require).await?;
    let (status, body) = post(&harness, "/api/v1/ledger/events", "{}".to_owned(), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_required");

    // A read is not blocked by the mutation gate.
    let read = Request::builder()
        .method("GET")
        .uri("/api/v1/beliefs")
        .body(Body::empty())
        .expect("request");
    let response = harness
        .app
        .clone()
        .oneshot(read)
        .await
        .expect("router response");
    assert_ne!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the gate must not block reads"
    );

    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}

#[tokio::test]
async fn the_version_endpoint_reports_whether_enforcement_is_actually_on()
-> Result<(), Box<dyn std::error::Error>> {
    // The mode defaults to `off`, so without this an operator cannot tell an enforced
    // deployment from an unenforced one — the confusion that let the boundary be inert in
    // production before it was wired. Mode and wiring are reported separately because a
    // `require` mode with no service looks enforced and does nothing.
    for (mode, expected) in [
        (IdentityMode::Require, "require"),
        (IdentityMode::Off, "off"),
    ] {
        let harness = harness("version-mode", mode).await?;
        let response = harness
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/version")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router response");
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let body: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["auth_mode"].as_str(), Some(expected), "body: {body}");
        assert_eq!(
            body["identity_wired"].as_bool(),
            Some(true),
            "the harness wires identity, so the endpoint must say so: {body}"
        );
        assert_eq!(
            body["native_schema_version"].as_i64(),
            Some(lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION),
            "the endpoint must report the schema version a restore would enforce: {body}"
        );
        let _ = std::fs::remove_dir_all(harness._path);
    }
    Ok(())
}

fn belief_body(scope: &Scope) -> String {
    serde_json::json!({
        "holder_key": "holder-a",
        "subject_key": "unit-a",
        "predicate_key": "status",
        "current_value": "green",
        "scope": scope
    })
    .to_string()
}

#[tokio::test]
async fn a_belief_write_for_an_ungranted_scope_is_forbidden()
-> Result<(), Box<dyn std::error::Error>> {
    // BeliefRequest carries a scope, so credential-only gating is not enough: a caller
    // granted scope A must not write a belief into scope B. This was the last
    // scope-bearing write route still relying on the router gate alone.
    let harness = harness("belief-scope", IdentityMode::Require).await?;

    let (status, body) = post(
        &harness,
        "/api/v1/beliefs",
        belief_body(&other()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");

    let (status, body) = post(
        &harness,
        "/api/v1/beliefs",
        belief_body(&lantern()),
        Some("Bearer synthetic-alice-secret"),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "a granted scope must pass, got {} body: {body}",
        status.as_u16()
    );

    let _ = std::fs::remove_dir_all(harness._path);
    Ok(())
}
