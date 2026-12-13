//! LK-EMBER-001 Mission B — independent behavioural qualification of the
//! native identity boundary (DeepSeek lk/deepseek-infra-001, base f7c82117).
//!
//! Written independently of `native_identity_routes.rs`: different principals
//! (alice/bob rw-lantern, dave read-only, erin no-grant, frank other-scope),
//! different cases (revocation mid-session, principal-partitioned idempotency,
//! router-gate sweep with deliberately invalid bodies, Off-mode credential
//! handling, and A1b indirect reachability through the scoped context compile).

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
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use tower::ServiceExt;
use uuid::Uuid;

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-ember-behaviour-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ember_behaviour".to_owned();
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

struct PrincipalSpec {
    name: &'static str,
    secret: &'static str,
}

const ALICE: PrincipalSpec = PrincipalSpec {
    name: "alice",
    secret: "ember-alice-secret",
};
const BOB: PrincipalSpec = PrincipalSpec {
    name: "bob",
    secret: "ember-bob-secret",
};
const DAVE: PrincipalSpec = PrincipalSpec {
    name: "dave",
    secret: "ember-dave-secret",
};
const ERIN: PrincipalSpec = PrincipalSpec {
    name: "erin",
    secret: "ember-erin-secret",
};
const FRANK: PrincipalSpec = PrincipalSpec {
    name: "frank",
    secret: "ember-frank-secret",
};

struct Harness {
    app: axum::Router,
    identity: SurrealIdentityRepository,
    _path: PathBuf,
}

async fn harness(label: &str, mode: IdentityMode) -> Result<Harness, Box<dyn std::error::Error>> {
    let path = scratch(label);
    let store = SurrealStore::connect(&embedded_config(path.clone())).await?;
    store.initialise_schema().await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;

    let identity = SurrealIdentityRepository::new(store.clone());
    identity.migrate().await?;

    for spec in [&ALICE, &BOB, &DAVE, &ERIN, &FRANK] {
        let principal = PrincipalId::new(spec.name)?;
        identity
            .upsert_principal(&AccessPrincipal {
                role: lighting_core::identity::PrincipalRole::Ordinary,
                id: principal.clone(),
                state: PrincipalState::Active,
                revision: 1,
                updated_at: Utc::now(),
            })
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
    }
    // alice + bob: lantern rw. dave: lantern read-only. erin: none. frank: other rw.
    for (name, grant) in [
        ("alice", (lantern(), true, true)),
        ("bob", (lantern(), true, true)),
        ("dave", (lantern(), true, false)),
        ("frank", (other(), true, true)),
    ] {
        identity
            .set_grant(
                &PrincipalId::new(name)?,
                &ScopeGrant::new(grant.0, grant.1, grant.2)?,
            )
            .await?;
    }

    let identity_service = lighting_service::identity::IdentityService::new(identity.clone(), mode);

    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    let memory = lighting_service::memory_ops::MemoryService::new(Arc::new(
        SurrealMemoryRepository::new(store.clone()),
    ))
    .with_identity(identity_service.clone());

    // new_with_evidence so correction's text-evidence path (source + memory
    // path repos) is configured the way production wires it.
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    let epistemic = EpistemicService::new_with_evidence(
        Arc::new(SurrealEpistemicRepository::new(store.clone())),
        Arc::new(SurrealSourceRepository::new(store.clone())),
        Arc::new(SurrealMemoryPathRepository::new(store.clone())),
    )
    .with_identity(identity_service);

    let mut state = AppState::new_unready();
    state.epistemic_service = Some(epistemic);
    state.memory_service = Some(memory);
    state.mark_ready();

    Ok(Harness {
        app: build_router(state),
        identity,
        _path: path,
    })
}

