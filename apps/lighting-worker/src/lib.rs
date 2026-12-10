//! Lantern Keeper hosted MCP worker (LK-CUTOVER-001 C2).
//!
//! One deployable Worker exposing `/mcp` (Streamable HTTP, protocol
//! `2026-07-28`) backed by the `lantern-keeper` D1 database. There is no
//! legacy native write path here: every mutation is the keyed correction
//! batch from `lighting-store-d1`, executed as one D1 batch, guarded by the
//! CAS trigger + UNIQUE constraints. Reads are SELECTs only.
//!
//! Trust boundaries:
//! * bearer credentials come from the `LANTERN_MCP_CREDENTIALS` secret
//!   (SHA-256 match; missing/malformed secret fails closed);
//! * scope authorisation is exact normalised membership against the
//!   credential's granted scopes — shared workshop scope, denied fails 403;
//! * principal appears only in receipt attribution and idempotency identity,
//!   never in the storage namespace;
//! * tokens and memory content are never logged.

use lantern_mcp_core::authenticate_deploy_proof;
use lantern_mcp_core::{
    ClientMsg, CoreError, NamedRecallMatch, PROTOCOL_VERSION, Principal, RecallCandidate,
    RecallKind, SERVER_NAME, SERVER_VERSION, ScoredRecall, Tool, advance_token,
    assemble_context_fallback, assemble_context_with_named, authenticate, canonical_from_millis,
    classify_d1_error, deterministic_id, domain_refusal_result, escape_like, find_sections,
    from_batch_refusal, fuzzy_probe_patterns, load_credentials, merge_belief_payload,
    parse_client_msg, parse_context, parse_correct, parse_get_section, parse_get_source,
    parse_list_notes, parse_remember, parse_search, parse_why,
    payload_hash, plan_sections, rank_recall_fuzzy, rank_recall_with_named, recall_source_id,
    remember_payload_hash, rpc_error, rpc_result, sha256_hex, source_span, tool_catalog,
};
use lighting_store_d1 as store;
use serde_json::{Value, json};
use worker::*;

/// Read-only bootstrap fact for `lantern_status`.
const SCHEMA_VERSION_SQL: &str = "SELECT value FROM schema_meta WHERE key = 'schema_version'";

const CREDENTIALS_SECRET: &str = "LANTERN_MCP_CREDENTIALS";
const PROJECT_CREDENTIALS_SECRET: &str = "LANTERN_MCP_PROJECT_CREDENTIALS";
const ENROLLMENT_CREDENTIALS_SECRET: &str = "LANTERN_MCP_ENROLLMENT_CREDENTIALS";
const DEPLOY_PROOF_HASH_SECRET: &str = "LANTERN_MCP_DEPLOY_PROOF_SHA256";
const D1_BINDING: &str = "LANTERN_DB";
/// Envelope version binding access-mutation payload hashes and receipts
/// (ACCESS-001 §6). Separate from the write envelope; never a write token.
const ACCESS_ENVELOPE_VERSION: &str = "lantern-keeper-access-envelope-v1";

