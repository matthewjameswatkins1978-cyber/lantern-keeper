//! LK-R2-E stage-2 route probes for the join facade, written against
//! DeepSeek's constraints (DecisionAuthority only, transport actor, store
//! replay). Gate 2/3-route/4 proofs live here.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use chrono::Utc;
use lighting_core::identity::{
    AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState, ScopeGrant,
    credential_fingerprint,
};
use lighting_core::knockknock::{JoinRequest, VerifiedChannel, VerifiedRecipient};
use lighting_core::{PrincipalId, Scope};
use lighting_service::epistemic_ops::EpistemicService;
use lighting_service::{AppState, build_router, identity::IdentityMode};
use lighting_store_surreal::knockknock_store::SurrealJoinRepository;
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-joinroutes-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ember_join".to_owned();
    config.database = "routes".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn lantern() -> Scope {
    Scope::from([("workshop".to_owned(), "lantern".to_owned())])
}

struct Harness {
    app: axum::Router,
    identity: SurrealIdentityRepository,
    joins: SurrealJoinRepository,
    _path: PathBuf,
}

struct Spec {
    name: &'static str,
    secret: &'static str,
    role: PrincipalRole,
}

const SPECS: &[Spec] = &[
    Spec {
        name: "owner",
        secret: "join-owner-secret",
        role: PrincipalRole::Owner,
    },
    Spec {
        name: "steward",
        secret: "join-steward-secret",
        role: PrincipalRole::Steward,
    },
    Spec {
        name: "steward-ro",
        secret: "join-steward-ro-secret",
        role: PrincipalRole::Steward,
    },
    Spec {
        name: "ordinary",
        secret: "join-ordinary-secret",
        role: PrincipalRole::Ordinary,
    },
    Spec {
        name: "enroller",
        secret: "join-enroller-secret",
        role: PrincipalRole::Enroller,
    },
];

async fn harness(label: &str) -> Result<Harness, Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;

    let identity = SurrealIdentityRepository::new(store.clone());
    identity.migrate().await?;
    for spec in SPECS {
        let principal = PrincipalId::new(spec.name)?;
        identity
            .upsert_principal(&AccessPrincipal::new(
                principal.clone(),
                PrincipalState::Active,
                spec.role,
            ))
            .await?;
        identity
            .bind_credential(&Credential {
                token_sha256: credential_fingerprint(spec.secret)?,
                principal: principal.clone(),
                state: CredentialState::Active,
                created_at: Utc::now(),
                revoked_at: None,
            })
            .await?;
        let grant = if spec.name == "steward-ro" {
            (lantern(), true, false)
        } else {
            (lantern(), true, true)
        };
        identity
            .set_grant(&principal, &ScopeGrant::new(grant.0, grant.1, grant.2)?)
            .await?;
    }
    let join_repository = SurrealJoinRepository::new(store.clone());
    join_repository.migrate().await?;

    let identity_service =
        lighting_service::identity::IdentityService::new(identity.clone(), IdentityMode::Require);
    let memory = lighting_service::memory_ops::MemoryService::new(Arc::new(
        SurrealMemoryRepository::new(store.clone()),
    ))
    .with_identity(identity_service.clone());
    let epistemic = EpistemicService::new_with_evidence(
        Arc::new(SurrealEpistemicRepository::new(store.clone())),
        Arc::new(SurrealSourceRepository::new(store.clone())),
        Arc::new(SurrealMemoryPathRepository::new(store.clone())),
    )
    .with_identity(identity_service);

    let mut state = AppState::new_unready();
    state.epistemic_service = Some(epistemic);
    state.memory_service = Some(memory);
    state.join_repository = Some(join_repository.clone());
    state.mark_ready();

    Ok(Harness {
        app: build_router(state),
        identity,
        joins: join_repository,
        _path: path,
    })
}

async fn call(
    harness: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
    authorization: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header"),
        );
    }
    let payload = body
        .map(|v| v.to_string())
        .unwrap_or_else(|| "{}".to_owned());
    let response = harness
        .app
        .clone()
        .oneshot(builder.body(Body::from(payload)).expect("request"))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn bearer(secret: &str) -> String {
    format!("Bearer {secret}")
}

