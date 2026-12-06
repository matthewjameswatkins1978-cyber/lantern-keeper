//! Lantern Plug — minimal client for the Lantern Keeper hosted MCP surface.
//!
//! LP-001 vertical slice. One semantic contract (connect/status, remember,
//! recall/search, exact source readback) against the hosted 0.2.1 worker
//! (`/mcp`, Streamable HTTP, protocol `2026-07-28`). No model calls, no
//! local fallback store, no second knowledge representation.
//!
//! Contract rules enforced by this client:
//! * a transport failure is always an [`PlugError::Transport`] error — it is
//!   never mapped to an empty successful search or a synthetic result;
//! * `remember` retries reuse the same idempotency key with a byte-identical
//!   payload; the server returns the original receipt with `replayed: true`.
//!   A changed payload under the same key is a typed
//!   `idempotency_conflict`, never a silent overwrite;
//! * exact source readback compares full `source.content`, never a payload
//!   preview;
//! * credentials are supplied by the caller per process and are never
//!   logged, serialized, or embedded in errors.

use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Envelope version stamped on every keyed write receipt.
pub const WRITE_ENVELOPE_VERSION: &str = "lantern-keeper-write-envelope-v1";

/// Server constraints mirrored locally so invalid requests fail before any
/// network round trip.
pub const IDEMPOTENCY_KEY_MAX_CHARS: usize = 128;
pub const CONTENT_MAX_BYTES: usize = 1_048_576;

/// Maximum response body the client will read before failing closed.
pub const MAX_RESPONSE_BYTES: usize = 16_777_216;

/// Connection configuration. `scope` is the exact normalised scope object
/// (for example `{"project":"lantern"}`); the server authorises exact
/// membership and fails closed.
#[derive(Clone, Debug)]
pub struct PlugConfig {
    pub endpoint: String,
    pub bearer_token: String,
    pub scope: Value,
    pub timeout: Duration,
}

impl PlugConfig {
    pub fn new(endpoint: impl Into<String>, bearer_token: impl Into<String>, scope: Value) -> Self {
        Self {
            endpoint: endpoint.into(),
            bearer_token: bearer_token.into(),
            scope,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Typed failure surface. Transport errors are distinct and never downgraded.
#[derive(Debug)]
pub enum PlugError {
    /// Network, timeout, TLS or HTTP-transport failure. Callers may retry a
    /// `remember` with the same key and identical payload; other calls are
    /// simply failed reads.
    Transport(reqwest::Error),
    /// Response shape violated the documented contract.
    Protocol(String),
    /// HTTP 401 typed `unauthenticated`.
    Unauthenticated(String),
    /// Typed `forbidden` (no write permission or scope not granted).
    Forbidden(String),
    /// Typed `invalid` / HTTP 400 argument rejection.
    Invalid(String),
    /// Typed `not_found`.
    NotFound(String),
    /// Typed `idempotency_conflict` / HTTP 409: same key, different payload.
    IdempotencyConflict(String),
    /// Any other typed refusal from the server.
    Refusal {
        typed: Option<String>,
        message: String,
    },
}

impl std::fmt::Display for PlugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "transport failure: {error}"),
            Self::Protocol(detail) => write!(f, "protocol violation: {detail}"),
            Self::Unauthenticated(message)
            | Self::Forbidden(message)
            | Self::Invalid(message)
            | Self::NotFound(message)
            | Self::IdempotencyConflict(message) => write!(f, "{message}"),
            Self::Refusal { typed, message } => match typed {
                Some(typed) => write!(f, "refusal ({typed}): {message}"),
                None => write!(f, "refusal: {message}"),
            },
        }
    }
}

impl std::error::Error for PlugError {}

/// Receipt for a keyed remember. Fresh and replayed writes return the
/// identical shape apart from `replayed`.
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
pub struct RememberReceipt {
    #[serde(rename = "receipt_id")]
    pub receipt_id: String,
    #[serde(rename = "source_id")]
    pub source_id: String,
    #[serde(rename = "memory_id")]
    pub memory_id: String,
    #[serde(rename = "envelope_version")]
    pub envelope_version: String,
    #[serde(rename = "accepted_at")]
    pub accepted_at: String,
    #[serde(rename = "scope_hash")]
    pub scope_hash: String,
    #[serde(default)]
    pub replayed: bool,
}