fn branding_icons() -> Value {
    json!([{ "src": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACAAAAAgCAYAAABzenr0AAAFUUlEQVRYw7WXS2xUVRjHf+fcO3du592Z6UhtS2mBUoJWRBBLTEyDj4UoaKJB3UBi3MgCY+Jjo2XpwrAxLkx8bHSJ1eAWTXgHFjyEAAFaUkAcOp2ZTqfzuvceF3cYKLYzN4JfcieZ+517vv/3/x7nfAJg+eAAQBvwKvAusB6IAoKHIwrIAyeBb4FfgNKVC5cQdeNxYBTYCYS87OY4at47KYVXtLPA93V70zpg1v/s8uKxoyDol6ztj7CqOwjAxetFTl2doVhxkK1RhOq2AD7SgW3ADq/GuxJ+PtjWy8hQnJCpuy6VLX4/M83esWvcyFS8gBB1m0e0eDKxF1jthfagX/Lpm/1s2dDB9UyFX4+lOXW1QCJisHEgSiLi4/D5LDVbeQmHH4jqwFNeAuc4irX9EUaG4lz9u8TH313i7EQBgP0nwnyxc4CRoTg/90c4dD6L5oEGYL0EYl5WAqzqDhIydQ7+meXsRAEpBVIKzk4UOHguS8jUG3nhUWI6LWKvVD3rFZiGBCBXtLBVPS6A7UBu1gLcNY4CodyNRXMihN4KYrhNIxzQsR1FwK+hlCJoanQl/A2abcd9p5S75o6uMGcxW7abI1g+OKAWUijlGv/87RU80RfGUYpQm040oJOfsyiWrQZ1Cgiad3WzJQspBKfHC+z56TKFkr0oE00ZEAIeaTfo7vAzW7LJFGrMzFkI4dJ7L/JCyWroEmEfoTaNW7kKokUM9GbG80WLsaNphvrC3Jyu8OW+CWbL9qJJo4CQqfHha8voW9LG2NE0+WIN2aQiWjAgOHBmmtc3pXh8WZjP3lqO7ahmn6BJQSpmcHaiwIEz0y0ZkK1CkJmpsu9IGkcp4mEfmhQIAfK+RwjXeDzsw1GKfUfSZGaqraqAllUAkM5XQcHp8QKjP16mZi/Mgk8TjL6zgif7w6RzVS9bewPQkzTx+yTjt0pMpEvc2zo06fYBVxTjt0o8sypKd4fpCYBsuUAIepImCJicKqPUXdp1CSsfDdJmSKRwS3dyqgwCliZNZCv+vQDw6YLupEnNUg0AACNDcVIxPy+uSzC8OtZIzsmpMjVL0Z008ekPCEApCJoanXGDYsXmr+kKChgejPHJG328tC7B0yuj7N7ay6quII6CW9MVihWbzrhR744PAgBFe8hHMmKQLdS4na+yJGaw65WldCVM3t+ylMeWhVjRGWD3tl7agzq381WyhRrJiEF7yIdCPQAABamYQSSgk85XyRcthgdjrFkawnYUpk+iSYHtKDatjjG8OkauaJHOV4kEdFJR40EZgK6EiWlIbmQqlKs2nQk/uiYa+jti6JLeVBvlqs2NTAXTkHQlzRb+twAguZvNk7fLWI7iRqaCtUAfqNmKm9MVLEcxebvcqJ5WWd5Ur+uS7g4Ty1ZcS5dwFBw+l+XYhdy8DicEHL+Q4/C5LI6Ca+kSlq3o6TDR9eYQFm1ESoHpk3S2+7GV4tk17fSm2gDIFmtUag5GffNKzSFbrLH9uU4AejpMHKXobPdj+iTFcvPjWLHArUjTBJvXxulNmUgBWzemGps4Ss1LLkOXvLyho9F43FuUojdlsnltnN9OTP1rjrjjpwRyC3kfDejseL6LZMRACjHPAykEmpz/3Nv13MNKkIwY7Hi+i2hAX6wacjruuPTCvW+FgJk5i6/3TzLQHQBFy2y+X0T959L1ucZFZQE5KZYPDmwHvgHC92tbnf1eZZEregF4TwfGgE0sMJp5vNv/F1HAD8CYFk8mLOA4EADWAMb/ZbUus7iMjwIFLTuVIZ5MlIA/gIu4g0ocd3R62OP5IWAP8BVQuHLhEv8AIuT/hsL9HTAAAAAASUVORK5CYII=", "mimeType": "image/png", "sizes": ["32x32"] }])
}

#[event(fetch)]
async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    serve(req, env).await
}

async fn serve(mut req: Request, env: Env) -> Result<Response> {
    let path = req.url()?.path().to_owned();
    if path != "/mcp" {
        return json_status(
            &json_error_null(-32601, "method not found", "protocol"),
            404,
        );
    }
    match req.method() {
        Method::Post => {}
        // Streamable HTTP: no SSE listener on GET; POST is the only input.
        _ => return Ok(Response::empty()?.with_status(405)),
    }

    let principal = match authenticate_request(&req, &env).await {
        Ok(principal) => principal,
        Err(error) => {
            return json_status(
                &json_error_null(error.rpc_code(), &error.to_string(), error.typed()),
                error.http_status(),
            );
        }
    };

    let body = req.text().await.unwrap_or_default();
    let message = match parse_client_msg(&body) {
        Ok(message) => message,
        Err(error) => {
            return json_status(
                &json_error_null(error.rpc_code(), &error.to_string(), error.typed()),
                error.http_status(),
            );
        }
    };

    let (id, method, params) = match message {
        // Notifications (including notifications/initialized) get 202, no body.
        ClientMsg::Notification { .. } => return Ok(Response::empty()?.with_status(202)),
        ClientMsg::Request { id, method, params } => (id, method, params),
    };

    match method.as_str() {
        "initialize" => json_ok(&rpc_result(
            &id,
            json!({
                "protocolVersion": match params.get("protocolVersion").and_then(Value::as_str) {
                    Some(version @ ("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05" | "2024-10-07")) => version,
                    _ => PROTOCOL_VERSION,
                },
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION, "icons": branding_icons() }
            }),
        )),
        "ping" => json_ok(&rpc_result(&id, json!({}))),
        "tools/list" => {
            let mut catalog = tool_catalog();
            if let Some(tools) = catalog["tools"].as_array_mut() {
                // ACCESS-001 §6: access-management tools are visible only
                // to the authenticated workshop steward; the OAuth consent
                // ceiling never implies steward authority.
                if !principal.workshop_steward {
                    tools.retain(|tool| {
                        tool.get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.starts_with("lantern_access_"))
                    });
                }
                let icons = branding_icons();
                for tool in tools {
                    tool["icons"] = icons.clone();
                }
            }
            json_ok(&rpc_result(&id, catalog))
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            match call_tool(&env, &principal, &name, &arguments).await {
                Ok(payload) => json_ok(&rpc_result(&id, tool_result(payload.to_string(), false))),
                Err(error) => {
                    // LK-021-B: authenticated tool-domain refusals
                    // (forbidden, not_found) surface as HTTP 200 +
                    // `result.isError` with the typed payload verbatim,
                    // so client SDKs show the model a typed denial instead
                    // of a transport exception or a misleading
                    // "Session terminated" label. Authentication (401),
                    // protocol, invalid-argument (400) and write-conflict
                    // (409) errors keep the documented typed JSON-RPC
                    // transport contract below.
                    if let Some(result) = domain_refusal_result(&error) {
                        json_ok(&rpc_result(&id, result))
                    } else {
                        // Documented contract (smoke): typed errors carry
                        // their HTTP status in the JSON-RPC error body.
                        json_status(
                            &rpc_error(&id, error.rpc_code(), &error.to_string(), error.typed()),
                            error.http_status(),
                        )
                    }
                }
            }
        }
        _ => json_status(&rpc_error(&id, -32601, "method not found", "protocol"), 404),
    }
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

async fn authenticate_request(
    req: &Request,
    env: &Env,
) -> std::result::Result<Principal, CoreError> {
    let header = req
        .headers()
        .get("authorization")
        .ok()
        .flatten()
        .unwrap_or_default();
    let token = header
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or(CoreError::Auth)?;
    // ACCESS-001 §6: the managed grant store is checked first and wins for
    // any identity it holds — a managed revoked credential or principal
    // denies here regardless of any deployment secret (no revival after
    // cutover). Fail closed on any D1 error: every tool needs D1 anyway,
    // so authentication never falls through to the secret registry when
    // the store cannot answer. The legacy registry below only runs
    // pre-cutover for digests absent from managed state.
    let digest = lantern_mcp_core::hex_digest(token.as_bytes());
    if let Some(principal) = managed_principal(env, &digest).await? {
        return Ok(principal);
    }
    // The dedicated deployment-proof credential stays reachable ACROSS the
    // cutover (contract §6: it remains isolated and cannot manage access —
    // fixed synthetic scope, workshop_steward=false, so the steward guard
    // keeps it off the management surface). It is checked before the
    // cutover deny so the deploy pipeline's proof keeps working after the
    // ordinary registry retires.
    if let Ok(proof_hash) = env.secret(DEPLOY_PROOF_HASH_SECRET)
        && let Ok(principal) = authenticate_deploy_proof(&proof_hash.to_string(), token)
    {
        return Ok(principal);
    }
    if cutover_active(env).await? {
        // Post-cutover the ordinary secret registry is retired: an
        // unmanaged ordinary bearer denies with no fallthrough — including
        // the enrollment secret (new identities bind through the managed
        // path or the owner migration, not the bootstrap registry).
        return Err(CoreError::Auth);
    }
    // Secret is a StringBinding: Display yields the value synchronously.
    let secret_text = env
        .secret(CREDENTIALS_SECRET)
        .map_err(|_| CoreError::Auth)?
        .to_string();
    let entries = load_credentials(&secret_text).map_err(|_| CoreError::Auth)?;
    if let Ok(principal) = authenticate(&entries, token) {
        return Ok(principal);
    }
    let project_secret = env
        .secret(PROJECT_CREDENTIALS_SECRET)
        .map_err(|_| CoreError::Auth)?
        .to_string();
    let project_entries = load_credentials(&project_secret).map_err(|_| CoreError::Auth)?;
    if let Ok(principal) = authenticate(&project_entries, token) {
        return Ok(principal);
    }
    let enrollment = env
        .secret(ENROLLMENT_CREDENTIALS_SECRET)
        .map_err(|_| CoreError::Auth)?;
    authenticate_enrollment(&enrollment.to_string(), token)
}

/// Managed credential lookup (ACCESS-001 §6): `Some(principal)` for an
/// active binding resolved from current D1 state (read primary, no cache),
/// `Ok(None)` when the digest is absent from managed state (the caller may
/// then fall through pre-cutover), and `Err` for a revoked binding or a
/// store failure — both deny. A revoked credential or principal can never
/// be revived by any deployment secret.
async fn managed_principal(
    env: &Env,
    digest: &str,
) -> std::result::Result<Option<Principal>, CoreError> {
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let Some(credential) = first_row(&d1, &store::access_credential_state(digest)).await? else {
        return Ok(None);
    };
    if credential.get("state").and_then(Value::as_str) != Some("active") {
        return Err(CoreError::Auth);
    }
    let name = credential
        .get("principal")
        .and_then(Value::as_str)
        .ok_or(CoreError::Auth)?;
    let Some(row) = first_row(&d1, &store::access_principal_state(name)).await? else {
        return Err(CoreError::Auth);
    };
    if row.get("state").and_then(Value::as_str) != Some("active") {
        return Err(CoreError::Auth);
    }
    let workshop_steward = row
        .get("workshop_steward")
        .and_then(Value::as_i64)
        .is_some_and(|flag| flag != 0);
    let grant_rows = d1_rows(env, &store::access_grants_for(name)).await?;
    let mut grants = Vec::with_capacity(grant_rows.len());
    for grant in &grant_rows {
        let scope_json = grant
            .get("scope_json")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::Storage("managed grant row missing scope".into()))?
            .to_owned();
        let can_read = grant
            .get("can_read")
            .and_then(Value::as_i64)
            .is_some_and(|flag| flag != 0);
        let can_write = grant
            .get("can_write")
            .and_then(Value::as_i64)
            .is_some_and(|flag| flag != 0);
        grants.push((scope_json, can_read, can_write));
    }
    Ok(Some(lantern_mcp_core::principal_from_managed_grants(
        name,
        workshop_steward,
        &grants,
    )?))
}

/// True only after the owner-authorised one-time cutover step has set the
/// schema_meta flag; a store failure fails closed (`Err`).
async fn cutover_active(env: &Env) -> std::result::Result<bool, CoreError> {
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    Ok(first_row(&d1, &store::access_cutover_flag())
        .await?
        .is_some())
}

fn authenticate_enrollment(secret: &str, token: &str) -> Result<Principal, CoreError> {
    let entries = load_credentials(secret).map_err(|_| CoreError::Auth)?;
    if entries.iter().any(|entry| entry.workshop_steward) {
        return Err(CoreError::Auth);
    }
    authenticate(&entries, token)
}

// ---------------------------------------------------------------------------
// Tool dispatch
// ---------------------------------------------------------------------------

