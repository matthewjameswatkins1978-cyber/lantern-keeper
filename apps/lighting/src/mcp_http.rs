use std::{
    net::IpAddr,
    sync::{Arc, OnceLock},
};

use crate::mcp_auth::{
    AuthorizedPrincipal, McpAuth, add_tool_security_schemes, attach_optional_principal,
};
use anyhow::{Context, bail};
use axum::Router;
use axum::{Json, middleware, routing::get};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    model::{
        CallToolRequestMethod, CallToolRequestParams, CallToolResponse, CallToolResult,
        ContentBlock, Implementation, ListToolsResult, MetaObject, PaginatedRequestParams,
        ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use tokio::net::TcpListener;
use tracing::info;

const REMOTE_READ_TOOLS: &[&str] = &[
    "lantern_status",
    "lantern_search",
    "lantern_context",
    "lantern_why",
];

#[derive(Clone)]
struct ReadOnlyLanternServer {
    service_url: Arc<str>,
    auth: Arc<McpAuth>,
    client: Arc<OnceLock<Result<reqwest::blocking::Client, String>>>,
}

impl ReadOnlyLanternServer {
    fn new(service_url: &str, auth: McpAuth) -> Self {
        Self {
            service_url: Arc::from(service_url),
            auth: Arc::new(auth),
            client: Arc::default(),
        }
    }
}

impl ServerHandler for ReadOnlyLanternServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("lantern-keeper", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(remote_read_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let started = std::time::Instant::now();
        let receipt_id = uuid::Uuid::new_v4().to_string();
        let subject = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<AuthorizedPrincipal>())
            .map(|principal| principal.subject.clone());
        if subject.is_none() {
            tracing::warn!(receipt_id, timestamp = %chrono::Utc::now().to_rfc3339(), principal = "unauthorized", tool = %request.name, outcome = "denied_unauthenticated", duration_ms = started.elapsed().as_millis(), "lantern MCP call receipt");
            let mut result =
                CallToolResult::error(vec![ContentBlock::text("OAuth authorization is required")]);
            result.meta = Some(MetaObject(
                serde_json::json!({
                    "mcp/www_authenticate": [self.auth.challenge()]
                })
                .as_object()
                .expect("metadata is an object")
                .clone(),
            ));
            return Ok(result.into());
        }
        if !REMOTE_READ_TOOLS.contains(&request.name.as_ref()) {
            tracing::warn!(receipt_id, timestamp = %chrono::Utc::now().to_rfc3339(), principal = %subject.as_deref().unwrap_or_default(), tool = %request.name, outcome = "denied_tool_not_allowed", duration_ms = started.elapsed().as_millis(), "lantern MCP call receipt");
            return Err(McpError::method_not_found::<CallToolRequestMethod>());
        }

        let server = self.clone();
        let name = request.name.to_string();
        let receipt_tool = name.clone();
        let arguments = serde_json::Value::Object(request.arguments.unwrap_or_default());
        let result = tokio::task::spawn_blocking(move || {
            let client = server.client.get_or_init(|| {
                reqwest::blocking::Client::builder()
                    .timeout(std::time::Duration::from_secs(30))
                    .build()
                    .map_err(|error| error.to_string())
            });
            client.as_ref().map_err(Clone::clone).and_then(|client| {
                crate::mcp::call_tool(
                    client,
                    &server.service_url,
                    &serde_json::json!({ "name": name, "arguments": arguments }),
                )
            })
        })
        .await
        .map_err(|error| McpError::internal_error(error.to_string(), None))?;

        let outcome = if result.is_ok() {
            "success"
        } else {
            "tool_error"
        };
        tracing::info!(receipt_id, timestamp = %chrono::Utc::now().to_rfc3339(), principal = %subject.as_deref().unwrap_or_default(), tool = %receipt_tool, outcome, duration_ms = started.elapsed().as_millis(), "lantern MCP call receipt");
        Ok(match result {
            Ok(value) => CallToolResult::structured(value).into(),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]).into(),
        })
    }
}

fn remote_read_tools() -> Vec<Tool> {
    let definitions = crate::mcp::tool_definitions();
    REMOTE_READ_TOOLS
        .iter()
        .filter_map(|name| {
            let definition = definitions.iter().find(|definition| {
                definition.get("name").and_then(|value| value.as_str()) == Some(name)
            })?;
            let description = definition.get("description")?.as_str()?;
            let schema = definition.get("inputSchema")?.as_object()?.clone();
            Some(
                Tool::new((*name).to_owned(), description.to_owned(), Arc::new(schema))
                    .with_annotations(
                        ToolAnnotations::new()
                            .read_only(true)
                            .destructive(false)
                            .open_world(false),
                    ),
            )
        })
        .collect()
}

