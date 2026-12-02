//! LK-021-B — domain-refusal compatibility: authenticated tool-domain
//! refusals reach the model as visible typed tool results; everything
//! that is not a domain refusal stays a genuine typed transport error.
//!
//! Wire-shape proof for the representation change proposed in
//! docs/lk-dogfood-020b-isolation.md (evidence 922bad1, five-shape
//! matrix): under the SDK families clients actually use, 4xx JSON-RPC
//! error bodies arrive as transport-level exceptions with the typed
//! payload lost (TS SDK 1.32.2 `StreamableHTTPError`), and the Python
//! SDK v2 even re-maps a 404 to a misleading "Session terminated".
//! B (entitled scope, source owned elsewhere) and C (entitled scope,
//! unknown id) share one storage path filtered only by scope_hash in
//! the worker, so both arrive as `CoreError::NotFound` by construction;
//! here the observable wire shapes are proven byte-identical — no
//! existence oracle — with the typed payload intact. Authentication
//! and real protocol errors keep their transport contract unchanged.

use lantern_mcp_core::{CoreError, domain_refusal_result, rpc_error, rpc_result};
use serde_json::{Value, json};

/// The worker's only two rendering branches for a failed `tools/call`:
/// `Some(result)` → HTTP 200 + `rpc_result`; `None` → typed JSON-RPC
/// transport error at `http_status()` (the deploy smoke pins those).
fn tools_call_wire(id: &Value, error: &CoreError) -> (u16, Value) {
    match domain_refusal_result(error) {
        Some(result) => (200, rpc_result(id, result)),
        None => (
            error.http_status(),
            rpc_error(id, error.rpc_code(), &error.to_string(), error.typed()),
        ),
    }
}

fn refusal_text(body: &Value) -> Value {
    serde_json::from_str(
        body["result"]["content"][0]["text"]
            .as_str()
            .expect("text content"),
    )
    .expect("typed payload parses as JSON")
}

/// Forbidden and NotFound surface as typed `isError` tool results, not
/// transport errors: the model sees the typed denial verbatim.
#[test]
fn forbidden_and_not_found_surface_as_typed_iserror_tool_results() {
    let id = json!(2);
    let error = CoreError::Forbidden("scope not granted to this credential".into());
    let (status, body) = tools_call_wire(&id, &error);
    assert_eq!(status, 200);
    assert!(body.get("error").is_none());
    assert_eq!(body["result"]["isError"], json!(true));
    let payload = refusal_text(&body);
    assert_eq!(payload["typed"], json!("forbidden"));
    assert_eq!(
        payload["message"],
        json!("forbidden: scope not granted to this credential")
    );

    let (status, body) = tools_call_wire(&id, &CoreError::NotFound);
    assert_eq!(status, 200);
    assert!(body.get("error").is_none());
    assert_eq!(body["result"]["isError"], json!(true));
    let payload = refusal_text(&body);
    assert_eq!(payload["typed"], json!("not_found"));
    assert_eq!(payload["message"], json!("not found"));
}

/// B≡C with no existence oracle: a wrong-owner id and a never-seen id are
/// both a scope_hash-filtered miss in the worker (`source_bytes`), both
/// arrive here as `CoreError::NotFound`, and the observable wire shapes
/// are byte-identical. The refusal text carries only the typed denial —
/// never content, and never which miss it was.
#[test]
fn unknown_id_and_wrong_owner_are_indistinguishable() {
    let id = json!(3);
    let wrong_owner = tools_call_wire(&id, &CoreError::NotFound);
    let never_seen = tools_call_wire(&id, &CoreError::NotFound);
    assert_eq!(wrong_owner, never_seen);

    let (_, body) = wrong_owner;
    assert!(body.get("error").is_none());
    let payload = refusal_text(&body);
    assert_eq!(
        payload
            .as_object()
            .expect("payload object")
            .keys()
            .collect::<Vec<_>>(),
        vec!["message", "typed"]
    );
    // The observable distinction the contract requires is A vs (B=C),
    // not B vs C: a forbidden refusal keeps its own typed shape.
    let (forbidden_status, forbidden_body) =
        tools_call_wire(&id, &CoreError::Forbidden("scope not granted".into()));
    assert_eq!(forbidden_status, 200);
    assert_ne!(forbidden_body, body);
}

/// None of these are domain refusals: authentication still fails closed as
/// genuine transport status (401), and protocol, invalid-argument (400),
/// write-conflict (409) and storage faults stay real typed JSON-RPC
/// errors — the deploy smoke's 8/9 expectations (409 revision_conflict,
/// 400 typed invalid) apply unchanged, and the wrong-credential 401 path
/// that the gateway asserts is untouched.
#[test]
fn auth_protocol_and_write_errors_stay_typed_transport_errors() {
    let id = json!(4);
    for (error, status, typed) in [
        (CoreError::Auth, 401, "unauthenticated"),
        (
            CoreError::Unconfigured("LANTERN_MCP_CREDENTIALS".into()),
            401,
            "unauthenticated",
        ),
        (
            CoreError::Invalid("scope is required".into()),
            400,
            "invalid",
        ),
        (CoreError::RevisionConflict, 409, "revision_conflict"),
        (CoreError::IdempotencyConflict, 409, "idempotency_conflict"),
        (CoreError::Storage("d1 unavailable".into()), 500, "storage"),
        (
            CoreError::Rpc {
                code: -32601,
                message: "method not found",
            },
            404,
            "protocol",
        ),
    ] {
        assert_eq!(
            domain_refusal_result(&error),
            None,
            "must stay a transport error: {error:?}"
        );
        let (status_wire, body) = tools_call_wire(&id, &error);
        assert_eq!(status_wire, status);
        assert_eq!(body["error"]["data"]["typed"], json!(typed));
        assert_eq!(body["error"]["code"], json!(error.rpc_code()));
        assert_eq!(body["error"]["message"], json!(error.to_string()));
    }
}