async fn call_tool(
    env: &Env,
    principal: &Principal,
    name: &str,
    arguments: &Value,
) -> std::result::Result<Value, CoreError> {
    let tool =
        Tool::from_name(name).ok_or_else(|| CoreError::Invalid(format!("unknown tool: {name}")))?;

    match tool {
        Tool::AccessSet => {
            lantern_mcp_core::authorize(principal, tool, None)?;
            access_set(env, principal, arguments).await
        }
        Tool::AccessGet => {
            lantern_mcp_core::authorize(principal, tool, None)?;
            access_get(env, arguments).await
        }
        Tool::AccessList => {
            lantern_mcp_core::authorize(principal, tool, None)?;
            access_list(env, arguments).await
        }
        Tool::CredentialBind => {
            lantern_mcp_core::authorize(principal, tool, None)?;
            access_bind_credential(env, principal, arguments).await
        }
        Tool::Status => {
            // Scope-free, but still requires the read bit.
            lantern_mcp_core::authorize(principal, tool, None)?;
            let d1 = env
                .d1(D1_BINDING)
                .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
            let row = d1
                .prepare(SCHEMA_VERSION_SQL)
                .first::<Value>(None)
                .await
                .map_err(classify_any)?;
            Ok(json!({
                "server": SERVER_NAME,
                "version": SERVER_VERSION,
                "protocol": PROTOCOL_VERSION,
                "schema_version": row.as_ref().and_then(|v| v.get("value")).cloned().unwrap_or(Value::Null),
                "writer": "lighting-worker (D1 batch)",
                "legacy_native_write_path": false
            }))
        }
        Tool::Search => {
            let args = parse_search(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            let rows = read_primary_recall(env, &scope_hash, &args.query, None).await?;
            let mut capped = rows.capped();
            let mut ranked = rank_recall_with_named(
                recall_candidates(&rows.beliefs, &rows.notes),
                recall_candidates(&[], &rows.named),
                rows.matched_by,
                &args.query,
            );
            let mut fuzzy_fallback = false;
            // Typo tolerance only after the exact pass found nothing, through
            // the same scoped statement and row clamp.
            if ranked.is_empty() && rows.matched_by != NamedRecallMatch::SourceId {
                let probe = fuzzy_probe_patterns(&args.query);
                if !probe.is_empty() {
                    let probe_beliefs = d1_rows(
                        env,
                        &store::search_beliefs(&scope_hash, &probe, store::MAX_CANDIDATES),
                    )
                    .await?;
                    let probe_notes = d1_rows(
                        env,
                        &store::search_memory_notes(&scope_hash, &probe, store::MAX_CANDIDATES),
                    )
                    .await?;
                    let probe_ranked = rank_recall_fuzzy(
                        recall_candidates(&probe_beliefs, &probe_notes),
                        &args.query,
                    );
                    if !probe_ranked.is_empty() {
                        ranked = probe_ranked;
                        capped |= lanes_capped(&probe_beliefs, &probe_notes);
                        fuzzy_fallback = true;
                    }
                }
            }
            let candidate_count = ranked.len();
            let results: Vec<Value> = ranked
                .into_iter()
                .take(args.limit)
                .map(|scored| recall_item_json(&scored))
                .collect();
            Ok(json!({
                "results": results,
                "count": results.len(),
                "candidate_count": candidate_count,
                "truncated": candidate_count > results.len(),
                "lanes_capped": capped,
                "fuzzy_fallback": fuzzy_fallback,
                "named_candidates": rows.named.len(),
                "named_ambiguous": rows.named.len() > 1,
                "ranking": rows.ranking(),
                "lanes": rows.lanes(),
                "scope_hash": scope_hash
            }))
        }
        Tool::Context => {
            let args = parse_context(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            let window = recorded_window(&args.window);
            let rows = read_primary_recall(env, &scope_hash, &args.query, window.as_ref()).await?;
            let mut pack = assemble_context_with_named(
                recall_candidates(&rows.beliefs, &rows.notes),
                recall_candidates(&[], &rows.named),
                rows.matched_by,
                &args.query,
                args.item_budget,
                args.token_budget,
            );
            let mut fuzzy_fallback = false;
            let mut capped = rows.capped();
            // Exact pass first. Typo tolerance is attempted ONLY when that pass
            // produced no items, and it re-reads the same scope, the same
            // archived/stale filters and the same row clamp through a wider
            // prefix probe — it never widens authorisation.
            if pack.no_match() && rows.matched_by != NamedRecallMatch::SourceId {
                let probe = fuzzy_probe_patterns(&args.query);
                if !probe.is_empty() {
                    let probe_beliefs = d1_rows(
                        env,
                        &store::search_beliefs_between(
                            &scope_hash,
                            &probe,
                            store::MAX_CANDIDATES,
                            window.as_ref(),
                        ),
                    )
                    .await?;
                    let probe_notes = d1_rows(
                        env,
                        &store::search_memory_notes_between(
                            &scope_hash,
                            &probe,
                            store::MAX_CANDIDATES,
                            window.as_ref(),
                        ),
                    )
                    .await?;
                    let candidates = recall_candidates(&probe_beliefs, &probe_notes);
                    capped |= lanes_capped(&probe_beliefs, &probe_notes);
                    let (fallback_pack, used) = assemble_context_fallback(
                        candidates.clone(),
                        &args.query,
                        args.item_budget,
                        args.token_budget,
                    );
                    if used && !fallback_pack.no_match() {
                        pack = fallback_pack;
                        fuzzy_fallback = true;
                    }
                }
            }
            let items: Vec<Value> = pack.items.iter().map(recall_item_json).collect();
            Ok(json!({
                "items": items,
                "count": items.len(),
                "estimated_tokens": pack.estimated_tokens,
                "truncated": pack.truncated,
                "candidate_count": pack.candidate_count,
                "no_match": pack.no_match(),
                "lanes_capped": capped,
                "fuzzy_fallback": fuzzy_fallback,
                "recorded_after": args.window.as_ref().and_then(|w| w.after.clone()),
                "recorded_before": args.window.as_ref().and_then(|w| w.before.clone()),
                "named_candidates": rows.named.len(),
                "named_ambiguous": rows.named.len() > 1,
                "ranking": rows.ranking(),
                "lanes": rows.lanes(),
                "scope_hash": scope_hash
            }))
        }

        Tool::Why => {
            let args = parse_why(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            let rows = d1_rows(env, &store::belief_detail(&args.belief_id, &scope_hash)).await?;
            let belief = rows.first().cloned().ok_or(CoreError::NotFound)?;
            let revisions = d1_rows(env, &store::belief_revisions(&args.belief_id, 64)).await?;
            let current = belief.get("updated_at").cloned().unwrap_or(Value::Null);
            Ok(json!({
                "belief": {
                    "belief_id": belief.get("id"),
                    "scope": belief.get("scope"),
                    "subject_key": belief.get("subject_key"),
                    "predicate_key": belief.get("predicate_key"),
                    "current_value": belief.get("current_value"),
                    "state": belief.get("state"),
                    "stale": belief.get("stale"),
                    "current_revision": current,
                    "payload": belief.get("payload")
                },
                "lineage": revisions,
                "next_correction_target": {
                    "belief_id": belief.get("id"),
                    "expected_revision": current
                }
            }))
        }
        Tool::Correct => {
            let args = parse_correct(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            correct(env, principal, args).await
        }

        Tool::Remember => {
            let args = parse_remember(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            remember(env, principal, args).await
        }
        Tool::GetSource => {
            let args = parse_get_source(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            let rows = d1_rows(env, &store::source_bytes(&args.source_id, &scope_hash)).await?;
            let row = rows.first().cloned().ok_or(CoreError::NotFound)?;
            let content = row
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // No offset/max_bytes means the whole exact byte string, exactly as
            // before EW5. With them, the span is byte-bounded, cut on a UTF-8
            // boundary, and reports where to resume.
            let span = match args.max_bytes {
                Some(max_bytes) => Some(source_span(
                    content,
                    args.offset.unwrap_or_default(),
                    max_bytes,
                )),
                None => None,
            };
            let body = match &span {
                Some(span) => span.text.clone(),
                None => content.to_owned(),
            };
            Ok(json!({
                "source": {
                    "source_id": row.get("id"),
                    "kind": row.get("kind"),
                    "fingerprint": row.get("fingerprint"),
                    "created_at": row.get("created_at"),
                    "content": body,
                    "content_bytes": content.len(),
                    "span_start": span.as_ref().map(|span| span.span_start),
                    "span_end": span.as_ref().map(|span| span.span_end),
                    "next_offset": span.as_ref().and_then(|span| span.next_offset),
                    "truncated": span.as_ref().map(|span| span.truncated).unwrap_or(false)
                },
                "scope_hash": scope_hash
            }))
        }
        Tool::GetSection => {
            let args = parse_get_section(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            // Same scope-confined exact-bytes read as lantern_get_source:
            // a source with no note in this scope is NotFound, never a
            // cross-scope oracle. Heading matching runs on the fetched
            // bytes via the shared native outline parser (mcp-core).
            let rows = d1_rows(env, &store::source_bytes(&args.source_id, &scope_hash)).await?;
            let row = rows.first().cloned().ok_or(CoreError::NotFound)?;
            let content = row
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let hits = find_sections(content, &args.heading);
            // Aggregate budget lives in mcp-core (pure, unit-tested):
            // total section text is capped regardless of duplicate count,
            // cuts and omissions are disclosed, and every next_offset is
            // absolute in this source for lantern_get_source continuation.
            let plan = plan_sections(content, &hits, args.max_bytes);
            let sections: Vec<Value> = plan
                .sections
                .iter()
                .map(|section| {
                    json!({
                        "heading": section.hit.heading,
                        "level": section.hit.level,
                        "start_byte": section.hit.start_byte,
                        "end_byte": section.hit.end_byte,
                        "text": section.text,
                        "truncated": section.truncated,
                        "next_offset": section.next_offset,
                    })
                })
                .collect();
            Ok(json!({
                "source_id": args.source_id,
                "heading": args.heading,
                "matches": hits.len(),
                "match_cap_reached": hits.len() >= lantern_mcp_core::MAX_SECTION_MATCHES,
                "ambiguous": hits.len() > 1,
                "budget_truncated": plan.budget_truncated,
                "omitted_sections": plan.omitted_sections,
                "total_bytes_returned": plan.total_bytes,
                "sections": sections,
                "scope_hash": scope_hash
            }))
        }
        Tool::ListNotes => {
            let args = parse_list_notes(arguments)?;
            lantern_mcp_core::authorize(principal, tool, Some(&args.scope))?;
            let scope_hash = lighting_core::scope_hash(&args.scope);
            let window = recorded_window(&args.window);
            // Optional scoped content filter: same bounds, same ordering as
            // the plain list, so notes older than the newest page stay
            // reachable without widening any read. The recorded-time window
            // narrows the same bounded read; it cannot resurrect an archived
            // note, because archived = 0 is applied first.
            let statement = match &args.query {
                Some(query) => {
                    let pattern = format!("%{}%", escape_like(query));
                    store::search_memory_notes_between(
                        &scope_hash,
                        &[pattern],
                        args.limit,
                        window.as_ref(),
                    )
                }
                None => store::memory_note_list_between(&scope_hash, args.limit, window.as_ref()),
            };
            let rows = d1_rows(env, &statement).await?;
            let notes: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "note_id": row.get("id"),
                        "content": row.get("content"),
                        "created_at": row.get("created_at"),
                        "source_id": row.get("source_id")
                    })
                })
                .collect();
            Ok(json!({
                "notes": notes,
                "count": notes.len(),
                "query": args.query,
                "recorded_after": args.window.as_ref().and_then(|w| w.after.clone()),
                "recorded_before": args.window.as_ref().and_then(|w| w.before.clone()),
                "scope_hash": scope_hash
            }))
        }
    }
}

/// Translate the validated recall window into the storage shape.
///
/// Absent window stays absent: an unrequested filter must not become an empty
/// range, which would silently return nothing.
fn recorded_window(
    window: &Option<lantern_mcp_core::RecordedWindowArgs>,
) -> Option<store::RecordedWindow> {
    window.as_ref().map(|window| store::RecordedWindow {
        after: window.after.clone(),
        before: window.before.clone(),
    })
}

struct HostedRecallRows {
    beliefs: Vec<Value>,
    notes: Vec<Value>,
    /// True when any per-pattern notes fetch returned its full quota, so
    /// union members beyond the quota were never read. Disclosed via
    /// `lanes_capped` exactly like a saturated combined fetch.
    notes_capped: bool,
    named: Vec<Value>,
    matched_by: NamedRecallMatch,
}

impl HostedRecallRows {
    fn capped(&self) -> bool {
        lanes_capped(&self.beliefs, &self.notes)
            || self.notes_capped
            || (matches!(
                self.matched_by,
                NamedRecallMatch::Title | NamedRecallMatch::Alias
            ) && self.named.len() >= store::MAX_TITLE_CANDIDATES)
    }

    fn ranking(&self) -> &'static str {
        match self.matched_by {
            NamedRecallMatch::SourceId => "exact source ID in the requested scope",
            NamedRecallMatch::Alias => {
                "explicit source alias in the requested scope; multiple matches are ambiguous and newest-first is not canonicality"
            }
            NamedRecallMatch::Title => {
                "bounded scoped title matches and token overlap (not native compile_select parity)"
            }
        }
    }

    fn lanes(&self) -> &[&str] {
        match self.matched_by {
            NamedRecallMatch::SourceId => &["source-id"],
            NamedRecallMatch::Alias => &["source-alias"],
            NamedRecallMatch::Title => &["typed-belief", "ordinary-note", "source-title"],
        }
    }
}

/// The caller has already authorised this exact scope. A complete source ID
/// uses one scoped read and never falls back to body matches for that handle.
/// Precedence is SourceId > Alias > Title: an explicit alias hit is likewise
/// the whole named lane, so a registered name never competes with body or
/// title guesses.
async fn read_primary_recall(
    env: &Env,
    scope_hash: &str,
    query: &str,
    window: Option<&store::RecordedWindow>,
) -> std::result::Result<HostedRecallRows, CoreError> {
    if let Some(id) = recall_source_id(query) {
        return Ok(HostedRecallRows {
            beliefs: Vec::new(),
            notes: Vec::new(),
            notes_capped: false,
            named: d1_rows(env, &store::note_by_source_id(scope_hash, &id, window)).await?,
            matched_by: NamedRecallMatch::SourceId,
        });
    }
    // Explicit alias next: an exact, in-scope pointer. One indexed point
    // lookup (no title/body scan); a hit is the whole named lane — no body
    // lanes and no title read. Any token count is eligible because the
    // match is exact equality, unlike the token-gated title cue below.
    let alias_cue = query
        .trim()
        .trim_matches('"')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !alias_cue.is_empty() && alias_cue.chars().count() <= store::MAX_ALIAS_CHARS {
        // Migration 0005 must be applied before this worker (see the
        // migration header): a missing `source_alias` table fails the
        // search closed with an explicit message, never a silent miss.
        let aliases = d1_rows(
            env,
            &store::search_note_aliases(scope_hash, &alias_cue, window),
        )
        .await
        .map_err(|error| {
            let detail = format!("{error} {error:?}");
            if detail.contains("source_alias") || detail.contains("no such table") {
                CoreError::Storage(
                    "source_alias schema missing: apply migration 0005 before \
                     deploying this worker (alias lane is fail-closed)"
                        .into(),
                )
            } else {
                error
            }
        })?;
        if !aliases.is_empty() {
            return Ok(HostedRecallRows {
                beliefs: Vec::new(),
                notes: Vec::new(),
                notes_capped: false,
                named: aliases,
                matched_by: NamedRecallMatch::Alias,
            });
        }
    }
    let patterns = lantern_mcp_core::recall_query_patterns(query);
    let beliefs = d1_rows(
        env,
        &store::search_beliefs_between(scope_hash, &patterns, store::MAX_CANDIDATES, window),
    )
    .await?;
    // Ordinary notes only: per-pattern quota fetch (LK-12B measured, see
    // heldout_recall_bench). A single newest-first OR fetch lets newer
    // distractors sharing common tokens crowd out a target whose unique
    // token matches almost nothing else; giving each pattern an equal
    // share of the same total budget rescues that case at rank 1 while
    // leaving the all-patterns-shared case honestly capped (disclosed
    // via notes_capped/lanes_capped, never silently complete).
    let quota = lantern_mcp_core::recall_pattern_quota(patterns.len(), store::MAX_CANDIDATES);
    let mut notes: Vec<Value> = Vec::new();
    let mut seen_notes = std::collections::HashSet::new();
    let mut notes_capped = false;
    for pattern in &patterns {
        let rows = d1_rows(
            env,
            &store::search_memory_notes_between(
                scope_hash,
                std::slice::from_ref(pattern),
                quota,
                window,
            ),
        )
        .await?;
        if quota > 0 && rows.len() >= quota {
            notes_capped = true;
        }
        for row in rows {
            if seen_notes.insert(text_field(&row, "id")) {
                notes.push(row);
            }
        }
    }
    // No extra title read for single-word, empty or sentence-length cues.
    let cue = query
        .trim()
        .trim_matches('"')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let named =
        if cue.chars().count() <= 120 && lighting_core::lexical::context_tokens(&cue).len() >= 2 {
            d1_rows(env, &store::search_note_titles(scope_hash, &cue, window)).await?
        } else {
            Vec::new()
        };
    Ok(HostedRecallRows {
        beliefs,
        notes,
        notes_capped,
        named,
        matched_by: NamedRecallMatch::Title,
    })
}

fn text_field(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// True when either lane returned its full cap, so matches ordered beyond the
/// cap were never scored. `candidate_count` is post-cap; this flag says so
/// instead of letting a bounded read look like a complete one.
fn lanes_capped(belief_rows: &[Value], note_rows: &[Value]) -> bool {
    belief_rows.len() >= store::MAX_CANDIDATES || note_rows.len() >= store::MAX_CANDIDATES
}

/// One typed candidate list assembled from a belief lane and a note lane.
fn recall_candidates(belief_rows: &[Value], note_rows: &[Value]) -> Vec<RecallCandidate> {
    let mut candidates = Vec::with_capacity(belief_rows.len() + note_rows.len());
    for row in belief_rows {
        candidates.push(RecallCandidate::belief(
            text_field(row, "id"),
            text_field(row, "payload"),
            text_field(row, "updated_at"),
        ));
    }
    for row in note_rows {
        candidates.push(RecallCandidate::note(
            text_field(row, "id"),
            text_field(row, "content"),
            text_field(row, "created_at"),
            text_field(row, "source_id"),
        ));
    }
    candidates
}

/// One ranked item as JSON. A belief exposes the correction target
/// (`belief_id` + `current_revision`); an ordinary note exposes its exact
/// `source_id` handle. `kind` keeps the two epistemically distinct, and
/// nothing here promotes a note to a claim or a belief.
fn recall_item_json(scored: &ScoredRecall) -> Value {
    let candidate = &scored.candidate;
    let mut reasons = vec![format!("lexical-match:{}", scored.score)];
    if let Some(matched_by) = scored.named_match {
        let reason = match matched_by {
            NamedRecallMatch::Title => "literal-source-title",
            NamedRecallMatch::SourceId => "exact-source-id",
            NamedRecallMatch::Alias => "explicit-source-alias",
        };
        reasons.insert(0, reason.to_owned());
    }
    // Discovery, not hydration: a bounded preview travels here, and the full
    // bytes stay reachable through the item's own handle (a note's
    // `source_id` resolves through lantern_get_source). `payload_truncated`
    // and `content_chars` make the difference explicit instead of leaving a
    // caller to guess whether the payload is complete.
    let preview = scored.preview();
    let match_kind = if scored.fuzzy { "fuzzy" } else { "exact" };
    match candidate.kind {
        RecallKind::Belief => json!({
            "kind": "belief",
            "belief_id": candidate.id,
            "note_id": Value::Null,
            "source_id": Value::Null,
            "current_revision": candidate.revision,
            "payload": preview.text,
            "payload_truncated": preview.truncated,
            "content_chars": preview.total_chars,
            "score": scored.score,
            "reasons": reasons,
            "match_kind": match_kind
        }),
        RecallKind::Note => json!({
            "kind": "note",
            "belief_id": Value::Null,
            "note_id": candidate.id,
            "source_id": candidate.source_id,
            "current_revision": candidate.revision,
            "payload": preview.text,
            "payload_truncated": preview.truncated,
            "content_chars": preview.total_chars,
            "score": scored.score,
            "reasons": reasons,
            "match_kind": match_kind
        }),
    }
}

/* Q17 hosted capture: ordinary remember. Source row is content-addressed
 * (first 32 hex of the content hash), so identical bytes resolve to one row
 * across scopes; visibility stays scope-confined through the memory_item
 * join in source_bytes. The memory row and receipt are per-write identity
 * (composite key), so replays return the original receipt instead of
 * duplicating. No claim, episode or belief row is written here by
 * construction -- a note can never silently become a verified claim. */
async fn remember(
    env: &Env,
    principal: &Principal,
    args: lantern_mcp_core::RememberArgs,
) -> std::result::Result<Value, CoreError> {
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let scope_hash = lighting_core::scope_hash(&args.scope);
    let composite =
        store::idempotency_composite_key(&principal.principal, &scope_hash, &args.idempotency_key);
    let envelope = store::WRITE_ENVELOPE_VERSION;
    let content_hash = sha256_hex(&args.content);
    let hash = remember_payload_hash(envelope, &composite, &content_hash);
    let source_id: String = content_hash.chars().take(32).collect();

    // 1. Replay check: exact key + same payload -> original receipt back.
    if let Some(row) = first_row(&d1, &store::lookup_remember(&composite)).await? {
        return replay_response(row, &hash);
    }

    // 2. One atomic batch: source (idempotent), note, receipt.
    let now_ms = Date::now().as_millis() as i64;
    let accepted_at = canonical_from_millis(now_ms);
    let memory_id = deterministic_id("memory", &composite, &hash);
    let receipt_id = deterministic_id("receipt", &composite, &hash);
    let result_json = json!({
        "receipt_id": receipt_id,
        "source_id": source_id,
        "memory_id": memory_id,
        "envelope_version": envelope,
        "accepted_at": accepted_at,
        "scope_hash": scope_hash,
        "replayed": false
    })
    .to_string();

    let remember = store::RememberInput {
        source_id: source_id.clone(),
        memory_id,
        principal: principal.principal.clone(),
        scope_hash: scope_hash.clone(),
        actor: principal.principal.clone(),
        content: args.content.clone(),
        fingerprint: content_hash.clone(),
        payload_hash: hash.clone(),
        receipt_id,
        accepted_at,
        result_json: result_json.clone(),
        idempotency_key: args.idempotency_key.clone(),
    };
    let statements = store::build_remember_batch(&remember).map_err(from_batch_refusal)?;

    let mut prepared = Vec::with_capacity(statements.len());
    for statement in &statements {
        prepared.push(bind_statement(&d1, statement)?);
    }
    match d1.batch(prepared).await {
        // The receipt already carries scope_hash (built above), so fresh and
        // replayed responses have identical shape apart from `replayed`.
        Ok(_) => serde_json::from_str(&result_json)
            .map_err(|_| CoreError::Storage("receipt serialization".into())),
        Err(error) => {
            let classified = classify_any(error);
            if classified == CoreError::IdempotencyConflict {
                // Lost a race on the same key: return the winner's receipt.
                if let Some(row) = first_row(&d1, &store::lookup_remember(&composite)).await? {
                    return replay_response(row, &hash);
                }
            }
            Err(classified)
        }
    }
}

async fn correct(
    env: &Env,
    principal: &Principal,
    args: lantern_mcp_core::CorrectArgs,
) -> std::result::Result<Value, CoreError> {
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let scope_hash = lighting_core::scope_hash(&args.scope);
    let composite =
        store::idempotency_composite_key(&principal.principal, &scope_hash, &args.idempotency_key);
    let envelope = store::WRITE_ENVELOPE_VERSION;
    let hash = payload_hash(
        envelope,
        &composite,
        &args.belief_id,
        &args.expected_revision,
        &args.new_value,
    );

    // 1. Replay check: exact key + same payload -> original receipt back.
    if let Some(row) = first_row(&d1, &store::lookup_idempotency(&composite)).await? {
        return replay_response(row, &hash);
    }

    // 2. Point read (scope-confined): target must exist in this scope.
    let belief = first_row(&d1, &store::belief_detail(&args.belief_id, &scope_hash))
        .await?
        .ok_or(CoreError::NotFound)?;
    let current_revision = belief
        .get("updated_at")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    // Fast typed 409 here; the DB trigger remains the authority for races
    // between this read and the batch.
    if current_revision != args.expected_revision {
        return Err(CoreError::RevisionConflict);
    }

    // 3. One atomic batch: guard insert, projection advance, idempotency
    //    receipt, mutation receipt — all or nothing via D1 batch().
    let now_ms = Date::now().as_millis() as i64;
    let accepted_at = canonical_from_millis(now_ms);
    let new_token = advance_token(&args.expected_revision, now_ms);
    let merged_payload = merge_belief_payload(
        belief
            .get("payload")
            .and_then(Value::as_str)
            .unwrap_or("{}"),
        &args.new_value,
    );
    let receipt_id = deterministic_id("receipt", &composite, &hash);
    let revision_id = deterministic_id("revision", &composite, &hash);
    let result_json = json!({
        "receipt_id": receipt_id,
        "belief_id": args.belief_id,
        "current_revision": new_token,
        "value": args.new_value,
        "envelope_version": envelope,
        "accepted_at": accepted_at,
        "scope_hash": scope_hash,
        "replayed": false
    })
    .to_string();

    let correction = store::KeyedCorrection {
        revision_id,
        target_belief_id: args.belief_id.clone(),
        expected_revision: args.expected_revision.clone(),
        new_revision: new_token.clone(),
        new_value: args.new_value.clone(),
        revision_payload: json!({ "actor": principal.principal, "accepted_at": accepted_at })
            .to_string(),
        belief_payload: merged_payload,
        principal: principal.principal.clone(),
        scope_hash: scope_hash.clone(),
        idempotency_key: args.idempotency_key.clone(),
        payload_hash: hash.clone(),
        receipt_id,
        accepted_at,
        result_json: result_json.clone(),
    };
    let statements = store::build_correction_batch(&correction).map_err(from_batch_refusal)?;

    let mut prepared = Vec::with_capacity(statements.len());
    for statement in &statements {
        prepared.push(bind_statement(&d1, statement)?);
    }
    match d1.batch(prepared).await {
        // The receipt already carries scope_hash (built above), so fresh and
        // replayed responses have identical shape apart from `replayed`.
        Ok(_) => serde_json::from_str(&result_json)
            .map_err(|_| CoreError::Storage("receipt serialization".into())),
        Err(error) => {
            let classified = classify_any(error);
            if classified == CoreError::IdempotencyConflict {
                // Lost a race on the same key: return the winner's receipt.
                if let Some(row) = first_row(&d1, &store::lookup_idempotency(&composite)).await? {
                    return replay_response(row, &hash);
                }
            }
            Err(classified)
        }
    }
}

fn replay_response(row: Value, hash: &str) -> std::result::Result<Value, CoreError> {
    let stored_hash = row
        .get("payload_hash")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if stored_hash != hash {
        return Err(CoreError::IdempotencyConflict);
    }
    let mut stored: Value = row
        .get("result_json")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(json!({}));
    if let Some(object) = stored.as_object_mut() {
        object.insert("replayed".into(), json!(true));
    }
    Ok(stored)
}

/// ACCESS-001 §6 `lantern_access_set` (binding split, Lucy HOLD
/// 2026-12-06): steward-only CONVERSATIONAL grant mutation — state and
/// per-scope grants only. No credential material, no digest outputs and
/// no role mutation; credential lifecycle lives on
/// `lantern_access_bind_credential`. Revision-CAS guarded, idempotent on
/// (caller principal, "access_set", idempotency key). The receipt is
/// byte-stable for replay and verified against a live readback before
/// the result is claimed.
async fn access_set(
    env: &Env,
    caller: &Principal,
    arguments: &Value,
) -> std::result::Result<Value, CoreError> {
    let args: lantern_mcp_core::AccessSetArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| CoreError::Invalid(format!("access_set args: {error}")))?;
    let name = args.principal.trim();
    if name.is_empty() || name.len() > 128 || name.contains('|') {
        return Err(CoreError::Invalid(
            "principal must be 1..=128 chars without '|'".into(),
        ));
    }
    if args.idempotency_key.is_empty()
        || args.idempotency_key.len() > 128
        || args.idempotency_key.contains('|')
    {
        return Err(CoreError::Invalid(
            "idempotency_key must be 1..=128 chars without '|'".into(),
        ));
    }
    if let Some(state) = &args.state
        && state != "active"
        && state != "revoked"
    {
        return Err(CoreError::Invalid(
            "state must be 'active' or 'revoked'".into(),
        ));
    }
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;

    // Canonical, deduplicated grant set: exact single project scopes only
    // (one operator-bound tenant), stored as canonical sorted-key JSON.
    let mut grants: Vec<(String, bool, bool)> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for grant in &args.grants {
        let normalised = lighting_core::normalize_scope(&grant.scope)
            .map_err(|error| CoreError::Invalid(format!("scope: {error}")))?;
        if normalised.len() != 1 || !normalised.contains_key("project") {
            return Err(CoreError::Invalid(
                "access grants are single project scopes".into(),
            ));
        }
        let scope_json = serde_json::to_string(&normalised)
            .map_err(|_| CoreError::Storage("scope serialisation".into()))?;
        if !seen.insert(scope_json.clone()) {
            return Err(CoreError::Invalid(format!(
                "duplicate grant scope: {scope_json}"
            )));
        }
        grants.push((scope_json, grant.can_read, grant.can_write));
    }
    grants.sort_by(|a, b| a.0.cmp(&b.0));

    let composite = store::access_idempotency_composite_key(
        &caller.principal,
        "access_set",
        &args.idempotency_key,
    );
    // Payload hash covers only the conversational facts: principal, state,
    // grant set, revision. No credential material of any kind.
    let digest_binding = format!(
        "{name}|{}|{}|{}",
        args.state.as_deref().unwrap_or(""),
        args.revision,
        grants
            .iter()
            .map(|(scope, read, write)| format!("{scope}:{read}{write}"))
            .collect::<Vec<_>>()
            .join(","),
    );
    let hash = remember_payload_hash(
        ACCESS_ENVELOPE_VERSION,
        &composite,
        &sha256_hex(&digest_binding),
    );

    if let Some(row) = first_row(&d1, &store::access_receipt_lookup(&composite)).await? {
        return access_replay(&row, &hash);
    }

    // Fresh principals start at revision zero.
    let current = first_row(&d1, &store::access_principal_state(name)).await?;
    let (create, stored_revision, stored_state, stored_steward) = match &current {
        None => (true, 0_i64, "active", false),
        Some(row) => {
            let revision = row.get("revision").and_then(Value::as_i64).unwrap_or(-1);
            let state = row.get("state").and_then(Value::as_str).unwrap_or("");
            let steward = row
                .get("workshop_steward")
                .and_then(Value::as_i64)
                .is_some_and(|flag| flag != 0);
            (false, revision, state, steward)
        }
    };
    if stored_revision != args.revision {
        return access_replay_or_refuse(&d1, &composite, &hash, CoreError::RevisionConflict).await;
    }
    refuse_steward_target(stored_steward)?;
    if create {
        protect_legacy_stewards(env, name, &[])?;
    }
    if !create && stored_state != "active" && args.state.as_deref() != Some("active") {
        return Err(CoreError::Forbidden(
            "principal is revoked; regrant requires explicit state=active".into(),
        ));
    }

    let revision = next_access_revision(args.revision)?;
    // 3. Deterministic receipt: the batch applies exactly these facts or
    //    nothing at all. Grant-only shape: no credential digests, no role.
    let accepted_at = canonical_from_millis(Date::now().as_millis() as i64);
    let receipt_id = deterministic_id("access-receipt", &composite, &hash);
    let final_state = args
        .state
        .clone()
        .unwrap_or_else(|| stored_state.to_owned());
    let result = json!({
        "principal": name,
        "state": final_state,
        "revision": revision,
        "receipt_id": receipt_id,
        "envelope_version": ACCESS_ENVELOPE_VERSION,
        "accepted_at": accepted_at,
        "replayed": false,
        "grants": grants
            .iter()
            .map(|(scope_json, can_read, can_write)| json!({
                "scope": serde_json::from_str::<Value>(scope_json).unwrap_or(Value::Null),
                "can_read": can_read,
                "can_write": can_write,
            }))
            .collect::<Vec<_>>(),
    });
    let result_json = result.to_string();

    // 4. One atomic batch: CAS guard, grant replacement, receipt — all or
    //    nothing via D1 batch(). Credentials are untouched here.
    let input = store::AccessMutationInput {
        receipt_key: composite,
        request_kind: "access_set".to_owned(),
        payload_hash: hash,
        cas_nonce: access_attempt_nonce(),
        accepted_at,
        principal: name.to_owned(),
        expected_revision: args.revision,
        create_principal: create,
        set_state: args.state.clone(),
        grants,
        bind_credentials: Vec::new(),
        revoke_credentials: Vec::new(),
        result_json,
    };
    apply_access_mutation(&d1, &input, &final_state).await
}

/// ACCESS-001 §6 dedicated credential-binding surface (Lucy HOLD
/// 2026-12-06): steward-only and DIGEST-ONLY — arguments carry 64-hex
/// SHA-256 digests; raw vault-held bearer material never enters model
/// arguments, the wire, or storage. Revision-CAS guarded, idempotent on
/// (caller principal, "access_bind", key). Never mutates grants or role;
/// grant state is preserved verbatim across a bind. A revoked digest can
/// never be rebindable (primary-key collision fails the whole batch).
async fn access_bind_credential(
    env: &Env,
    caller: &Principal,
    arguments: &Value,
) -> std::result::Result<Value, CoreError> {
    if arguments.get("inspect_digests").is_some() {
        return access_inspect_credentials(env, arguments).await;
    }
    let args: lantern_mcp_core::CredentialBindArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| CoreError::Invalid(format!("bind args: {error}")))?;
    let name = args.principal.trim();
    if name.is_empty() || name.len() > 128 || name.contains('|') {
        return Err(CoreError::Invalid(
            "principal must be 1..=128 chars without '|'".into(),
        ));
    }
    if args.idempotency_key.is_empty()
        || args.idempotency_key.len() > 128
        || args.idempotency_key.contains('|')
    {
        return Err(CoreError::Invalid(
            "idempotency_key must be 1..=128 chars without '|'".into(),
        ));
    }
    // Digest-only wire: exactly 64 lowercase hex chars. Anything else —
    // including a raw bearer — is refused before any SQL.
    let mut bind_digests = args.bind_digests.clone();
    let mut revoke_digests = args.revoke_digests.clone();
    validate_access_digests(bind_digests.iter().chain(&revoke_digests))?;
    bind_digests.sort();
    bind_digests.dedup();
    revoke_digests.sort();
    revoke_digests.dedup();
    if bind_digests.is_empty() && revoke_digests.is_empty() {
        return Err(CoreError::Invalid(
            "bind_digests or revoke_digests is required".into(),
        ));
    }
    if bind_digests
        .iter()
        .any(|digest| revoke_digests.contains(digest))
    {
        return Err(CoreError::Invalid(
            "a digest cannot be bound and revoked in one mutation".into(),
        ));
    }
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;

    let composite = store::access_idempotency_composite_key(
        &caller.principal,
        "access_bind",
        &args.idempotency_key,
    );
    let binding = format!(
        "{name}|{}|{}|{}",
        bind_digests.join(","),
        revoke_digests.join(","),
        args.revision
    );
    let hash = remember_payload_hash(ACCESS_ENVELOPE_VERSION, &composite, &sha256_hex(&binding));

    if let Some(row) = first_row(&d1, &store::access_receipt_lookup(&composite)).await? {
        return access_replay(&row, &hash);
    }

    // 2. CAS pre-check: the principal must exist and be active; binding
    //    never creates identities and never works on a revoked one.
    let current = first_row(&d1, &store::access_principal_state(name))
        .await?
        .ok_or(CoreError::NotFound)?;
    let stored_revision = current
        .get("revision")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let stored_state = current
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let stored_steward = current
        .get("workshop_steward")
        .and_then(Value::as_i64)
        .is_some_and(|flag| flag != 0);
    if stored_revision != args.revision {
        return access_replay_or_refuse(&d1, &composite, &hash, CoreError::RevisionConflict).await;
    }
    refuse_steward_target(stored_steward)?;
    if stored_state != "active" {
        return Err(CoreError::Forbidden(
            "principal is revoked; regrant via access_set state=active before rebinding".into(),
        ));
    }

    if !bind_digests.is_empty() {
        protect_legacy_stewards(env, name, &bind_digests)?;
        if let Ok(proof_hash) = env.secret(DEPLOY_PROOF_HASH_SECRET)
            && bind_digests
                .iter()
                .any(|digest| digest.eq_ignore_ascii_case(proof_hash.to_string().trim()))
        {
            return Err(CoreError::Forbidden(
                "deployment proof credential is reserved".into(),
            ));
        }
    }
    for digest in &revoke_digests {
        let row = first_row(&d1, &store::access_credential_state(digest)).await?;
        if access_binding_state(row.as_ref(), name) != "active" {
            return access_replay_or_refuse(
                &d1,
                &composite,
                &hash,
                CoreError::Forbidden(
                    "credential is not an active binding of this principal".into(),
                ),
            )
            .await;
        }
    }

    let grants = access_grant_values(&d1_rows(env, &store::access_grants_for(name)).await?)?;

    let revision = next_access_revision(args.revision)?;
    // 4. Deterministic receipt: dedicated-surface shape (digest outputs
    //    live HERE, never on the conversational access_set).
    let accepted_at = canonical_from_millis(Date::now().as_millis() as i64);
    let receipt_id = deterministic_id("access-receipt", &composite, &hash);
    let result = json!({
        "principal": name,
        "revision": revision,
        "receipt_id": receipt_id,
        "envelope_version": ACCESS_ENVELOPE_VERSION,
        "accepted_at": accepted_at,
        "replayed": false,
        "bound_digests": bind_digests,
        "revoked_digests": revoke_digests,
    });
    let result_json = result.to_string();

    let input = store::AccessMutationInput {
        receipt_key: composite,
        request_kind: "access_bind".to_owned(),
        payload_hash: hash,
        cas_nonce: access_attempt_nonce(),
        accepted_at,
        principal: name.to_owned(),
        expected_revision: args.revision,
        create_principal: false,
        set_state: None,
        grants,
        bind_credentials: bind_digests.clone(),
        revoke_credentials: revoke_digests.clone(),
        result_json,
    };
    apply_access_mutation(&d1, &input, stored_state).await
}

fn next_access_revision(revision: i64) -> std::result::Result<i64, CoreError> {
    revision
        .checked_add(1)
        .ok_or_else(|| CoreError::Invalid("access revision exceeds the supported range".into()))
}

fn validate_access_digests<'a>(
    mut digests: impl Iterator<Item = &'a String>,
) -> std::result::Result<(), CoreError> {
    if digests.any(|digest| {
        digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) {
        return Err(CoreError::Invalid(
            "credential bindings require lowercase SHA-256 digests".into(),
        ));
    }
    Ok(())
}

async fn access_inspect_credentials(
    env: &Env,
    arguments: &Value,
) -> std::result::Result<Value, CoreError> {
    let mut args: lantern_mcp_core::CredentialInspectArgs =
        serde_json::from_value(arguments.clone())
            .map_err(|error| CoreError::Invalid(format!("inspect args: {error}")))?;
    let name = args.principal.trim();
    if name.is_empty() || name.len() > 128 || name.contains('|') || args.inspect_digests.is_empty()
    {
        return Err(CoreError::Invalid(
            "a principal and at least one digest are required".into(),
        ));
    }
    validate_access_digests(args.inspect_digests.iter())?;
    args.inspect_digests.sort();
    args.inspect_digests.dedup();
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let mut batch = vec![bind_statement(&d1, &store::access_principal_state(name))?];
    for digest in &args.inspect_digests {
        batch.push(bind_statement(
            &d1,
            &store::access_credential_state(digest),
        )?);
    }
    let results = d1.batch(batch).await.map_err(classify_any)?;
    let mut rows = results.iter();
    let principal = rows
        .next()
        .ok_or(CoreError::NotFound)?
        .results::<Value>()
        .map_err(classify_any)?
        .into_iter()
        .next()
        .ok_or(CoreError::NotFound)?;
    let mut bindings = Vec::new();
    for (digest, result) in args.inspect_digests.iter().zip(rows) {
        let row = result
            .results::<Value>()
            .map_err(classify_any)?
            .into_iter()
            .next();
        bindings.push(json!({"digest": digest, "state": access_binding_state(row.as_ref(), name)}));
    }
    Ok(json!({"principal": name, "revision": principal.get("revision"), "bindings": bindings}))
}

async fn access_replay_or_refuse(
    d1: &D1Database,
    key: &str,
    hash: &str,
    refusal: CoreError,
) -> std::result::Result<Value, CoreError> {
    match first_row(d1, &store::access_receipt_lookup(key)).await? {
        Some(row) => access_replay(&row, hash),
        None => Err(refusal),
    }
}

fn refuse_steward_target(steward: bool) -> std::result::Result<(), CoreError> {
    if steward {
        return Err(CoreError::Forbidden(
            "workshop steward changes require the owner recovery mechanism".into(),
        ));
    }
    Ok(())
}

fn protect_legacy_stewards(
    env: &Env,
    principal: &str,
    proposed_digests: &[String],
) -> std::result::Result<(), CoreError> {
    // A managed row shadows a matching legacy credential before cutover.
    // Only owner provisioning may claim legacy steward identities or digests.
    for secret in [CREDENTIALS_SECRET, PROJECT_CREDENTIALS_SECRET] {
        let Ok(secret) = env.secret(secret) else {
            continue;
        };
        let entries = load_credentials(&secret.to_string())
            .map_err(|_| CoreError::Storage("legacy credential registry is invalid".into()))?;
        if entries.iter().any(|entry| {
            entry.workshop_steward
                && (entry.principal == principal
                    || proposed_digests
                        .iter()
                        .any(|digest| digest.eq_ignore_ascii_case(&entry.token_sha256)))
        }) {
            refuse_steward_target(true)?;
        }
    }
    Ok(())
}

fn access_attempt_nonce() -> String {
    // Receipt IDs are stable across retries. Nonces identify individual
    // attempts, including identical requests arriving in separate isolates.
    format!(
        "{:014x}{:014x}",
        (js_sys::Math::random() * ((1_u64 << 53) as f64)) as u64,
        (js_sys::Math::random() * ((1_u64 << 53) as f64)) as u64,
    )
}

fn access_replay(row: &Value, hash: &str) -> std::result::Result<Value, CoreError> {
    if row.get("payload_hash").and_then(Value::as_str) != Some(hash) {
        return Err(CoreError::IdempotencyConflict);
    }
    let mut receipt: Value = serde_json::from_str(
        row.get("result_json")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
    .map_err(|_| CoreError::Storage("access receipt serialization".into()))?;
    receipt
        .as_object_mut()
        .ok_or_else(|| CoreError::Storage("access receipt shape".into()))?
        .insert("replayed".into(), json!(true));
    Ok(receipt)
}

fn access_grant_values(
    rows: &[Value],
) -> std::result::Result<Vec<(String, bool, bool)>, CoreError> {
    rows.iter()
        .map(|row| {
            let bit = |key| match row.get(key).and_then(Value::as_i64) {
                Some(0) => Ok(false),
                Some(1) => Ok(true),
                _ => Err(CoreError::Storage("invalid access permission bit".into())),
            };
            let scope = row
                .get("scope_json")
                .and_then(Value::as_str)
                .ok_or_else(|| CoreError::Storage("grant row missing scope".into()))?;
            Ok((scope.to_owned(), bit("can_read")?, bit("can_write")?))
        })
        .collect()
}

fn access_binding_state<'a>(row: Option<&'a Value>, principal: &str) -> &'a str {
    row.filter(|row| row.get("principal").and_then(Value::as_str) == Some(principal))
        .and_then(|row| row.get("state").and_then(Value::as_str))
        .unwrap_or("unbound")
}