async fn call(
    harness: &Harness,
    method: &str,
    uri: &str,
    body: Option<String>,
    authorization: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    let payload = body.unwrap_or_else(|| "{}".to_owned());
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
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn bearer(secret: &str) -> String {
    format!("Bearer {secret}")
}

/// Reads the error code from EITHER envelope: identity refusals arrive as
/// {"error":{"code":..}} while domain refusals arrive flat as {"code":..}.
/// The split itself is a Mission B finding (F-B7: refusal envelopes differ
/// across the boundary), so this helper tolerates both rather than hiding one.
fn code(body: &serde_json::Value) -> &str {
    body.get("error")
        .and_then(|error| error.get("code"))
        .and_then(|value| value.as_str())
        .or_else(|| body.get("code").and_then(|value| value.as_str()))
        .unwrap_or("")
}

fn claim_body() -> String {
    serde_json::json!({
        "subject_key": "ember-unit",
        "value": "green",
        "predicate_key": "status",
        "scope": lantern(),
        "originator_actor_id": "agent:ember",
        "speaker_actor_id": "agent:ember"
    })
    .to_owned()
    .to_string()
}

fn belief_body(holder: &str, subject: &str, value: &str, scope: &Scope) -> String {
    serde_json::json!({
        "holder_key": holder,
        "subject_key": subject,
        "predicate_key": "status",
        "current_value": value,
        "scope": scope
    })
    .to_string()
}

// ---------------------------------------------------------------------------
// Refusal semantics
// ---------------------------------------------------------------------------

/// The router gate must answer 401 credential_required for EVERY mutating
/// /api/v1 route before any extractor runs — proven with deliberately invalid
/// bodies, so a body-dependent status would betray the gate's position.
#[tokio::test]
async fn b1_router_gate_refuses_every_mutating_route_with_invalid_body()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("gate-sweep", IdentityMode::Require).await?;
    for uri in [
        "/api/v1/claims",
        "/api/v1/claims/live",
        "/api/v1/corrections",
        "/api/v1/memory-items",
        "/api/v1/epistemic/context",
        "/api/v1/memories",
        "/api/v1/memories/recall",
        "/api/v1/memories/context",
        "/api/v1/memories/x/supersede",
        "/api/v1/ledger/events",
        "/api/v1/sources",
        "/api/v1/beliefs",
        "/api/v1/relations",
        "/api/v1/predicates",
        "/api/v1/dimensions",
    ] {
        let (status, body) = call(&harness, "POST", uri, Some("not-json".into()), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} body: {body}");
        assert_eq!(code(&body), "credential_required", "{uri} body: {body}");
    }
    // Malformed and unknown credentials keep their own stable codes.
    let (status, body) = call(&harness, "POST", "/api/v1/claims", None, Some("Basic xyz")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(code(&body), "malformed_authorization");
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        None,
        Some("Bearer wrong-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(code(&body), "credential_unknown");
    // Unscoped GET reads are unscoped by design and stay open in Require mode.
    let (status, _) = call(&harness, "GET", "/api/v1/claims", None, None).await;
    assert_eq!(status, StatusCode::OK, "read surface stays open by design");

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// Authenticated-but-ungranted is a 403, not a 401 — and a read-only grant
/// passes reads while failing writes on the same routes.
#[tokio::test]
async fn b2_grant_exactness_read_only_vs_write() -> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("grant-exactness", IdentityMode::Require).await?;

    // erin: valid credential, no grants at all.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        Some(claim_body()),
        Some(&bearer(ERIN.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");

    // dave: read-only lantern grant — writes refused, reads admitted.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/beliefs",
        Some(belief_body("matthew", "ember-dave", "green", &lantern())),
        Some(&bearer(DAVE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/memory-items",
        Some(
            serde_json::json!({"kind": "lesson", "content": "dave write", "scope": lantern()})
                .to_string(),
        ),
        Some(&bearer(DAVE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");
    // The read side of the same grant: context compile in the granted scope.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/epistemic/context",
        Some(
            serde_json::json!({"query": "anything", "scope": lantern(), "item_budget": 8})
                .to_string(),
        ),
        Some(&bearer(DAVE.secret)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "read grant must admit reads: {body}"
    );
    // ...and not an ungranted scope.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/epistemic/context",
        Some(
            serde_json::json!({"query": "anything", "scope": other(), "item_budget": 8})
                .to_string(),
        ),
        Some(&bearer(DAVE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(code(&body), "scope_forbidden");

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// Revocation takes effect on the very next request, for that credential only.
#[tokio::test]
async fn b3_revocation_stops_that_credential_only() -> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("revocation", IdentityMode::Require).await?;

    let (status, _) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        Some(claim_body()),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "alice writes before revocation"
    );

    let fingerprint = credential_fingerprint(ALICE.secret)?;
    assert!(
        harness.identity.revoke_credential(&fingerprint).await?,
        "revocation must find the credential"
    );

    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        Some(claim_body()),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_revoked");

    // Bob is untouched.
    let (status, _) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        Some(claim_body()),
        Some(&bearer(BOB.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "revocation is per credential");

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// Correction idempotency is principal-partitioned: a replay returns the stored
/// receipt, a changed payload conflicts, and a different principal with the
/// same client key must NOT receive the first principal's receipt.
#[tokio::test]
async fn b4_idempotency_is_principal_partitioned() -> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("idempotency", IdentityMode::Require).await?;

    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/beliefs",
        Some(belief_body("matthew", "ember-idem", "green", &lantern())),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "belief setup: {body}");
    let belief_id = body["belief"]["id"].as_str().expect("belief id").to_owned();

    let correction = |text: &str| {
        serde_json::json!({
            "target_belief_id": belief_id,
            "correction_text": text,
            "replacement_value": "blue",
            "scope": lantern(),
            "idempotency_key": "ember-K1"
        })
        .to_string()
    };

    let (status, first) = call(
        &harness,
        "POST",
        "/api/v1/corrections",
        Some(correction("ember correction one")),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first correction: {first}");
    let first_claim = first["claim"]["id"].clone();

    // Exact replay: same principal, same key, same payload -> same receipt.
    let (status, replay) = call(
        &harness,
        "POST",
        "/api/v1/corrections",
        Some(correction("ember correction one")),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "replay: {replay}");
    assert_eq!(
        replay["claim"]["id"], first_claim,
        "replay must return the stored receipt"
    );

    // Same principal, same key, CHANGED payload -> conflict, nothing applied.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/corrections",
        Some(correction("ember correction TWO")),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
    assert_eq!(code(&body), "idempotency_conflict");

    // Different principal, same client key, same payload -> must be a FRESH
    // application, never alice's receipt.
    let (status, bob_body) = call(
        &harness,
        "POST",
        "/api/v1/corrections",
        Some(correction("ember correction one")),
        Some(&bearer(BOB.secret)),
    )
    .await;
    // Bob must NEVER receive alice's stored receipt. Observed at f7c82117: the
    // fresh application is attempted (principal is part of the composite key)
    // and then fails on domain rules — alice's correction left the target
    // non-active — instead of replaying 201 with alice's claim id.
    eprintln!("B4 bob same-key same-payload: status={status} body={bob_body}");
    let replayed = status == StatusCode::CREATED && bob_body["claim"]["id"] == first_claim;
    assert!(
        !replayed,
        "LEAK: bob received alice's idempotent receipt for the same client key"
    );

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// Off mode: a presented credential is still resolved (documented), so a bad
/// bearer must be a typed 401 rather than silent legacy passthrough.
#[tokio::test]
async fn b5_off_mode_still_resolves_a_presented_credential()
-> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("off-mode", IdentityMode::Off).await?;
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/claims",
        Some(claim_body()),
        Some("Bearer wrong-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(code(&body), "credential_unknown");

    // No credential at all keeps the legacy permissive behaviour.
    let (status, _) = call(&harness, "POST", "/api/v1/claims", Some(claim_body()), None).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "Off mode stays permissive without a credential"
    );

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// A1b indirect reachability: the scoped context compile must not surface an
/// unbound soft-memory row (the migrated-row shape) or a foreign-scope belief,
/// while still surfacing the caller's own in-scope belief (positive control).
#[tokio::test]
async fn b6_context_compile_indirect_reachability() -> Result<(), Box<dyn std::error::Error>> {
    let harness = harness("a1b-compile", IdentityMode::Require).await?;

    // Positive control: alice's own lantern-scope belief.
    // Both beliefs use holder_key "matthew" so BOTH land in the current-beliefs
    // rendering bucket: if scope does not filter, the foreign value renders and
    // the leak is content-level, not just an id in a trace.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/beliefs",
        Some(belief_body(
            "matthew",
            "ember-own-marker",
            "EMBER-OWN-MARKER",
            &lantern(),
        )),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "own belief: {body}");

    // Foreign-scope belief written by a legitimately granted other principal.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/beliefs",
        Some(belief_body(
            "matthew",
            "ember-foreign-marker",
            "EMBER-FOREIGN-MARKER",
            &other(),
        )),
        Some(&bearer(FRANK.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "foreign belief: {body}");
    let foreign_id = body["belief"]["id"]
        .as_str()
        .expect("foreign belief id")
        .to_owned();

    // Unbound soft-memory write (the migrated row shape: no scope at all).
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/memory-items",
        Some(
            serde_json::json!({"kind": "lesson", "content": "EMBER-UNBOUND-MARKER kept out of scoped packs"})
                .to_string(),
        ),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "unbound write: {body}");

    // Scoped compile as alice in lantern scope.
    let (status, body) = call(
        &harness,
        "POST",
        "/api/v1/epistemic/context",
        Some(
            serde_json::json!({"query": "MARKER", "scope": lantern(), "item_budget": 32})
                .to_string(),
        ),
        Some(&bearer(ALICE.secret)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    let serialised = body.to_string();
    assert!(
        serialised.contains("EMBER-OWN-MARKER"),
        "positive control missing from own-scope pack: {serialised}"
    );
    // F-B6 REPAIR VERIFIED (510af46): the scoped path filters candidates, so
    // none of the three leak shapes survive. Inverted from the pre-repair pins.
    assert!(
        !serialised.contains("EMBER-FOREIGN-MARKER"),
        "F-B6 REGRESSION: foreign-scope belief value rendered in a scoped context pack"
    );
    assert!(
        !serialised.contains(&foreign_id),
        "F-B6 REGRESSION: foreign-scope belief id disclosed in a scoped context pack"
    );
    assert!(
        !serialised.contains("EMBER-UNBOUND-MARKER"),
        "F-B6 REGRESSION: unbound (migrated-shape) memory surfaced in a scoped context pack"
    );

    let _ = std::fs::remove_dir_all(&harness._path);
    Ok(())
}

/// The version endpoint must report enforcement facts alongside behaviour:
/// `require` with an unwired identity service looks enforced and does nothing
/// (the defect class DeepSeek shipped and then fixed in production wiring).
#[tokio::test]
async fn b7_version_reports_enforcement_facts() -> Result<(), Box<dyn std::error::Error>> {
    let require = harness("version-require", IdentityMode::Require).await?;
    let (status, body) = call(&require, "GET", "/api/v1/version", None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["auth_mode"], "require", "{body}");
    assert_eq!(
        body["identity_wired"], true,
        "require mode must be wired: {body}"
    );
    assert!(
        body["native_schema_version"].is_number(),
        "native schema version reported alongside enforcement: {body}"
    );
    // The reported facts agree with behaviour: anonymous mutating call refused.
    let (status, _) = call(&require, "POST", "/api/v1/claims", Some(claim_body()), None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "reported require must actually enforce"
    );
    let _ = std::fs::remove_dir_all(&require._path);

    let off = harness("version-off", IdentityMode::Off).await?;
    let (status, body) = call(&off, "GET", "/api/v1/version", None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["auth_mode"], "off", "{body}");
    assert_eq!(
        body["identity_wired"], true,
        "Off mode still wires identity for presented credentials: {body}"
    );
    let _ = std::fs::remove_dir_all(&off._path);
    Ok(())
}
