//! The native CLI calls this HTTP route, which must reach the ranked store.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use lighting_core::MAX_RANKED_ROWS;
use lighting_service::{AppState, MemoryService, build_router};
use lighting_store_surreal::{StoreConfig, SurrealMemoryRepository, SurrealStore};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn post(app: &Router, path: &str, body: Value, status: StatusCode) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn native_recall_routes_ranked_phrases_and_preserves_enumeration() {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = std::env::temp_dir().join(format!("lantern-ranked-{}", uuid::Uuid::new_v4()));
    config.namespace = "native_recall".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    let store = SurrealStore::connect(&config).await.unwrap();
    let repo = Arc::new(SurrealMemoryRepository::new(store));
    repo.migrate().await.unwrap();
    let mut state = AppState::new_unready();
    state.memory_service = Some(MemoryService::new(repo));
    state.mark_ready();
    let app = build_router(state);
    let remember = "/api/v1/memories";
    let recall = "/api/v1/memories/recall";
    let content = "The copper heron is on shelf nine.";
    for project in ["ranked-fixture", "ranked-decoy"] {
        post(
            &app,
            remember,
            json!({"project_id": project, "kind": "fact", "content": content}),
            StatusCode::CREATED,
        )
        .await;
    }
    let result = post(
        &app,
        recall,
        json!({"project_id": "ranked-fixture", "phrase": "copper heron shelf nine"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(result["memories"].as_array().unwrap().len(), 1);
    assert_eq!(result["memories"][0]["project_id"], "ranked-fixture");
    assert_eq!(result["memories"][0]["content"], content);
    assert_eq!(result["trace"]["ranked_lanes"], json!(["bm25"]));
    assert_eq!(result["abstained"], false);

    let missing = post(
        &app,
        recall,
        json!({"project_id": "ranked-fixture", "phrase": "zebra giraffe"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(missing["abstained"], true);
    assert_eq!(missing["memories"], json!([]));

    for _ in 0..=MAX_RANKED_ROWS {
        post(
            &app,
            remember,
            json!({"project_id": "ranked-fixture", "kind": "fact", "content": "bounded marker"}),
            StatusCode::CREATED,
        )
        .await;
    }
    let bounded = post(
        &app,
        recall,
        json!({"project_id": "ranked-fixture", "phrase": "bounded marker"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        bounded["memories"].as_array().unwrap().len(),
        MAX_RANKED_ROWS
    );
    assert_eq!(bounded["truncated"], true);

    let all = post(
        &app,
        recall,
        json!({"project_id": "ranked-fixture"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        all["memories"].as_array().unwrap().len(),
        MAX_RANKED_ROWS + 2
    );
    assert_eq!(all["truncated"], false);
    assert!(all["trace"].get("ranked_lanes").is_none());

    drop(app);
    let _ = std::fs::remove_dir_all(config.path);
}