/// One recall candidate. `payload` is a bounded preview; exactness comes
/// from `get_source`, never from this preview.
#[derive(Clone, Debug, Deserialize)]
pub struct RecallCandidate {
    #[serde(rename = "source_id")]
    pub source_id: String,
    #[serde(rename = "note_id", default)]
    pub note_id: Option<String>,
    #[serde(rename = "belief_id", default)]
    pub belief_id: Option<String>,
    #[serde(rename = "kind")]
    pub kind: String,
    #[serde(rename = "match_kind")]
    pub match_kind: String,
    #[serde(rename = "score")]
    pub score: i64,
    #[serde(rename = "payload")]
    pub payload: String,
    #[serde(rename = "payload_truncated", default)]
    pub payload_truncated: bool,
}

/// Bounded recall response.
#[derive(Clone, Debug, Deserialize)]
pub struct SearchResults {
    #[serde(rename = "candidate_count")]
    pub candidate_count: u64,
    #[serde(rename = "count")]
    pub count: u64,
    #[serde(rename = "results")]
    pub results: Vec<RecallCandidate>,
    #[serde(rename = "truncated", default)]
    pub truncated: bool,
    #[serde(rename = "scope_hash")]
    pub scope_hash: String,
}

/// Exact source readback. `content` is authoritative when `truncated` is
/// false; `source_id` is the first 32 hex chars of `fingerprint`.
#[derive(Clone, Debug, Deserialize)]
pub struct SourceRecord {
    #[serde(rename = "source_id")]
    pub source_id: String,
    #[serde(rename = "content")]
    pub content: String,
    #[serde(rename = "content_bytes")]
    pub content_bytes: u64,
    #[serde(rename = "created_at")]
    pub created_at: String,
    #[serde(rename = "fingerprint")]
    pub fingerprint: String,
    #[serde(rename = "kind")]
    pub kind: String,
    #[serde(rename = "truncated")]
    pub truncated: bool,
    #[serde(rename = "next_offset", default)]
    pub next_offset: Option<u64>,
}

/// Bootstrap status facts.
#[derive(Clone, Debug, Deserialize)]
pub struct Status {
    #[serde(rename = "server")]
    pub server: String,
    #[serde(rename = "version")]
    pub version: String,
    #[serde(rename = "protocol")]
    pub protocol: String,
    #[serde(rename = "schema_version")]
    pub schema_version: String,
    #[serde(rename = "writer")]
    pub writer: String,
    #[serde(rename = "legacy_native_write_path")]
    pub legacy_native_write_path: bool,
}

/// Minimal MCP Streamable HTTP client (POST-only, stateless worker).
pub struct PlugClient {
    config: PlugConfig,
    http: reqwest::blocking::Client,
    next_id: AtomicU64,
}

impl PlugClient {
    pub fn new(config: PlugConfig) -> Result<Self, PlugError> {
        let http = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            // Wire boundary: never follow redirects. A redirect could relay
            // the bearer credential to a cross-origin target; this client
            // refuses instead (see fixtures/lp001/expected/negative/).
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(PlugError::Transport)?;
        Ok(Self {
            config,
            http,
            next_id: AtomicU64::new(1),
        })
    }

    /// Liveness plus server identity. Does not prove write permission.
    pub fn ping(&self) -> Result<(), PlugError> {
        self.rpc("ping", json!({}))?;
        Ok(())
    }

    /// Bootstrap status facts (`lantern_status`).
    pub fn status(&self) -> Result<Status, PlugError> {
        let payload = self.call_tool("lantern_status", json!({ "scope": self.config.scope }))?;
        serde_json::from_value(payload).map_err(|error| PlugError::Protocol(error.to_string()))
    }