fn code(body: &Value) -> &str {
    body.get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .or_else(|| body.get("code").and_then(Value::as_str))
        .unwrap_or("")
}

fn open_body(request_id: &str, subject: &str) -> Value {
    serde_json::json!({
        "request_id": request_id,
        "label": "Muse",
        "issuer": "host:issuer",
        "subject": subject,
        "binding_ref": "vault:binding-1",
        "requested_grants": [{"scope": lantern(), "can_read": true, "can_write": true}],
    })
}

fn digest(secret: &str) -> String {
    credential_fingerprint(secret).expect("digest")
}

async fn seed_join(
    harness: &Harness,
    id: &str,
    subject: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let recipient = VerifiedRecipient::new("fixture", subject, VerifiedChannel::StewardInvitation)
        .expect("fixture recipient");
    let join = JoinRequest::open(
        id,
        subject,
        &recipient,
        vec![ScopeGrant::new(lantern(), true, true)?],
        "fixture-binding",
        Utc::now().timestamp(),
    )
    .expect("fixture join");
    harness.joins.open(&join, id).await?;
    Ok(())
}

#[tokio::test]
async fn j1_ordinary_cannot_decide_and_unverified_binding_cannot_provision()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("negatives").await?;

    // Caller assertions do not verify a recipient.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins",
        Some(open_body("req-j1", "agent:muse")),
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "open: {body}");
    assert_eq!(code(&body), "join_binding_unverified");
    assert!(harness.joins.request("req-j1").await?.is_none());
    seed_join(&harness, "req-j1", "agent:muse").await?;

    // Ordinary holding RW on the same scope attempts to decide: refusal.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j1/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j1-ord",
            "binding_digest": digest("bearer-muse-1"),
        })),
        Some(&bearer("join-ordinary-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "ordinary decide: {body}");
    assert_eq!(code(&body), "join_not_administrator");

    // Enroller also cannot decide.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j1/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j1-enr",
            "binding_digest": digest("bearer-muse-1"),
        })),
        Some(&bearer("join-enroller-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "enroller decide: {body}");
    assert_eq!(code(&body), "join_not_administrator");

    // A well-formed digest cannot establish proof, even for a steward.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j1/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j1-stew",
            "binding_digest": digest("bearer-muse-1"),
        })),
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "steward approve: {body}");
    assert_eq!(code(&body), "join_binding_unverified");
    assert!(
        harness
            .identity
            .authenticate("bearer-muse-1")
            .await
            .is_err()
    );
    assert_eq!(
        harness.joins.request("req-j1").await?.unwrap().1.revision,
        0
    );

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

