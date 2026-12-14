//! Opt-in, bearer-authenticated hosted ordinary-note MCP surface.

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::{DateTime, SecondsFormat, Utc};
use lantern_mcp_core::{
    ClientMsg, CoreError, PROTOCOL_VERSION, SERVER_NAME, Tool, deterministic_id,
    domain_refusal_result, find_sections, idempotency_composite_key, parse_client_msg,
    parse_get_section, parse_get_source, parse_list_notes, parse_remember, plan_sections,
    remember_payload_hash, rpc_error, rpc_result, sha256_hex, source_span, tool_catalog,
};
use lighting_core::{Scope, WRITE_ENVELOPE_VERSION, identity::Access, scope_hash};
use lighting_service::identity::{AuthFailure, CallerContext, IdentityMode, IdentityService};
use lighting_store_surreal::{
    SurrealIdentityRepository, SurrealStore,
    hosted_notes::{HostedNoteStore, HostedNoteWrite},
};
use serde_json::{Value, json};

const TOOLS: &[Tool] = &[
    Tool::Status,
    Tool::Remember,
    Tool::GetSource,
    Tool::GetSection,
    Tool::ListNotes,
];

#[derive(Clone)]
struct HostedMcp {
    identity: IdentityService,
    notes: HostedNoteStore,
}

pub async fn router(store: SurrealStore) -> anyhow::Result<Router> {
    let notes = HostedNoteStore::new(store.clone());
    notes.migrate().await?;
    let state = HostedMcp {
        identity: IdentityService::new(
            SurrealIdentityRepository::new(store),
            IdentityMode::Require,
        ),
        notes,
    };
    Ok(Router::new().route("/mcp", post(handle)).with_state(state))
}

async fn handle(State(state): State<HostedMcp>, headers: HeaderMap, body: Bytes) -> Response {
    let authorization = headers.get_all(AUTHORIZATION);
    let mut values = authorization.iter();
    let header = match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok(),
        _ => None,
    };
    let caller = match state.identity.resolve(header).await {
        Ok(caller) => caller,
        Err(error) => return failure(&Value::Null, identity_error(error), false),
    };
    let message = match parse_client_msg(std::str::from_utf8(&body).unwrap_or_default()) {
        Ok(message) => message,
        Err(error) => return failure(&Value::Null, error, false),
    };
    let ClientMsg::Request { id, method, params } = message else {
        return StatusCode::ACCEPTED.into_response();
    };
    match method.as_str() {
        "initialize" => Json(rpc_result(&id, json!({
            "protocolVersion": match params["protocolVersion"].as_str() {
                Some(version @ ("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05" | "2024-10-07")) => version,
                _ => PROTOCOL_VERSION,
            },
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") }
        }))).into_response(),
        "ping" => Json(rpc_result(&id, json!({}))).into_response(),
        "tools/list" => {
            let mut catalog = tool_catalog();
            if let Some(tools) = catalog["tools"].as_array_mut() {
                tools.retain(|entry| entry["name"].as_str().and_then(Tool::from_name)
                    .is_some_and(|tool| TOOLS.contains(&tool)));
            }
            Json(rpc_result(&id, catalog)).into_response()
        }
        "tools/call" => {
            let tool = params["name"].as_str().and_then(Tool::from_name)
                .filter(|tool| TOOLS.contains(tool));
            let Some(tool) = tool else {
                return failure(&id, CoreError::Invalid("unknown or unavailable tool".into()), true);
            };
            match state.call(&caller, tool, &params["arguments"]).await {
                Ok(payload) => Json(rpc_result(&id, json!({
                    "content": [{ "type": "text", "text": payload.to_string() }],
                    "isError": false,
                }))).into_response(),
                Err(error) => failure(&id, error, true),
            }
        }
        _ => failure(&id, CoreError::Rpc { code: -32601, message: "method not found" }, false),
    }
}

impl HostedMcp {
    async fn scope(
        &self,
        caller: &CallerContext,
        scope: &Scope,
        access: Access,
    ) -> Result<String, CoreError> {
        self.identity
            .authorize_scope(caller, scope, access)
            .await
            .map_err(identity_error)?;
        Ok(scope_hash(scope))
    }

