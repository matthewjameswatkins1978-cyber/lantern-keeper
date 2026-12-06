//! LP-001 wire-contract tests for the lantern-plug client.
//!
//! Offline: they verify request construction, typed error classification and
//! fixture parsing against the shared fixtures in `fixtures/lp001/`. The
//! live hosted proof is recorded separately in docs/LANTERN_PLUG_INVENTORY.md;
//! an optional ignored live test runs only when explicit environment
//! credentials are provided.

use lantern_plug::{
    PlugConfig, PlugError, RememberReceipt, SearchResults, SourceRecord, Status,
    WRITE_ENVELOPE_VERSION,
};
use serde_json::{Value, json};

fn fixture(rel: &str) -> Value {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let path = std::path::Path::new(manifest)
        .join("../../fixtures/lp001")
        .join(rel);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("fixture {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("fixture {rel}: {error}"))
}

fn strip_provenance(value: &Value) -> &Value {
    value
        .get("_provenance")
        .expect("fixture must record provenance");
    // All contract assertions read only the non-provenance fields.
    value
}

#[test]
fn parses_live_status_fixture() {
    let fixture = fixture("observed-live/status-result.json");
    strip_provenance(&fixture);
    let status: Status = serde_json::from_value(fixture).expect("status fixture must parse");
    assert_eq!(status.server, "lantern-keeper-mcp");
    assert_eq!(status.version, "0.2.1");
    assert_eq!(status.protocol, "2026-07-28");
    assert_eq!(status.schema_version, "hosted-2");
    assert!(!status.legacy_native_write_path);
}

#[test]
fn parses_expected_remember_receipt() {
    let fixture = fixture("expected/remember-receipt.json");
    strip_provenance(&fixture);
    let receipt: RememberReceipt =
        serde_json::from_value(fixture).expect("receipt fixture must parse");
    assert_eq!(receipt.envelope_version, WRITE_ENVELOPE_VERSION);
    assert!(!receipt.replayed);
}

#[test]
fn replay_flag_round_trips() {
    let replayed = json!({
        "receipt_id": "r", "source_id": "s", "memory_id": "m",
        "envelope_version": WRITE_ENVELOPE_VERSION,
        "accepted_at": "2026-01-01T00:00:00.000000000Z",
        "scope_hash": "h", "replayed": true
    });
    let receipt: RememberReceipt =
        serde_json::from_value(replayed).expect("replayed receipt must parse");
    assert!(receipt.replayed);
}

#[test]
fn parses_live_search_fixture() {
    let fixture = fixture("observed-live/search-result.json");
    strip_provenance(&fixture);
    let results: SearchResults =
        serde_json::from_value(fixture).expect("search fixture must parse");
    // The live capture reported count=3; the fixture is trimmed to the first
    // result, so parsed length is 1 while the reported count stays 3.
    assert_eq!(results.count, 3);
    assert_eq!(results.results.len(), 1);
    assert!(results.truncated);
    let first = &results.results[0];
    assert_eq!(first.kind, "note");
    assert_eq!(first.match_kind, "exact");
    assert_eq!(first.source_id.len(), 32);
}

#[test]
fn parses_live_get_source_fixture() {
    let fixture = fixture("observed-live/get-source-result.json");
    strip_provenance(&fixture);
    let record: SourceRecord =
        serde_json::from_value(fixture["source"].clone()).expect("source fixture must parse");
    assert!(!record.truncated);
    assert_eq!(record.source_id, "16ec8ae45a60ce6bfcf95d91e8bfb8d9");
    // Exact-readback invariant: source_id is the first 32 hex of fingerprint.
    assert!(record.fingerprint.starts_with(&record.source_id));
    assert!(record.content_bytes > 0);
}

#[test]
fn classifies_forbidden_write_refusal() {
    let fixture = fixture("observed-live/forbidden-write-tool-result.json");
    strip_provenance(&fixture);
    let error = lantern_plug::classify_domain_refusal_for_tests(fixture);
    match error {
        PlugError::Forbidden(message) => {
            assert!(message.contains("lacks write permission"));
        }
        other => panic!("expected Forbidden, got {other:?}"),
    }
}

#[test]
fn classifies_cross_scope_forbidden_refusal() {
    let fixture = fixture("observed-live/forbidden-scope-tool-result.json");
    strip_provenance(&fixture);
    let error = lantern_plug::classify_domain_refusal_for_tests(fixture);
    assert!(matches!(error, PlugError::Forbidden(_)));
}

#[test]
fn classifies_idempotency_conflict_transport_error() {
    let fixture = fixture("expected/idempotency-conflict-error.json");
    strip_provenance(&fixture);
    let error = fixture.get("error").cloned().expect("error object");
    let classified =
        lantern_plug::classify_rpc_error_for_tests(reqwest::StatusCode::CONFLICT, &error);
    assert!(matches!(classified, PlugError::IdempotencyConflict(_)));
}

#[test]
fn empty_search_discrepancy_is_recorded() {
    // Documents that hosted 0.2.1 returns unrelated candidates for a
    // no-match query. The client cannot distinguish relevance; this fixture
    // pins the observed behaviour for LP-002.
    let fixture = fixture("observed-live/empty-search-discrepancy.json");
    let _ = strip_provenance(&fixture);
    let results: SearchResults =
        serde_json::from_value(fixture).expect("discrepancy fixture must parse");
    assert_eq!(results.count, 3);
}

#[test]
fn local_argument_guards_mirror_server_rules() {
    let config = PlugConfig::new(
        "http://127.0.0.1:1/mcp",
        "test-token",
        json!({ "project": "lantern" }),
    );
    let client = lantern_plug::PlugClient::new(config).expect("client builds");
    let too_long = "k".repeat(129);
    assert!(matches!(
        client.remember("content", &too_long),
        Err(PlugError::Invalid(_))
    ));
    assert!(matches!(
        client.remember("content", "bad|key"),
        Err(PlugError::Invalid(_))
    ));
    assert!(matches!(
        client.remember("   ", "ok-key"),
        Err(PlugError::Invalid(_))
    ));
}

/// Optional live test against the hosted worker. Runs only when both
/// `LANTERN_PLUG_ENDPOINT` and `LANTERN_PLUG_TOKEN` are set, and performs
/// read-only calls (status, search) — never writes.
#[test]
#[ignore = "live hosted check; set LANTERN_PLUG_ENDPOINT and LANTERN_PLUG_TOKEN"]
fn live_read_only_status_and_search() {
    let endpoint = std::env::var("LANTERN_PLUG_ENDPOINT").expect("endpoint");
    let token = std::env::var("LANTERN_PLUG_TOKEN").expect("token");
    let config = PlugConfig::new(endpoint, token, json!({ "project": "lantern" }));
    let client = lantern_plug::PlugClient::new(config).expect("client builds");
    client.ping().expect("ping");
    let status = client.status().expect("status");
    assert_eq!(status.server, "lantern-keeper-mcp");
    let results = client.search("Lantern Plug", 3).expect("search");
    assert!(results.count >= 1);
}

// ---- negative wire-boundary fixtures (shared with the Python client) ----

#[test]
fn rejects_wrong_rpc_id_envelope() {
    let fixture = fixture("expected/negative/wrong-rpc-id.json");
    strip_provenance(&fixture);
    let error = lantern_plug::check_envelope_for_tests(&fixture, 1)
        .expect_err("an envelope whose id does not match the request must be rejected");
    assert!(matches!(error, PlugError::Protocol(_)), "{error}");
}

#[test]
fn rejects_malformed_envelope() {
    let fixture = fixture("expected/negative/malformed-envelope.json");
    strip_provenance(&fixture);
    let error = lantern_plug::check_envelope_for_tests(&fixture, 1)
        .expect_err("a non-2.0 envelope without a result must be rejected");
    assert!(matches!(error, PlugError::Protocol(_)), "{error}");
}

#[test]
fn rejects_is_error_that_is_not_a_boolean() {
    let fixture = fixture("expected/negative/is-error-not-boolean.json");
    strip_provenance(&fixture);
    let error = lantern_plug::tool_is_error_for_tests(&fixture)
        .expect_err("a string isError must never be coerced into success");
    assert!(matches!(error, PlugError::Protocol(_)), "{error}");
}

#[test]
fn search_fixture_with_wrong_field_types_fails_strict_parse() {
    let fixture = fixture("expected/negative/search-wrong-field-types.json");
    strip_provenance(&fixture);
    let parse: Result<SearchResults, _> = serde_json::from_value(fixture);
    assert!(
        parse.is_err(),
        "string counts and integer truncated flags must not coerce into typed results"
    );
}

#[test]
fn redirect_fixture_documents_refusal_contract() {
    let fixture = fixture("expected/negative/refuse-redirect.json");
    strip_provenance(&fixture);
    assert_eq!(fixture["http_status"], 302);
    assert!(
        fixture["expected_client_behaviour"]
            .as_str()
            .expect("behaviour documented")
            .starts_with("refuse")
    );
    // The Rust client is built with reqwest redirect Policy::none(); the
    // Python client refuses via an HTTPRedirectHandler that returns None.
}
