//! Opt-in, bearer-authenticated hosted MCP compatibility surface.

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
    ClientMsg, CoreError, NamedRecallMatch, PROTOCOL_VERSION, RecallCandidate, RecallKind,
    SERVER_NAME, ScoredRecall, Tool, advance_token, assemble_context_fallback,
    assemble_context_with_named, deterministic_id, domain_refusal_result, find_sections,
    fuzzy_probe_patterns, idempotency_composite_key, merge_belief_payload, normalize_alias,
    parse_client_msg, parse_context, parse_correct, parse_get_section, parse_get_source,
    parse_list_notes, parse_remember, parse_search, parse_why, payload_hash, plan_sections,
    rank_recall_fuzzy, rank_recall_with_named, recall_query_patterns, recall_source_id,
    remember_payload_hash, rpc_error, rpc_result, sha256_hex, source_span, tool_catalog,
};
use lighting_core::{Scope, WRITE_ENVELOPE_VERSION, identity::Access, scope_hash};
use lighting_service::identity::{AuthFailure, CallerContext, IdentityMode, IdentityService};
use lighting_store_surreal::{
    SurrealIdentityRepository, SurrealStore,
    hosted_notes::{HostedCorrectionWrite, HostedNoteStore, HostedNoteWrite},
};
use serde_json::{Value, json};

const MAX_CANDIDATES: usize = 64;
const MAX_TITLE_CANDIDATES: usize = 16;

const TOOLS: &[Tool] = &[
    Tool::Status,
    Tool::Search,
    Tool::Context,
    Tool::Why,
    Tool::Correct,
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
        "initialize" => Json(rpc_result(
            &id,
            json!({
                "protocolVersion": match params["protocolVersion"].as_str() {
                    Some(version @ ("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05" | "2024-10-07")) => version,
                    _ => PROTOCOL_VERSION,
                },
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") }
            }),
        ))
        .into_response(),
        "ping" => Json(rpc_result(&id, json!({}))).into_response(),
        "tools/list" => {
            let mut catalog = tool_catalog();
            if let Some(tools) = catalog["tools"].as_array_mut() {
                tools.retain(|entry| {
                    entry["name"]
                        .as_str()
                        .and_then(Tool::from_name)
                        .is_some_and(|tool| TOOLS.contains(&tool))
                });
            }
            Json(rpc_result(&id, catalog)).into_response()
        }
        "tools/call" => {
            let tool = params["name"]
                .as_str()
                .and_then(Tool::from_name)
                .filter(|tool| TOOLS.contains(tool));
            let Some(tool) = tool else {
                return failure(
                    &id,
                    CoreError::Invalid("unknown or unavailable tool".into()),
                    true,
                );
            };
            match state.call(&caller, tool, &params["arguments"]).await {
                Ok(payload) => Json(rpc_result(
                    &id,
                    json!({
                        "content": [{ "type": "text", "text": payload.to_string() }],
                        "isError": false,
                    }),
                ))
                .into_response(),
                Err(error) => failure(&id, error, true),
            }
        }
        _ => failure(
            &id,
            CoreError::Rpc {
                code: -32601,
                message: "method not found",
            },
            false,
        ),
    }
}

struct PrimaryRecall {
    beliefs: Vec<Value>,
    notes: Vec<Value>,
    named: Vec<Value>,
    matched_by: NamedRecallMatch,
}