    async fn call(
        &self,
        caller: &CallerContext,
        tool: Tool,
        args: &Value,
    ) -> Result<Value, CoreError> {
        match tool {
            Tool::Status => {
                let principal = caller.principal.parse().map_err(|_| storage())?;
                let grants = self
                    .identity
                    .repository()
                    .grants_for(&principal)
                    .await
                    .map_err(|_| storage())?;
                if !grants.iter().any(|grant| grant.can_read) {
                    return Err(CoreError::Forbidden(
                        "credential lacks read permission".into(),
                    ));
                }
                Ok(json!({
                    "server": SERVER_NAME, "version": env!("CARGO_PKG_VERSION"),
                    "protocol": PROTOCOL_VERSION, "schema_version": lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION,
                    "writer": "lighting (SurrealDB transaction)", "legacy_native_write_path": false,
                }))
            }
            Tool::Remember => self.remember(caller, parse_remember(args)?).await,
            Tool::ListNotes => {
                let args = parse_list_notes(args)?;
                let scope = self.scope(caller, &args.scope, Access::Read).await?;
                let after = args
                    .window
                    .as_ref()
                    .and_then(|window| window.after.as_deref());
                let before = args
                    .window
                    .as_ref()
                    .and_then(|window| window.before.as_deref());
                let mut notes = self
                    .notes
                    .notes(
                        &scope,
                        args.query.as_deref(),
                        time(after)?,
                        time(before)?,
                        args.limit,
                    )
                    .await
                    .map_err(|_| storage())?;
                for note in &mut notes {
                    note.as_object_mut().ok_or_else(storage)?.remove("id");
                    note["created_at"] = timestamp(&note["created_at"])?;
                }
                Ok(
                    json!({ "count": notes.len(), "notes": notes, "query": args.query,
                    "recorded_after": after, "recorded_before": before, "scope_hash": scope }),
                )
            }
            Tool::GetSource => {
                let args = parse_get_source(args)?;
                let scope = self.scope(caller, &args.scope, Access::Read).await?;
                let row = self
                    .notes
                    .source(&args.source_id, &scope)
                    .await
                    .map_err(|_| storage())?
                    .ok_or(CoreError::NotFound)?;
                let content = row["content"].as_str().ok_or_else(storage)?;
                let span = args
                    .max_bytes
                    .map(|max| source_span(content, args.offset.unwrap_or_default(), max));
                Ok(json!({
                    "source": {
                        "source_id": args.source_id, "kind": row["kind"], "fingerprint": row["fingerprint"],
                        "created_at": timestamp(&row["created_at"])?,
                        "content": span.as_ref().map(|span| span.text.as_str()).unwrap_or(content),
                        "content_bytes": content.len(),
                        "span_start": span.as_ref().map(|span| span.span_start),
                        "span_end": span.as_ref().map(|span| span.span_end),
                        "next_offset": span.as_ref().and_then(|span| span.next_offset),
                        "truncated": span.as_ref().is_some_and(|span| span.truncated),
                    }, "scope_hash": scope,
                }))
            }
            Tool::GetSection => {
                let args = parse_get_section(args)?;
                let scope = self.scope(caller, &args.scope, Access::Read).await?;
                let row = self
                    .notes
                    .source(&args.source_id, &scope)
                    .await
                    .map_err(|_| storage())?
                    .ok_or(CoreError::NotFound)?;
                let content = row["content"].as_str().ok_or_else(storage)?;
                let hits = find_sections(content, &args.heading);
                let plan = plan_sections(content, &hits, args.max_bytes);
                let sections: Vec<_> = plan.sections.into_iter().map(|section| json!({
                    "heading": section.hit.heading, "level": section.hit.level,
                    "start_byte": section.hit.start_byte, "end_byte": section.hit.end_byte,
                    "text": section.text, "truncated": section.truncated, "next_offset": section.next_offset,
                })).collect();
                Ok(
                    json!({ "source_id": args.source_id, "heading": args.heading,
                    "matches": hits.len(), "match_cap_reached": hits.len() >= lantern_mcp_core::MAX_SECTION_MATCHES,
                    "ambiguous": hits.len() > 1, "budget_truncated": plan.budget_truncated,
                    "omitted_sections": plan.omitted_sections, "total_bytes_returned": plan.total_bytes,
                    "sections": sections, "scope_hash": scope }),
                )
            }
            _ => Err(CoreError::Invalid("tool unavailable".into())),
        }
    }