    /// Keyed, replay-safe write of one ordinary note. Always a note: a note
    /// can never silently become a verified claim.
    ///
    /// Retrying after a [`PlugError::Transport`] must call this again with
    /// the same `idempotency_key` and a byte-identical `content`. A changed
    /// payload under the same key yields [`PlugError::IdempotencyConflict`]
    /// and writes nothing.
    pub fn remember(
        &self,
        content: &str,
        idempotency_key: &str,
    ) -> Result<RememberReceipt, PlugError> {
        if idempotency_key.is_empty()
            || idempotency_key.len() > IDEMPOTENCY_KEY_MAX_CHARS
            || idempotency_key.contains('|')
        {
            return Err(PlugError::Invalid(
                "idempotency_key must be 1..=128 chars and must not contain '|'".into(),
            ));
        }
        if content.trim().is_empty() {
            return Err(PlugError::Invalid("content must not be blank".into()));
        }
        if content.len() > CONTENT_MAX_BYTES {
            return Err(PlugError::Invalid("content max 1 MiB".into()));
        }
        let payload = self.call_tool(
            "lantern_remember",
            json!({
                "scope": self.config.scope,
                "content": content,
                "idempotency_key": idempotency_key,
            }),
        )?;
        serde_json::from_value(payload).map_err(|error| PlugError::Protocol(error.to_string()))
    }

    /// Bounded recall. A transport failure is returned as an error; this
    /// method never returns an empty success for a failed call. Note the
    /// hosted 0.2.1 discrepancy (see docs/LANTERN_PLUG_INVENTORY.md): a
    /// no-match query can still return unrelated candidates, so an empty
    /// result is meaningful but a non-empty result is not proof of relevance.
    pub fn search(&self, query: &str, limit: u32) -> Result<SearchResults, PlugError> {
        let payload = self.call_tool(
            "lantern_search",
            json!({
                "query": query,
                "scope": self.config.scope,
                "limit": limit.clamp(1, 128),
            }),
        )?;
        serde_json::from_value(payload).map_err(|error| PlugError::Protocol(error.to_string()))
    }

    /// Exact readback of one source by id. Compare `content` equality for
    /// write/readback proofs, never a search payload preview.
    pub fn get_source(&self, source_id: &str) -> Result<SourceRecord, PlugError> {
        let payload = self.call_tool(
            "lantern_get_source",
            json!({
                "source_id": source_id,
                "scope": self.config.scope,
            }),
        )?;
        let source = payload
            .get("source")
            .cloned()
            .ok_or_else(|| PlugError::Protocol("get_source result missing 'source'".into()))?;
        let record: SourceRecord = serde_json::from_value(source)
            .map_err(|error| PlugError::Protocol(error.to_string()))?;
        if record.source_id.is_empty() {
            return Err(PlugError::Protocol(
                "get_source returned empty source_id".into(),
            ));
        }
        Ok(record)
    }

    fn rpc(&self, method: &str, params: Value) -> Result<Value, PlugError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let response = self
            .http
            .post(&self.config.endpoint)
            .bearer_auth(&self.config.bearer_token)
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .map_err(PlugError::Transport)?;
        let status = response.status();
        // Wire boundary: bound the bytes we will read and fail closed beyond it.
        let mut body: Vec<u8> = Vec::new();
        response
            .take((MAX_RESPONSE_BYTES as u64) + 1)
            .read_to_end(&mut body)
            .map_err(|error| {
                PlugError::Protocol(format!("failed to read response body: {error}"))
            })?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(PlugError::Protocol(format!(
                "response body exceeds the {MAX_RESPONSE_BYTES} byte bound"
            )));
        }
        let value: Value = serde_json::from_slice(&body)
            .map_err(|error| PlugError::Protocol(format!("non-JSON response: {error}")))?;
        // An error object is never data: reject explicitly before reading any result.
        if let Some(error) = value.get("error") {
            return Err(classify_rpc_error(status, error));
        }
        if !status.is_success() {
            return Err(PlugError::Protocol(format!(
                "HTTP {status} without JSON-RPC error: {method}"
            )));
        }
        check_envelope(&value, id)?;
        let result = value
            .get("result")
            .cloned()
            .ok_or_else(|| PlugError::Protocol(format!("missing result for {method}")))?;
        Ok(result)
    }

    fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, PlugError> {
        let result = self.rpc(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )?;
        let is_error = tool_is_error(&result)?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                PlugError::Protocol(format!("tool result for {name} has no text content"))
            })?;
        let payload: Value = serde_json::from_str(text).map_err(|error| {
            PlugError::Protocol(format!("tool result for {name} is not JSON: {error}"))
        })?;
        if is_error {
            return Err(classify_domain_refusal(payload));
        }
        Ok(payload)
    }
}