async fn apply_access_mutation(
    d1: &D1Database,
    input: &store::AccessMutationInput,
    expected_state: &str,
) -> std::result::Result<Value, CoreError> {
    let mut batch = store::build_access_mutation_batch(input).map_err(from_batch_refusal)?;
    let receipt_index = batch.len();
    let bindings = input
        .bind_credentials
        .iter()
        .map(|digest| (digest, "active"))
        .chain(
            input
                .revoke_credentials
                .iter()
                .map(|digest| (digest, "revoked")),
        );
    // Read back in the same D1 transaction so a later mutation cannot
    // replace the snapshot between individual SELECTs.
    batch.extend([
        store::access_receipt_lookup(&input.receipt_key),
        store::access_principal_state(&input.principal),
        store::access_grants_for(&input.principal),
    ]);
    batch.extend(
        bindings
            .clone()
            .map(|(digest, _)| store::access_credential_state(digest)),
    );
    let prepared = batch
        .iter()
        .map(|statement| bind_statement(d1, statement))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let results = match d1.batch(prepared).await {
        Ok(results) => results,
        Err(error) => {
            if let Some(row) =
                first_row(d1, &store::access_receipt_lookup(&input.receipt_key)).await?
            {
                return access_replay(&row, &input.payload_hash);
            }
            return Err(classify_any(error));
        }
    };
    let rows = |index: usize| {
        results
            .get(index)
            .ok_or_else(|| CoreError::Storage("missing access batch result".into()))?
            .results::<Value>()
            .map_err(|_| CoreError::Storage("access readback decoding failed".into()))
    };
    let receipt = rows(receipt_index)?
        .into_iter()
        .next()
        .ok_or(CoreError::RevisionConflict)?;
    let principal = rows(receipt_index + 1)?.into_iter().next();
    let applied = principal
        .as_ref()
        .is_some_and(|row| row.get("cas_nonce").and_then(Value::as_str) == Some(&input.cas_nonce));
    if !applied {
        return access_replay(&receipt, &input.payload_hash);
    }
    let principal = principal.expect("applied CAS has a principal row");
    if receipt.get("payload_hash").and_then(Value::as_str) != Some(&input.payload_hash)
        || receipt.get("result_json").and_then(Value::as_str) != Some(&input.result_json)
        || principal.get("revision").and_then(Value::as_i64) != Some(input.expected_revision + 1)
        || principal.get("state").and_then(Value::as_str) != Some(expected_state)
        || principal.get("workshop_steward").and_then(Value::as_i64) != Some(0)
        || access_grant_values(&rows(receipt_index + 2)?)? != input.grants
    {
        return Err(CoreError::Storage(
            "access permission readback mismatch".into(),
        ));
    }
    for (i, (_, state)) in bindings.enumerate() {
        let binding = rows(receipt_index + 3 + i)?.into_iter().next();
        if access_binding_state(binding.as_ref(), &input.principal) != state {
            return Err(CoreError::Storage(
                "access credential readback mismatch".into(),
            ));
        }
    }
    serde_json::from_str(&input.result_json)
        .map_err(|_| CoreError::Storage("access receipt serialization".into()))
}