    async fn remember(
        &self,
        caller: &CallerContext,
        args: lantern_mcp_core::RememberArgs,
    ) -> Result<Value, CoreError> {
        let scope = self.scope(caller, &args.scope, Access::Write).await?;
        let principal = &caller.principal;
        let key = idempotency_composite_key(principal, &scope, &args.idempotency_key);
        let replay_id = sha256_hex(&key);
        let fingerprint = sha256_hex(&args.content);
        let hash = remember_payload_hash(WRITE_ENVELOPE_VERSION, &key, &fingerprint);
        if let Some(row) = self.notes.replay(&replay_id).await.map_err(|_| storage())? {
            return replay(row, &key, principal, &scope, &args.idempotency_key, &hash);
        }

        let source = &fingerprint[..32];
        let memory = deterministic_id("memory", &key, &hash);
        let receipt = deterministic_id("receipt", &key, &hash);
        let now = Utc::now();
        let accepted = lantern_mcp_core::canonical_from_millis(now.timestamp_millis());
        let created_at = time(Some(&accepted))?.ok_or_else(storage)?;
        let result = json!({
            "receipt_id": receipt, "source_id": source, "memory_id": memory,
            "envelope_version": WRITE_ENVELOPE_VERSION, "accepted_at": accepted,
            "scope_hash": scope, "replayed": false,
        });
        let write = HostedNoteWrite {
            note_id: &memory,
            source_id: source,
            scope_hash: &scope,
            actor: principal,
            content: &args.content,
            fingerprint: &fingerprint,
            receipt_id: &receipt,
            created_at,
            replay_id: &replay_id,
            key: &key,
            caller_key: &args.idempotency_key,
            payload_hash: &hash,
            result_json: &result.to_string(),
        };
        if self.notes.write(write).await.is_ok() {
            return Ok(result);
        }

        // A concurrent caller or lost commit response can leave the receipt durably present.
        // Read it back once. The transaction must never be blindly repeated.
        if let Some(row) = self.notes.replay(&replay_id).await.map_err(|_| storage())? {
            return replay(row, &key, principal, &scope, &args.idempotency_key, &hash);
        }
        Err(storage())
    }
}

fn replay(
    row: Value,
    key: &str,
    principal: &str,
    scope: &str,
    caller_key: &str,
    hash: &str,
) -> Result<Value, CoreError> {
    if row["key"] != key
        || row["principal"] != principal
        || row["scope_hash"] != scope
        || row["idempotency_key"] != caller_key
    {
        return Err(storage());
    }
    if row["payload_hash"] != hash {
        return Err(CoreError::IdempotencyConflict);
    }
    let mut result: Value = serde_json::from_str(row["result_json"].as_str().ok_or_else(storage)?)
        .map_err(|_| storage())?;
    let object = result.as_object_mut().ok_or_else(storage)?;
    object.insert("replayed".into(), json!(true));
    Ok(result)
}

fn failure(id: &Value, error: CoreError, domain: bool) -> Response {
    if domain && let Some(result) = domain_refusal_result(&error) {
        return Json(rpc_result(id, result)).into_response();
    }
    (
        StatusCode::from_u16(error.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(rpc_error(
            id,
            error.rpc_code(),
            &error.to_string(),
            error.typed(),
        )),
    )
        .into_response()
}

fn storage() -> CoreError {
    CoreError::Storage("native hosted-note operation failed".into())
}

fn identity_error(error: AuthFailure) -> CoreError {
    match error {
        AuthFailure::Forbidden => {
            CoreError::Forbidden("scope or permission not granted to this credential".into())
        }
        AuthFailure::InvalidScope => CoreError::Invalid("invalid scope".into()),
        AuthFailure::Unavailable => storage(),
        _ => CoreError::Auth,
    }
}

fn time(value: Option<&str>) -> Result<Option<DateTime<Utc>>, CoreError> {
    value
        .map(|value| value.parse::<DateTime<Utc>>().map_err(|_| storage()))
        .transpose()
}

fn timestamp(value: &Value) -> Result<Value, CoreError> {
    let dt = time(value.as_str())?.ok_or_else(storage)?;
    Ok(json!(dt.to_rfc3339_opts(SecondsFormat::Nanos, true)))
}