/// Wire boundary: a response envelope must be a JSON-RPC 2.0 object whose
/// echoed id exactly matches the request id. No truthiness coercion.
fn check_envelope(value: &Value, expected_id: u64) -> Result<(), PlugError> {
    if !value.is_object() {
        return Err(PlugError::Protocol(
            "response envelope is not a JSON object".into(),
        ));
    }
    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(PlugError::Protocol(
            "response jsonrpc must be exactly \"2.0\"".into(),
        ));
    }
    if value.get("id").and_then(Value::as_u64) != Some(expected_id) {
        return Err(PlugError::Protocol(format!(
            "response id does not match request id {expected_id}"
        )));
    }
    Ok(())
}

/// Wire boundary: `isError` must be a real boolean when present. Strings
/// like "false" or numbers must never be coerced into a success.
fn tool_is_error(result: &Value) -> Result<bool, PlugError> {
    match result.get("isError") {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(PlugError::Protocol(
            "tool result isError must be a boolean".into(),
        )),
    }
}

/// Typed JSON-RPC transport errors (401 unauthenticated, 400 invalid, 409
/// idempotency/revision conflicts) carry their typed marker in `error.data`.
fn classify_rpc_error(status: reqwest::StatusCode, error: &Value) -> PlugError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unspecified server error")
        .to_owned();
    let typed = error
        .get("data")
        .and_then(|data| data.get("typed"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    match typed.as_deref() {
        Some("unauthenticated") => PlugError::Unauthenticated(message),
        Some("forbidden") => PlugError::Forbidden(message),
        Some("invalid") => PlugError::Invalid(message),
        Some("not_found") => PlugError::NotFound(message),
        Some("idempotency_conflict") | Some("revision_conflict") => {
            PlugError::IdempotencyConflict(message)
        }
        _ => {
            if status.as_u16() == 401 {
                PlugError::Unauthenticated(message)
            } else if status.as_u16() == 409 {
                PlugError::IdempotencyConflict(message)
            } else {
                PlugError::Refusal { typed, message }
            }
        }
    }
}

/// Domain refusals surface as HTTP 200 + `result.isError=true` with the
/// typed payload verbatim (LK-021-B): typed denials, not exceptions.
fn classify_domain_refusal(payload: Value) -> PlugError {
    let typed = payload
        .get("typed")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("tool refused without a message")
        .to_owned();
    match typed.as_deref() {
        Some("forbidden") => PlugError::Forbidden(message),
        Some("not_found") => PlugError::NotFound(message),
        Some("invalid") => PlugError::Invalid(message),
        Some("idempotency_conflict") => PlugError::IdempotencyConflict(message),
        _ => PlugError::Refusal { typed, message },
    }
}

/// Test hook: classify a JSON-RPC transport error object against fixture
/// payloads without a live endpoint.
#[doc(hidden)]
pub fn classify_rpc_error_for_tests(status: reqwest::StatusCode, error: &Value) -> PlugError {
    classify_rpc_error(status, error)
}

/// Test hook: classify a domain-refusal tool-result payload without a live
/// endpoint.
#[doc(hidden)]
pub fn classify_domain_refusal_for_tests(payload: Value) -> PlugError {
    classify_domain_refusal(payload)
}

/// Test hook: validate a response envelope against a request id without a
/// live endpoint.
#[doc(hidden)]
pub fn check_envelope_for_tests(value: &Value, expected_id: u64) -> Result<(), PlugError> {
    check_envelope(value, expected_id)
}

/// Test hook: strict `isError` boolean check without a live endpoint.
#[doc(hidden)]
pub fn tool_is_error_for_tests(result: &Value) -> Result<bool, PlugError> {
    tool_is_error(result)
}