/// ACCESS-001 §6 `lantern_access_get`: steward-only readback of actual
/// provider permission state (not an intended ledger).
async fn access_get(env: &Env, arguments: &Value) -> std::result::Result<Value, CoreError> {
    let args: lantern_mcp_core::AccessGetArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| CoreError::Invalid(format!("access_get args: {error}")))?;
    let name = args.principal.trim();
    if name.is_empty() || name.len() > 128 {
        return Err(CoreError::Invalid("principal must be 1..=128 chars".into()));
    }
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let row = first_row(&d1, &store::access_principal_state(name))
        .await?
        .ok_or(CoreError::NotFound)?;
    let grant_rows = d1_rows(env, &store::access_grants_for(name)).await?;
    let credential_rows = d1_rows(env, &store::access_credentials_for(name)).await?;
    Ok(json!({
        "principal": name,
        "state": row.get("state").cloned().unwrap_or(Value::Null),
        "workshop_steward": row
            .get("workshop_steward")
            .and_then(Value::as_i64)
            .is_some_and(|flag| flag != 0),
        "revision": row.get("revision").cloned().unwrap_or(Value::Null),
        "grants": grant_rows,
        "credentials": credential_rows,
    }))
}

/// ACCESS-001 §6 `lantern_access_list`: bounded steward overview of managed
/// principals.
async fn access_list(env: &Env, arguments: &Value) -> std::result::Result<Value, CoreError> {
    let args: lantern_mcp_core::AccessListArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| CoreError::Invalid(format!("access_list args: {error}")))?;
    let limit = args.limit.unwrap_or(64).clamp(1, 128);
    let rows = d1_rows(env, &store::access_principals_list(limit)).await?;
    Ok(json!({ "principals": rows, "count": rows.len() }))
}