pub async fn run(service_url: &str, host: &str, port: u16) -> anyhow::Result<()> {
    let address = parse_loopback_address(host)?;
    let auth = McpAuth::from_env().await?;
    let router = router(service_url, auth);
    let listener = TcpListener::bind((address, port))
        .await
        .with_context(|| format!("failed to bind MCP HTTP on {address}:{port}"))?;
    let bound = listener.local_addr()?;
    info!(%bound, endpoint = "/mcp", "read-only Lantern MCP listening");
    axum::serve(listener, router)
        .await
        .context("read-only MCP HTTP server failed")
}

fn parse_loopback_address(host: &str) -> anyhow::Result<IpAddr> {
    let address: IpAddr = host
        .parse()
        .context("MCP HTTP host must be an IP address")?;
    if !address.is_loopback() {
        bail!("MCP HTTP binds to loopback only; received {address}");
    }
    Ok(address)
}

fn router(service_url: &str, auth: McpAuth) -> Router {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true);
    let server = ReadOnlyLanternServer::new(service_url, auth.clone());
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        LocalSessionManager::default().into(),
        config,
    );
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get({
                let auth = auth.clone();
                move || async move { Json(auth.protected_resource_metadata()) }
            }),
        )
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            auth.clone(),
            add_tool_security_schemes,
        ))
        .layer(middleware::from_fn_with_state(
            auth,
            attach_optional_principal,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_catalog_contains_only_the_four_read_tools_with_safety_hints() {
        let tools = remote_read_tools();
        let names = tools
            .iter()
            .map(|tool| tool.name.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(names, REMOTE_READ_TOOLS);
        for tool in tools {
            let annotations = tool.annotations.expect("safety annotations are required");
            assert_eq!(annotations.read_only_hint, Some(true));
            assert_eq!(annotations.destructive_hint, Some(false));
            assert_eq!(annotations.open_world_hint, Some(false));
        }
    }

    #[test]
    fn remote_binding_rejects_non_loopback_addresses() {
        assert_eq!(
            parse_loopback_address("127.0.0.1").unwrap(),
            "127.0.0.1".parse::<IpAddr>().unwrap()
        );
        assert!(parse_loopback_address("0.0.0.0").is_err());
        assert!(parse_loopback_address("lantern.local").is_err());
    }

    #[tokio::test]
    async fn streamable_http_initializes_lists_only_reads_and_calls_lantern_service() {
        use axum::{
            body::to_bytes,
            http::Request,
            routing::{get, post},
        };
        use serde_json::{Value, json};
        use tower::ServiceExt;

        async fn ready() -> axum::Json<Value> {
            axum::Json(json!({"ready": true}))
        }
        async fn version() -> axum::Json<Value> {
            axum::Json(json!({"version": "test-service"}))
        }
        async fn search(axum::Json(arguments): axum::Json<Value>) -> axum::Json<Value> {
            let phrase = arguments.get("phrase").and_then(Value::as_str);
            let content = if phrase == Some("large") {
                "x".repeat(300 * 1024)
            } else {
                "test marker".to_owned()
            };
            if phrase == Some("other") {
                return axum::Json(json!({"memory_items": []}));
            }
            axum::Json(
                json!({"memory_items": [{"id": "fixture-id", "content": content, "holder_actor_id": "matthew"}]}),
            )
        }
        async fn context() -> axum::Json<Value> {
            axum::Json(json!({"context": {"selected_ids": []}}))
        }
        async fn memory_item() -> axum::Json<Value> {
            axum::Json(
                json!({"memory_item": {"id": "fixture-id", "holder_actor_id": "matthew", "content": "test marker"}}),
            )
        }
        async fn beliefs() -> axum::Json<Value> {
            axum::Json(json!({"beliefs": [
                {"id": "belief-fixture", "holder_key": "matthew", "current_value": "synthetic"},
                {"id": "lucy-belief", "holder_key": "lucy", "current_value": "private synthetic"}
            ]}))
        }
        async fn explain(
            axum::extract::Path(id): axum::extract::Path<String>,
        ) -> axum::Json<Value> {
            let holder = if id == "lucy-belief" {
                "lucy"
            } else {
                "matthew"
            };
            axum::Json(json!({"belief": {"id": id, "holder_key": holder}, "supporting_claims": []}))
        }

        async fn rpc(
            router: &Router,
            body: Value,
            token: Option<&str>,
        ) -> (axum::http::StatusCode, Value) {
            let mut request = Request::post("/mcp")
                .header("host", "127.0.0.1:4318")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream");
            if let Some(token) = token {
                request = request.header("authorization", format!("Bearer {token}"));
            }
            let response = router
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            (status, serde_json::from_slice(&body).unwrap())
        }

        let lantern = Router::new()
            .route("/health/ready", get(ready))
            .route("/api/v1/version", get(version))
            .route("/api/v1/memory-items/search", post(search))
            .route("/api/v1/memory-items/search/read-only", post(search))
            .route("/api/v1/memory-items/read-only/{id}", get(memory_item))
            .route("/api/v1/epistemic/context/read-only", post(context))
            .route("/api/v1/beliefs/search", get(beliefs))
            .route("/api/v1/beliefs/search/read-only", get(beliefs))
            .route("/api/v1/beliefs/{id}/explain", get(explain))
            .route("/api/v1/beliefs/{id}/explain/read-only", get(explain));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let lantern_task =
            tokio::spawn(async move { axum::serve(listener, lantern).await.unwrap() });
        let (auth, token) = crate::mcp_auth::synthetic_auth_and_token();
        let remote = router(&format!("http://{address}"), auth);

        let (status, initialized) = rpc(
            &remote,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": {"name": "lantern-test", "version": "1"}}
            }),
            Some(&token),
        )
        .await;
        assert!(status.is_success());
        assert_eq!(
            initialized["result"]["serverInfo"]["name"],
            "lantern-keeper"
        );

        let (_, listed) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            Some(&token),
        )
        .await;
        let tools = listed["result"]["tools"].as_array().unwrap();
        let names = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, REMOTE_READ_TOOLS);
        assert!(tools.iter().all(|tool| {
            tool["annotations"]["readOnlyHint"] == true
                && tool["annotations"]["destructiveHint"] == false
                && tool["annotations"]["openWorldHint"] == false
                && tool["securitySchemes"][0]["type"] == "oauth2"
                && tool["securitySchemes"][0]["scopes"][0] == "lantern:read"
        }));

        let (_, unauthenticated) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "lantern_status", "arguments": {}}}),
            None,
        ).await;
        assert_eq!(unauthenticated["result"]["isError"], true);
        assert!(
            unauthenticated["result"]["_meta"]["mcp/www_authenticate"][0]
                .as_str()
                .unwrap()
                .contains("error=\"insufficient_scope\"")
        );

        let (_, status_call) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "lantern_status", "arguments": {}}}),
            Some(&token),
        )
        .await;
        assert_eq!(
            status_call["result"]["structuredContent"]["ready"]["ready"],
            true
        );

        let (_, context_call) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "lantern_context", "arguments": {"query": "synthetic context"}}}),
            Some(&token),
        ).await;
        assert_eq!(
            context_call["result"]["structuredContent"]["context"]["selected_ids"],
            json!([])
        );

        let (_, search_call) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {"name": "lantern_search", "arguments": {"phrase": "marker"}}}),
            Some(&token),
        )
        .await;
        assert_eq!(
            search_call["result"]["structuredContent"]["memory_items"][0]["id"],
            "fixture-id"
        );

        let (_, why_by_memory) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "lantern_why", "arguments": {"memory_id": "fixture-id"}}}),
            Some(&token),
        ).await;
        assert_eq!(
            why_by_memory["result"]["structuredContent"]["memory_item"]["holder_actor_id"],
            "matthew"
        );

        let (_, why_by_belief) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "lantern_why", "arguments": {"belief_id": "belief-fixture"}}}),
            Some(&token),
        ).await;
        assert_eq!(
            why_by_belief["result"]["structuredContent"]["belief"]["holder_key"],
            "matthew"
        );

        let (_, why_by_query) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 13, "method": "tools/call", "params": {"name": "lantern_why", "arguments": {"query": "synthetic"}}}),
            Some(&token),
        ).await;
        assert_eq!(
            why_by_query["result"]["structuredContent"]["belief"]["holder_key"],
            "matthew"
        );

        let (_, private_belief) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 14, "method": "tools/call", "params": {"name": "lantern_why", "arguments": {"belief_id": "lucy-belief"}}}),
            Some(&token),
        ).await;
        assert_eq!(private_belief["result"]["isError"], true);

        let (_, scoped_search) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "lantern_search", "arguments": {"phrase": "other"}}}),
            Some(&token),
        ).await;
        assert_eq!(
            scoped_search["result"]["structuredContent"]["memory_items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let (_, oversized) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "lantern_search", "arguments": {"phrase": "large"}}}),
            Some(&token),
        ).await;
        assert_eq!(oversized["result"]["isError"], true);
        assert!(
            oversized["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("256 KiB")
        );

        let (_, denied) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": {"name": "lantern_remember", "arguments": {}}}),
            Some(&token),
        )
        .await;
        assert_eq!(denied["error"]["code"], -32601);

        let (_, invalid_args) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call",
                "params": {"name": "lantern_status", "arguments": {"unexpected": true}}}),
            Some(&token),
        )
        .await;
        assert_eq!(invalid_args["result"]["isError"], true);
        assert!(
            invalid_args["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown tool argument")
        );

        let (_, archive_attempt) = rpc(
            &remote,
            json!({"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "lantern_search", "arguments": {"include_archived": true}}}),
            Some(&token),
        )
        .await;
        assert_eq!(archive_attempt["result"]["isError"], true);

        lantern_task.abort();
    }
}