#[tokio::test]
async fn j2_ceiling_and_forged_actor_refusals() -> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("ceiling").await?;
    seed_join(&harness, "req-j2", "agent:beyond").await?;

    // Read-only steward approving a write grant: outside ceiling.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j2/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j2-ro",
            "binding_digest": digest("bearer-beyond-1"),
            "grants": [{"scope": {"workshop": "lantern"}, "can_read": true, "can_write": false}],
        })),
        Some(&bearer("join-steward-ro-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "ceiling: {body}");
    assert_eq!(code(&body), "join_target_outside_authority");
    let (status, body) = call(
        &harness,
        "GET",
        "/api/v1/joins",
        None,
        Some(&bearer("join-steward-ro-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["joins"], serde_json::json!([]));

    for (target, credential, steward) in [
        ("ordinary", "join-ordinary-secret", "join-steward-ro-secret"),
        (
            "steward-ro",
            "join-steward-ro-secret",
            "join-steward-secret",
        ),
    ] {
        let (status, body) = call(
            &harness,
            "POST",
            &format!("/api/v1/principals/{target}/credentials/revoke"),
            Some(serde_json::json!({"token_sha256": digest(credential)})),
            Some(&bearer(steward)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(code(&body), "join_target_outside_authority");
        assert!(harness.identity.authenticate(credential).await.is_ok());
    }

    // Forged actor field: refused outright, nothing decided.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j2/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j2-forge",
            "binding_digest": digest("bearer-beyond-1"),
            "actor": "principal:owner",
        })),
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "forged actor: {body}");
    assert_eq!(code(&body), "join_actor_forbidden");

    // Join still pending at revision 0 after both refusals.
    let (status, body) = call(
        &harness,
        "GET",
        "/api/v1/joins/req-j2",
        None,
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "status: {body}");
    assert_eq!(body["join"]["state"], "pending");
    assert_eq!(body["join"]["revision"], 0);

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

#[tokio::test]
async fn j3_rotation_preserves_steward_rights_and_role_change_is_owner_only()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("rotation").await?;
    seed_join(&harness, "req-j3", "agent:rot").await?;

    // Rotate the steward credential: retire old digest, bind new one.
    let old_fp = credential_fingerprint("join-steward-secret")?;
    assert!(harness.identity.revoke_credential(&old_fp).await?);
    harness
        .identity
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint("join-steward-secret-rotated")?,
            principal: PrincipalId::new("steward")?,
            state: CredentialState::Active,
            created_at: Utc::now(),
            revoked_at: None,
        })
        .await?;

    // Same principal, new credential: decide rights preserved (gate 2).
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j3/decide",
        Some(serde_json::json!({
            "decision": "deny",
            "expected_revision": 0,
            "reason": "fixture denial after rotation",
        })),
        Some(&bearer("join-steward-secret-rotated")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rotated steward decides: {body}");

    // The retired credential decides nothing.
    let (status, body) = call(
        &harness,
        "GET",
        "/api/v1/joins/req-j3",
        None,
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "retired credential: {body}"
    );

    // Steward cannot change roles, even its own.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/principals/steward/role",
        Some(serde_json::json!({"role": "owner", "expected_revision": 0})),
        Some(&bearer("join-steward-secret-rotated")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "steward role change: {body}");
    assert_eq!(code(&body), "join_owner_only");

    // Owner can, and revision CAS is enforced.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/principals/steward/role",
        Some(serde_json::json!({"role": "ordinary", "expected_revision": 99})),
        Some(&bearer("join-owner-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "stale revision: {body}");
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/principals/steward/role",
        Some(serde_json::json!({"role": "ordinary", "expected_revision": 0})),
        Some(&bearer("join-owner-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner role change: {body}");
    assert_eq!(body["role"], "ordinary");

    // Demoted steward can no longer decide (fresh grants/role read per request).
    seed_join(&harness, "req-j3b", "agent:rot2").await?;
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j3b/decide",
        Some(serde_json::json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "j3-demoted",
            "binding_digest": digest("bearer-rot-2"),
        })),
        Some(&bearer("join-steward-secret-rotated")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "demoted decide: {body}");
    assert_eq!(code(&body), "join_not_administrator");

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

#[tokio::test]
async fn j4_enroller_needs_verified_binding_and_denied_slot_releases()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("enroller").await?;

    // Enroller authority still requires independent verification.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins",
        Some(open_body("req-j4", "agent:enrolled")),
        Some(&bearer("join-enroller-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "enroller open: {body}");
    assert_eq!(code(&body), "join_binding_unverified");
    seed_join(&harness, "req-j4", "agent:enrolled").await?;

    // Steward denies; the identity slot releases for a fresh knock.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/joins/req-j4/decide",
        Some(serde_json::json!({
            "decision": "deny",
            "reason": "not this time",
            "expected_revision": 0,
        })),
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "deny: {body}");

    seed_join(&harness, "req-j4b", "agent:enrolled").await?;

    // Unknown join id is a clean 404.
    let (status, body) = call(
        &harness,
        "GET",
        "/api/v1/joins/nope",
        None,
        Some(&bearer("join-steward-secret")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown join: {body}");
    assert_eq!(code(&body), "join_not_found");

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}