// ---------------------------------------------------------------------------
// D1 helpers
// ---------------------------------------------------------------------------

fn classify_any(error: worker::Error) -> CoreError {
    let combined = format!("{error} {error:?}");
    classify_d1_error(&combined)
}

fn bind_statement(
    d1: &D1Database,
    statement: &store::SqlStatement,
) -> std::result::Result<D1PreparedStatement, CoreError> {
    let prepared = d1.prepare(&statement.sql);
    let mut args: Vec<_> = Vec::with_capacity(statement.params.len());
    for param in &statement.params {
        let value = match param {
            store::SqlValue::Text(text) => Value::String(text.clone()),
            store::SqlValue::Integer(int) => json!(int),
            store::SqlValue::Real(real) => json!(real),
            store::SqlValue::Null => Value::Null,
        };
        args.push(
            worker::d1::serde_wasm_bindgen::to_value(&value)
                .map_err(|_| CoreError::Storage("parameter conversion failed".into()))?,
        );
    }
    prepared
        .bind(&args)
        .map_err(|_| CoreError::Storage("parameter binding failed".into()))
}

async fn d1_rows(
    env: &Env,
    statement: &store::SqlStatement,
) -> std::result::Result<Vec<Value>, CoreError> {
    let d1 = env
        .d1(D1_BINDING)
        .map_err(|_| CoreError::Storage("D1 binding missing".into()))?;
    let prepared = bind_statement(&d1, statement)?;
    let result = prepared.all().await.map_err(classify_any)?;
    result
        .results::<Value>()
        .map_err(|_| CoreError::Storage("row decoding failed".into()))
}