impl PrimaryRecall {
    fn capped(&self) -> bool {
        lanes_capped(&self.beliefs, &self.notes)
            || (matches!(
                self.matched_by,
                NamedRecallMatch::Title | NamedRecallMatch::Alias
            ) && self.named.len() >= MAX_TITLE_CANDIDATES)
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

    async fn read_primary_recall(
        &self,
        scope: &Scope,
        scope_hash: &str,
        query: &str,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
    ) -> Result<PrimaryRecall, CoreError> {
        if let Some(id) = recall_source_id(query) {
            let named = self
                .notes
                .note_by_source_id(scope_hash, &id, after, before)
                .await
                .map_err(|_| storage())?;
            return Ok(PrimaryRecall {
                beliefs: Vec::new(),
                notes: Vec::new(),
                named,
                matched_by: NamedRecallMatch::SourceId,
            });
        }
        let alias_cue = normalize_alias(query.trim().trim_matches('"'));
        if !alias_cue.is_empty() && alias_cue.chars().count() <= 128 {
            let aliases = self
                .notes
                .notes_by_alias(scope_hash, &alias_cue, after, before, MAX_TITLE_CANDIDATES)
                .await
                .map_err(|_| storage())?;
            if !aliases.is_empty() {
                return Ok(PrimaryRecall {
                    beliefs: Vec::new(),
                    notes: Vec::new(),
                    named: aliases,
                    matched_by: NamedRecallMatch::Alias,
                });
            }
        }
        let patterns = recall_query_patterns(query);
        let beliefs = self
            .notes
            .search_beliefs_between(scope, &patterns, MAX_CANDIDATES, after, before)
            .await
            .map_err(|_| storage())?;
        let notes = self
            .notes
            .search_notes_between(scope_hash, &patterns, MAX_CANDIDATES, after, before)
            .await
            .map_err(|_| storage())?;
        let cue = query
            .trim()
            .trim_matches('"')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let named = if cue.chars().count() <= 120
            && lighting_core::lexical::context_tokens(&cue).len() >= 2
        {
            self.notes
                .search_note_titles_between(scope_hash, &cue, MAX_TITLE_CANDIDATES, after, before)
                .await
                .map_err(|_| storage())?
        } else {
            Vec::new()
        };
        Ok(PrimaryRecall {
            beliefs,
            notes,
            named,
            matched_by: NamedRecallMatch::Title,
        })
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
                    "server": SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol": PROTOCOL_VERSION,
                    "schema_version": lighting_store_surreal::schema::NATIVE_SCHEMA_VERSION,
                    "writer": "lighting (SurrealDB transaction)",
                    "legacy_native_write_path": false,
                }))
            }
            Tool::Search => {
                let args = parse_search(args)?;
                let scope_hash = self.scope(caller, &args.scope, Access::Read).await?;
                let rows = self
                    .read_primary_recall(&args.scope, &scope_hash, &args.query, None, None)
                    .await?;
                let mut capped = rows.capped();
                let mut ranked = rank_recall_with_named(
                    recall_candidates(&rows.beliefs, &rows.notes),
                    recall_candidates(&[], &rows.named),
                    rows.matched_by,
                    &args.query,
                );
                let mut fuzzy_fallback = false;
                if ranked.is_empty() && rows.matched_by != NamedRecallMatch::SourceId {
                    let probe = fuzzy_probe_patterns(&args.query);
                    if !probe.is_empty() {
                        let probe_beliefs = self
                            .notes
                            .search_beliefs_between(&args.scope, &probe, MAX_CANDIDATES, None, None)
                            .await
                            .map_err(|_| storage())?;
                        let probe_notes = self
                            .notes
                            .search_notes_between(&scope_hash, &probe, MAX_CANDIDATES, None, None)
                            .await
                            .map_err(|_| storage())?;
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
                    "scope_hash": scope_hash,
                }))
            }
            Tool::Context => {
                let args = parse_context(args)?;
                let scope_hash = self.scope(caller, &args.scope, Access::Read).await?;
                let after = time(
                    args.window
                        .as_ref()
                        .and_then(|window| window.after.as_deref()),
                )?;
                let before = time(
                    args.window
                        .as_ref()
                        .and_then(|window| window.before.as_deref()),
                )?;
                let rows = self
                    .read_primary_recall(&args.scope, &scope_hash, &args.query, after, before)
                    .await?;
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
                if pack.no_match() && rows.matched_by != NamedRecallMatch::SourceId {
                    let probe = fuzzy_probe_patterns(&args.query);
                    if !probe.is_empty() {
                        let probe_beliefs = self
                            .notes
                            .search_beliefs_between(
                                &args.scope,
                                &probe,
                                MAX_CANDIDATES,
                                after,
                                before,
                            )
                            .await
                            .map_err(|_| storage())?;
                        let probe_notes = self
                            .notes
                            .search_notes_between(
                                &scope_hash,
                                &probe,
                                MAX_CANDIDATES,
                                after,
                                before,
                            )
                            .await
                            .map_err(|_| storage())?;
                        let candidates = recall_candidates(&probe_beliefs, &probe_notes);
                        capped |= lanes_capped(&probe_beliefs, &probe_notes);
                        let (fallback_pack, used) = assemble_context_fallback(
                            candidates,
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
                    "scope_hash": scope_hash,
                }))
            }
            Tool::Why => {
                let args = parse_why(args)?;
                let _scope_hash = self.scope(caller, &args.scope, Access::Read).await?;
                let belief = self
                    .notes
                    .belief_detail(&args.belief_id, &args.scope)
                    .await
                    .map_err(|_| storage())?
                    .ok_or(CoreError::NotFound)?;
                let revisions = self
                    .notes
                    .belief_revisions(&args.belief_id, 64)
                    .await
                    .map_err(|_| storage())?;
                let payload_str = belief["payload"].as_str().unwrap_or("{}");
                let parsed: Value = serde_json::from_str(payload_str).unwrap_or_else(|_| json!({}));
                let current = belief["updated_at"].clone();
                Ok(json!({
                    "belief": {
                        "belief_id": belief["id"],
                        "scope": belief["scope"],
                        "subject_key": parsed.get("subject").or_else(|| parsed.get("subject_key")).cloned().unwrap_or(Value::Null),
                        "predicate_key": parsed.get("predicate").or_else(|| parsed.get("predicate_key")).cloned().unwrap_or(Value::Null),
                        "current_value": parsed.get("current_value").or_else(|| parsed.get("value")).cloned().unwrap_or(Value::Null),
                        "state": belief["state"],
                        "stale": belief["stale"],
                        "current_revision": current,
                        "payload": belief["payload"],
                    },
                    "lineage": revisions,
                    "next_correction_target": {
                        "belief_id": belief["id"],
                        "expected_revision": current,
                    },
                }))
            }
            Tool::Correct => self.correct(caller, parse_correct(args)?).await,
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
                Ok(json!({
                    "count": notes.len(),
                    "notes": notes,
                    "query": args.query,
                    "recorded_after": after,
                    "recorded_before": before,
                    "scope_hash": scope,
                }))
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
                        "source_id": args.source_id,
                        "kind": row["kind"],
                        "fingerprint": row["fingerprint"],
                        "created_at": timestamp(&row["created_at"])?,
                        "content": span.as_ref().map(|span| span.text.as_str()).unwrap_or(content),
                        "content_bytes": content.len(),
                        "span_start": span.as_ref().map(|span| span.span_start),
                        "span_end": span.as_ref().map(|span| span.span_end),
                        "next_offset": span.as_ref().and_then(|span| span.next_offset),
                        "truncated": span.as_ref().is_some_and(|span| span.truncated),
                    },
                    "scope_hash": scope,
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
                let sections: Vec<_> = plan
                    .sections
                    .into_iter()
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
                    "scope_hash": scope,
                }))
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
        // Fail closed if an unprovable historical remember_idempotency row in
        // hosted_history claims this key: prevents accidental re-execution while
        // preserving the archived evidence verbatim.
        if self
            .notes
            .has_archived_replay(&key, principal, &scope, &args.idempotency_key)
            .await
            .map_err(|_| storage())?
        {
            return Err(CoreError::IdempotencyConflict);
        }

        let source = &fingerprint[..32];
        let memory = deterministic_id("memory", &key, &hash);
        let receipt = deterministic_id("receipt", &key, &hash);
        let now = Utc::now();
        let accepted = lantern_mcp_core::canonical_from_millis(now.timestamp_millis());
        let created_at = time(Some(&accepted))?.ok_or_else(storage)?;
        let result = json!({
            "receipt_id": receipt,
            "source_id": source,
            "memory_id": memory,
            "envelope_version": WRITE_ENVELOPE_VERSION,
            "accepted_at": accepted,
            "scope_hash": scope,
            "replayed": false,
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

    async fn correct(
        &self,
        caller: &CallerContext,
        args: lantern_mcp_core::CorrectArgs,
    ) -> Result<Value, CoreError> {
        let scope_hash = self.scope(caller, &args.scope, Access::Write).await?;
        let principal = &caller.principal;
        let composite = idempotency_composite_key(principal, &scope_hash, &args.idempotency_key);
        let replay_id = sha256_hex(&composite);
        let hash = payload_hash(
            WRITE_ENVELOPE_VERSION,
            &composite,
            &args.belief_id,
            &args.expected_revision,
            &args.new_value,
        );
        if let Some(row) = self
            .notes
            .lookup_correction_replay(&replay_id)
            .await
            .map_err(|_| storage())?
        {
            return replay_correction(row, &hash);
        }

        let belief = self
            .notes
            .belief_detail(&args.belief_id, &args.scope)
            .await
            .map_err(|_| storage())?
            .ok_or(CoreError::NotFound)?;
        let current_revision = belief["updated_at"].as_str().unwrap_or_default().to_owned();
        let expected_dt = args
            .expected_revision
            .parse::<DateTime<Utc>>()
            .map_err(|_| CoreError::RevisionConflict)?;
        let current_dt = current_revision
            .parse::<DateTime<Utc>>()
            .map_err(|_| storage())?;
        if current_dt != expected_dt {
            return Err(CoreError::RevisionConflict);
        }

        let now = Utc::now();
        let new_token = advance_token(&args.expected_revision, now.timestamp_millis());
        let new_dt = new_token.parse::<DateTime<Utc>>().map_err(|_| storage())?;
        let accepted_at = lantern_mcp_core::canonical_from_millis(now.timestamp_millis());
        let accepted_dt = accepted_at
            .parse::<DateTime<Utc>>()
            .map_err(|_| storage())?;
        let merged_payload =
            merge_belief_payload(belief["payload"].as_str().unwrap_or("{}"), &args.new_value);
        let receipt_id = deterministic_id("receipt", &composite, &hash);
        let revision_id = deterministic_id("revision", &composite, &hash);
        let result = json!({
            "receipt_id": receipt_id,
            "belief_id": args.belief_id,
            "current_revision": new_token,
            "value": args.new_value,
            "envelope_version": WRITE_ENVELOPE_VERSION,
            "accepted_at": accepted_at,
            "scope_hash": scope_hash,
            "replayed": false,
        });
        let replay_payload = json!({
            "payload_hash": hash,
            "result_json": result.to_string(),
        })
        .to_string();
        let revision_payload = json!({
            "actor": principal,
            "accepted_at": accepted_at,
        })
        .to_string();
        let write = HostedCorrectionWrite {
            belief_id: &args.belief_id,
            scope: &args.scope,
            expected_revision: expected_dt,
            new_revision: new_dt,
            belief_payload: &merged_payload,
            revision_id: &revision_id,
            from_updated_at: &args.expected_revision,
            revision_payload: &revision_payload,
            accepted_at_iso: &accepted_at,
            accepted_at: accepted_dt,
            replay_id: &replay_id,
            composite_key: &composite,
            replay_payload_json: &replay_payload,
        };
        match self.notes.apply_correction(write).await {
            Ok(()) => Ok(result),
            Err(error) => {
                if error.to_string().contains("belief revision conflict") {
                    return Err(CoreError::RevisionConflict);
                }
                if let Some(row) = self
                    .notes
                    .lookup_correction_replay(&replay_id)
                    .await
                    .map_err(|_| storage())?
                {
                    return replay_correction(row, &hash);
                }
                Err(storage())
            }
        }
    }
}

fn lanes_capped(belief_rows: &[Value], note_rows: &[Value]) -> bool {
    belief_rows.len() >= MAX_CANDIDATES || note_rows.len() >= MAX_CANDIDATES
}

fn text_field(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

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
            "match_kind": match_kind,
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
            "match_kind": match_kind,
        }),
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

fn replay_correction(row: Value, hash: &str) -> Result<Value, CoreError> {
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