async fn first_row(
    d1: &D1Database,
    statement: &store::SqlStatement,
) -> std::result::Result<Option<Value>, CoreError> {
    let prepared = bind_statement(d1, statement)?;
    prepared.first::<Value>(None).await.map_err(classify_any)
}

// ---------------------------------------------------------------------------
// Response helpers
// ---------------------------------------------------------------------------

fn tool_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

fn json_ok(value: &Value) -> Result<Response> {
    Response::from_json(value)
}

fn json_status(value: &Value, status: u16) -> Result<Response> {
    let response = Response::from_json(value)?;
    Ok(if status == 200 {
        response
    } else {
        response.with_status(status)
    })
}

fn json_error_null(code: i32, message: &str, typed: &str) -> Value {
    rpc_error(&Value::Null, code, message, typed)
}

#[cfg(test)]
mod enrollment_tests {
    use super::*;

    #[test]
    fn enrollment_accepts_only_the_configured_read_scope() {
        let token = "synthetic-enrollment-token";
        let secret = json!({"credentials":[{
            "principal":"synthetic-personal",
            "token_sha256": lantern_mcp_core::hex_digest(token.as_bytes()),
            "scopes":[{"project":"synthetic-personal"}],
            "permissions":["read"]
        }]});
        let principal = authenticate_enrollment(&secret.to_string(), token).unwrap();
        assert!(principal.can_read);
        assert!(!principal.can_write);
        assert!(!principal.workshop_steward);
        let personal = [("project".into(), "synthetic-personal".into())]
            .into_iter()
            .collect();
        let unrelated = [("project".into(), "unrelated".into())]
            .into_iter()
            .collect();
        assert!(lantern_mcp_core::authorize(&principal, Tool::GetSource, Some(&personal)).is_ok());
        assert!(
            lantern_mcp_core::authorize(&principal, Tool::GetSource, Some(&unrelated)).is_err()
        );
        // EW5 section retrieval is a scoped READ: same grant as get_source,
        // refused for an ungranted scope and for the write-only surface.
        assert!(!Tool::GetSection.is_write());
        assert!(lantern_mcp_core::authorize(&principal, Tool::GetSection, Some(&personal)).is_ok());
        assert!(
            lantern_mcp_core::authorize(&principal, Tool::GetSection, Some(&unrelated)).is_err()
        );
        assert!(lantern_mcp_core::authorize(&principal, Tool::Remember, Some(&personal)).is_err());
        assert_eq!(
            principal.scopes,
            [[("project".into(), "synthetic-personal".into())]
                .into_iter()
                .collect()]
        );
        assert!(authenticate_enrollment(&secret.to_string(), "unregistered").is_err());
        assert!(authenticate_enrollment("malformed", token).is_err());

        let mut steward = secret;
        steward["credentials"][0]["workshop_steward"] = json!(true);
        assert!(authenticate_enrollment(&steward.to_string(), token).is_err());
    }
}
