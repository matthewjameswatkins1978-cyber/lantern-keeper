//! LK-HOME-001 end-to-end compatibility test for Track A (hosted ordinary-note
//! migration) + Track B (opt-in bearer-authenticated write-capable hosted MCP
//! ingress).
//!
//! Exercises the real `lighting` binary (`CARGO_BIN_EXE_lighting`) over HTTP
//! against a disposable embedded SurrealKV store:
//!   1. Startup fail-closed guard when `LIGHTING_HOSTED_MCP_PORT` is set with
//!      `LIGHTING_AUTH_MODE=off` or `WARDEN_PUBLIC_DEMO=1`.
//!   2. Synthetic D1 SQL fixture -> `lighting d1-convert` -> `lighting restore`:
//!      plain-text `memory_item` (`kind='note'`), matching `source`, valid
//!      `remember_idempotency`, `mutation_receipt`, `belief_revision`, plus
//!      `access_principal`/`access_credential`/`access_grant` for `alice`
//!      (read+write `project:workshop`), `bob` (read-only `project:workshop`),
//!      and `dot` (read+write `project:dot` only).
//!   3. Unauthenticated refusal (HTTP 401), `initialize`, `tools/list`,
//!      `lantern_status`, `lantern_list_notes`, `lantern_get_source`,
//!      `lantern_get_section`, cross-scope refusal (`dot`), read-only ceiling
//!      (`bob`), migrated idempotency replay & conflict, live `lantern_remember`
//!      write/readback/replay, individual credential revocation & restart
//!      persistence, and export/restore `export_hash` parity.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use lighting_core::{Scope, identity::credential_fingerprint, scope_hash};
use lighting_store_surreal::{StoreConfig, SurrealIdentityRepository, SurrealStore};
use serde_json::{Value, json};
use uuid::Uuid;

const ALICE_TOKEN: &str = "lk-home-001-synthetic-alice-token";
const BOB_TOKEN: &str = "lk-home-001-synthetic-bob-token";
const DOT_TOKEN: &str = "lk-home-001-synthetic-dot-token";

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-hosted-mcp-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

fn free_port() -> Result<u16, std::io::Error> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

struct ChildGuard(Child);

impl ChildGuard {
    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.auth_level = "root".to_owned();
    config.path = path;
    config.namespace = "lk_home_hosted_mcp".to_owned();
    config.database = "compat".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn spawn_hosted_server(
    store_path: &Path,
    cwd: &Path,
    native_port: u16,
    hosted_port: u16,
) -> Result<ChildGuard, std::io::Error> {
    let child = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(cwd)
        .env("WARDEN_PUBLIC_DEMO", "0")
        .env("LIGHTING_AUTH_MODE", "require")
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", native_port.to_string())
        .env("LIGHTING_HOSTED_MCP_PORT", hosted_port.to_string())
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat")
        .env_remove("LIGHTING_SURREAL_USERNAME")
        .env_remove("LIGHTING_SURREAL_PASSWORD")
        .arg("serve")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok(ChildGuard(child))
}

async fn wait_for_health(
    client: &reqwest::Client,
    server: &mut ChildGuard,
    native_port: u16,
) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{native_port}/health/ready");
    for _ in 0..80 {
        if let Ok(Some(status)) = server.0.try_wait() {
            use std::io::Read as _;
            let mut stderr = String::new();
            if let Some(mut pipe) = server.0.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            let mut stdout = String::new();
            if let Some(mut pipe) = server.0.stdout.take() {
                let _ = pipe.read_to_string(&mut stdout);
            }
            return Err(format!(
                "lighting serve exited early ({status}): stdout={stdout} stderr={stderr}"
            ));
        }
        if let Ok(resp) = client.get(&url).send().await
            && resp.status().is_success()
        {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    Err(format!(
        "lighting serve on port {native_port} did not become healthy"
    ))
}

async fn mcp_post(
    client: &reqwest::Client,
    hosted_port: u16,
    token: Option<&str>,
    body: Value,
) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let url = format!("http://127.0.0.1:{hosted_port}/mcp");
    let mut req = client.post(url).json(&body);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    let status = resp.status().as_u16();
    let text = resp.text().await?;
    let json = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text)?
    };
    Ok((status, json))
}

fn parse_tool_payload(rpc: &Value) -> Value {
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool response must contain text content: {rpc}"));
    serde_json::from_str(text).expect("tool payload must be valid JSON")
}

fn parse_cli_json(stdout: &[u8]) -> Result<Value, Box<dyn std::error::Error>> {
    let text = String::from_utf8_lossy(stdout);
    let start = text.find('{').ok_or("CLI printed no JSON")?;
    let end = text.rfind('}').ok_or("CLI printed no JSON")?;
    Ok(serde_json::from_str(&text[start..=end])?)
}

#[test]
fn hosted_mcp_refuses_insecure_startup_modes() -> Result<(), Box<dyn std::error::Error>> {
    let cwd = scratch("guard-cwd");
    let store_path = scratch("guard-store");
    std::fs::create_dir_all(&cwd)?;
    let native_port = free_port()?;
    let hosted_port = free_port()?;

    let auth_off = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("WARDEN_PUBLIC_DEMO", "0")
        .env("LIGHTING_AUTH_MODE", "off")
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", native_port.to_string())
        .env("LIGHTING_HOSTED_MCP_PORT", hosted_port.to_string())
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .arg("serve")
        .output()?;
    assert!(
        !auth_off.status.success(),
        "hosted MCP must refuse LIGHTING_AUTH_MODE=off"
    );

    let public_demo = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("WARDEN_PUBLIC_DEMO", "1")
        .env("LIGHTING_AUTH_MODE", "require")
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", native_port.to_string())
        .env("LIGHTING_HOSTED_MCP_PORT", hosted_port.to_string())
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .arg("serve")
        .output()?;
    assert!(
        !public_demo.status.success(),
        "hosted MCP must refuse WARDEN_PUBLIC_DEMO=1"
    );

    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn migrated_notes_and_authenticated_hosted_mcp_parity()
-> Result<(), Box<dyn std::error::Error>> {
    let cwd = scratch("cwd");
    let sql_path = cwd.join("fixture.sql");
    let converted_dir = scratch("converted");
    let store_path = scratch("store");
    let export_a = scratch("export-a");
    let restore_b = scratch("restore-b");
    let export_b = scratch("export-b");
    std::fs::create_dir_all(&cwd)?;

    // Build a synthetic D1 export matching actual hosted note + replay + history shapes.
    let workshop_scope = Scope::from([("project".to_owned(), "workshop".to_owned())]);
    let workshop_hash = scope_hash(&workshop_scope);
    let dot_scope = Scope::from([("project".to_owned(), "dot".to_owned())]);
    let dot_hash = scope_hash(&dot_scope);

    let note_body = "# Migrated Heading\n\nPlain-text ordinary note body with unicode: 雪.";
    let note_hash = lantern_mcp_core::sha256_hex(note_body);
    let source_id = &note_hash[..32];
    let caller_key = "migrated-note-k1";
    let composite_key =
        lantern_mcp_core::idempotency_composite_key("alice", &workshop_hash, caller_key);
    let envelope = lighting_core::WRITE_ENVELOPE_VERSION;
    let payload_hash =
        lantern_mcp_core::remember_payload_hash(envelope, &composite_key, &note_hash);
    let memory_id = lantern_mcp_core::deterministic_id("memory", &composite_key, &payload_hash);
    let receipt_id = lantern_mcp_core::deterministic_id("receipt", &composite_key, &payload_hash);
    let at = "2026-12-14T00:00:00.000000000Z";
    let result_json = json!({
        "receipt_id": receipt_id,
        "source_id": source_id,
        "memory_id": memory_id,
        "envelope_version": envelope,
        "accepted_at": at,
        "scope_hash": workshop_hash,
        "replayed": false,
    })
    .to_string();

    let alice_fp = credential_fingerprint(ALICE_TOKEN)?;
    let bob_fp = credential_fingerprint(BOB_TOKEN)?;
    let dot_fp = credential_fingerprint(DOT_TOKEN)?;

    let belief_payload = json!({
        "subject": "earth-target",
        "predicate": "status",
        "value": "provisional",
        "current_value": "provisional",
        "state": "sound",
        "scope": { "project": "workshop" },
        "holder": { "agent": "alice" }
    })
    .to_string()
    .replace('\'', "''");
    let archived_replay_key =
        lantern_mcp_core::idempotency_composite_key("alice", &workshop_hash, "archived-legacy-k1");
    let archived_replay_hash = "0".repeat(64);
    let archived_replay_result = json!({
        "receipt_id": "legacy-rcpt-0",
        "source_id": source_id,
        "memory_id": "legacy-mem-0",
        "envelope_version": envelope,
        "accepted_at": at,
        "scope_hash": workshop_hash,
        "replayed": false,
    })
    .to_string();

    let sql = format!(
        "INSERT INTO source (id,kind,title,content,fingerprint,created_at) VALUES \
         ('{source_id}','note','migrated-note','{note_body}','{note_hash}','{at}');\n\
         INSERT INTO memory_item (id,scope_hash,content,kind,salience,archived,payload,created_at,source_id,actor) VALUES \
         ('{memory_id}','{workshop_hash}','{note_body}','note',0.0,0,'{note_body}','{at}','{source_id}','alice');\n\
         INSERT INTO source_alias (scope_hash,alias_norm,source_id,created_at) VALUES \
         ('{workshop_hash}','workshop handbook','{source_id}','{at}');\n\
         INSERT INTO remember_idempotency (key,principal,scope_hash,idempotency_key,payload_hash,result_json,created_at) VALUES \
         ('{composite_key}','alice','{workshop_hash}','{caller_key}','{payload_hash}','{result_json}','{at}'),\
         ('{archived_replay_key}','alice','{workshop_hash}','archived-legacy-k1','{archived_replay_hash}','{archived_replay_result}','{at}');\n\
         INSERT INTO mutation_receipt (receipt_id,envelope_version,principal,scope_hash,payload_hash,staged,accepted_at) VALUES \
         ('legacy-rcpt-1','{envelope}','alice','{workshop_hash}','{payload_hash}',1,'{at}');\n\
         INSERT INTO belief (id,scope_hash,scope,holder_key,subject_key,predicate_key,current_value,state,stale,stale_since,stale_reason,dependency_generation,updated_at,payload) VALUES \
         ('belief-ws-1','{workshop_hash}','{{\"project\":\"workshop\"}}','holder-alice','earth-target','status','provisional','sound',0,NULL,NULL,1,'{at}','{belief_payload}');\n\
         INSERT INTO belief_revision (id,belief_id,from_updated_at,payload,created_at) VALUES \
         ('rev-1','belief-ws-1','2026-12-13T00:00:00Z','{{\"actor\":\"alice\",\"note\":\"initial\"}}','{at}');\n\
         INSERT INTO access_principal (principal,workshop_steward,state,revision,updated_at,cas_nonce) VALUES \
         ('alice',0,'active',1,'{at}','n1'),\
         ('bob',0,'active',1,'{at}','n2'),\
         ('dot',0,'active',1,'{at}','n3');\n\
         INSERT INTO access_credential (token_sha256,principal,state,created_at,revoked_at) VALUES \
         ('{alice_fp}','alice','active','{at}',NULL),\
         ('{bob_fp}','bob','active','{at}',NULL),\
         ('{dot_fp}','dot','active','{at}',NULL);\n\
         INSERT INTO access_grant (principal,scope_json,can_read,can_write) VALUES \
         ('alice','{{\"project\":\"workshop\"}}',1,1),\
         ('bob','{{\"project\":\"workshop\"}}',1,0),\
         ('dot','{{\"project\":\"dot\"}}',1,1);"
    );
    std::fs::write(&sql_path, sql)?;

    // 1. Convert D1 SQL -> logical export -> restore into disposable store.
    let convert_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .args([
            "d1-convert",
            sql_path.to_str().expect("utf-8"),
            converted_dir.to_str().expect("utf-8"),
        ])
        .output()?;
    assert!(
        convert_out.status.success(),
        "d1-convert failed: {}",
        String::from_utf8_lossy(&convert_out.stderr)
    );

    let restore_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat")
        .args(["restore", converted_dir.to_str().expect("utf-8")])
        .output()?;
    assert!(
        restore_out.status.success(),
        "restore failed: {}",
        String::from_utf8_lossy(&restore_out.stderr)
    );

    // 2. Start `lighting serve` with private hosted MCP listener enabled.
    let native_port = free_port()?;
    let hosted_port = free_port()?;
    let mut server = spawn_hosted_server(&store_path, &cwd, native_port, hosted_port)?;
    let client = reqwest::Client::new();
    wait_for_health(&client, &mut server, native_port).await?;

    // Unauthenticated request must fail closed with 401.
    let (status, _) = mcp_post(
        &client,
        hosted_port,
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await?;
    assert_eq!(status, 401, "unauthenticated /mcp must return 401");

    // `initialize` & `tools/list` for authenticated principal.
    let (status, init_resp) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": { "protocolVersion": "2025-11-25" }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(init_resp["result"]["protocolVersion"], "2025-11-25");

    let (status, list_resp) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }),
    )
    .await?;
    assert_eq!(status, 200);
    let tool_names: Vec<&str> = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "lantern_status",
        "lantern_search",
        "lantern_context",
        "lantern_why",
        "lantern_correct",
        "lantern_remember",
        "lantern_get_source",
        "lantern_get_section",
        "lantern_list_notes",
    ] {
        assert!(
            tool_names.contains(&expected),
            "tools/list missing {expected}: {tool_names:?}"
        );
    }

    // `bob` (read-only on workshop) can read migrated plain-text note & section.
    let (status, notes_resp) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "lantern_list_notes",
                "arguments": { "scope": { "project": "workshop" } }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    let notes_payload = parse_tool_payload(&notes_resp);
    assert_eq!(notes_payload["count"], 1, "{notes_payload}");
    assert_eq!(notes_payload["notes"][0]["content"], note_body);
    assert_eq!(notes_payload["notes"][0]["source_id"], source_id);

    let (status, sec_resp) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "lantern_get_section",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "source_id": source_id,
                    "heading": "Migrated Heading"
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    let sec_payload = parse_tool_payload(&sec_resp);
    assert_eq!(sec_payload["matches"], 1, "{sec_payload}");
    assert!(
        sec_payload["sections"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Plain-text ordinary note body")
    );

    // `dot` (scoped ONLY to `project:dot`) must be refused on `project:workshop`.
    for (tool, args) in [
        (
            "lantern_search",
            json!({ "scope": { "project": "workshop" }, "query": "Plain-text" }),
        ),
        (
            "lantern_context",
            json!({ "scope": { "project": "workshop" }, "query": "Plain-text" }),
        ),
        (
            "lantern_why",
            json!({ "scope": { "project": "workshop" }, "belief_id": "belief-ws-1" }),
        ),
        (
            "lantern_correct",
            json!({
                "scope": { "project": "workshop" },
                "belief_id": "belief-ws-1",
                "expected_revision": at,
                "new_value": "tampered",
                "idempotency_key": "dot-correct"
            }),
        ),
        (
            "lantern_list_notes",
            json!({ "scope": { "project": "workshop" } }),
        ),
        (
            "lantern_get_source",
            json!({ "scope": { "project": "workshop" }, "source_id": source_id }),
        ),
        (
            "lantern_remember",
            json!({
                "scope": { "project": "workshop" },
                "content": "cross-scope write",
                "idempotency_key": "dot-cross"
            }),
        ),
    ] {
        let (status, resp) = mcp_post(
            &client,
            hosted_port,
            Some(DOT_TOKEN),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            }),
        )
        .await?;
        assert_eq!(status, 200);
        assert_eq!(
            resp["result"]["isError"], true,
            "dot must be refused on {tool}: {resp}"
        );
        let err = parse_tool_payload(&resp);
        assert_eq!(err["typed"], "forbidden", "{err}");
    }

    // `bob` (read-only ceiling) must be refused on `lantern_remember`.
    let (status, bob_write) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "bob cannot write",
                    "idempotency_key": "bob-write"
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(bob_write["result"]["isError"], true);
    assert_eq!(parse_tool_payload(&bob_write)["typed"], "forbidden");

    // `alice` replays the migrated `remember_idempotency` entry -> `replayed: true`.
    let (_, replay_ok) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": note_body,
                    "idempotency_key": caller_key
                }
            }
        }),
    )
    .await?;
    let replay_payload = parse_tool_payload(&replay_ok);
    assert_eq!(replay_payload["replayed"], true, "{replay_payload}");
    assert_eq!(replay_payload["receipt_id"], receipt_id);
    assert_eq!(replay_payload["memory_id"], memory_id);
    assert_eq!(replay_payload["source_id"], source_id);

    // Same key with different content -> `idempotency_conflict`.
    let (_, replay_conflict) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "mutated content",
                    "idempotency_key": caller_key
                }
            }
        }),
    )
    .await?;
    assert_eq!(
        replay_conflict["error"]["data"]["typed"], "idempotency_conflict",
        "{replay_conflict}"
    );

    // Archived (unprovable) historical remember_idempotency key MUST refuse re-execution.
    let (_, archived_replay_deny) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 90,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "should never execute",
                    "idempotency_key": "archived-legacy-k1"
                }
            }
        }),
    )
    .await?;
    assert_eq!(
        archived_replay_deny["error"]["data"]["typed"], "idempotency_conflict",
        "archived remember_idempotency key must fail closed: {archived_replay_deny}"
    );

    // `lantern_search`: ordinary note, explicit alias lane, and migrated belief.
    let (_, search_note) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "tools/call",
            "params": {
                "name": "lantern_search",
                "arguments": { "scope": { "project": "workshop" }, "query": "Plain-text ordinary note" }
            }
        }),
    )
    .await?;
    let search_note_payload = parse_tool_payload(&search_note);
    assert!(
        search_note_payload["count"].as_u64().unwrap_or(0) >= 1,
        "search must find migrated ordinary note: {search_note_payload}"
    );
    assert_eq!(search_note_payload["results"][0]["kind"], "note");

    let (_, search_alias) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 92,
            "method": "tools/call",
            "params": {
                "name": "lantern_search",
                "arguments": { "scope": { "project": "workshop" }, "query": "workshop handbook" }
            }
        }),
    )
    .await?;
    let search_alias_payload = parse_tool_payload(&search_alias);
    assert_eq!(
        search_alias_payload["lanes"],
        json!(["source-alias"]),
        "{search_alias_payload}"
    );
    assert_eq!(search_alias_payload["results"][0]["source_id"], source_id);

    // `lantern_context`: returns budgeted pack across notes + beliefs.
    let (_, ctx_resp) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 93,
            "method": "tools/call",
            "params": {
                "name": "lantern_context",
                "arguments": { "scope": { "project": "workshop" }, "query": "earth-target provisional" }
            }
        }),
    )
    .await?;
    let ctx_payload = parse_tool_payload(&ctx_resp);
    assert!(
        ctx_payload["count"].as_u64().unwrap_or(0) >= 1,
        "context must return migrated belief: {ctx_payload}"
    );
    assert_eq!(ctx_payload["items"][0]["kind"], "belief");
    assert_eq!(ctx_payload["items"][0]["belief_id"], "belief-ws-1");

    // `lantern_why`: returns belief detail + archived belief_revision lineage.
    let (_, why_resp) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 94,
            "method": "tools/call",
            "params": {
                "name": "lantern_why",
                "arguments": { "scope": { "project": "workshop" }, "belief_id": "belief-ws-1" }
            }
        }),
    )
    .await?;
    let why_payload = parse_tool_payload(&why_resp);
    assert_eq!(why_payload["belief"]["belief_id"], "belief-ws-1");
    assert_eq!(why_payload["belief"]["current_value"], "provisional");
    assert_eq!(
        why_payload["lineage"].as_array().map(|v| v.len()),
        Some(1),
        "why must surface archived belief_revision lineage: {why_payload}"
    );
    let expected_rev = why_payload["next_correction_target"]["expected_revision"]
        .as_str()
        .expect("expected_revision")
        .to_owned();

    // `bob` (read-only) must be refused on `lantern_correct`.
    let (_, bob_correct) = mcp_post(
        &client,
        hosted_port,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 95,
            "method": "tools/call",
            "params": {
                "name": "lantern_correct",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "belief_id": "belief-ws-1",
                    "expected_revision": expected_rev,
                    "new_value": "bob-blocked",
                    "idempotency_key": "bob-correct-1"
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&bob_correct)["typed"], "forbidden");

    // `alice` (read+write) corrects belief, replays identically, and stale revision conflicts.
    let (_, alice_correct) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 96,
            "method": "tools/call",
            "params": {
                "name": "lantern_correct",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "belief_id": "belief-ws-1",
                    "expected_revision": expected_rev,
                    "new_value": "qualified",
                    "idempotency_key": "alice-correct-1"
                }
            }
        }),
    )
    .await?;
    let correct_payload = parse_tool_payload(&alice_correct);
    assert_eq!(correct_payload["replayed"], false, "{correct_payload}");
    assert_eq!(correct_payload["value"], "qualified");

    let (_, alice_correct_replay) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 97,
            "method": "tools/call",
            "params": {
                "name": "lantern_correct",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "belief_id": "belief-ws-1",
                    "expected_revision": expected_rev,
                    "new_value": "qualified",
                    "idempotency_key": "alice-correct-1"
                }
            }
        }),
    )
    .await?;
    let correct_replay_payload = parse_tool_payload(&alice_correct_replay);
    assert_eq!(correct_replay_payload["replayed"], true);
    assert_eq!(
        correct_replay_payload["receipt_id"],
        correct_payload["receipt_id"]
    );

    let (_, stale_conflict) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 98,
            "method": "tools/call",
            "params": {
                "name": "lantern_correct",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "belief_id": "belief-ws-1",
                    "expected_revision": expected_rev,
                    "new_value": "stale-race",
                    "idempotency_key": "alice-correct-2"
                }
            }
        }),
    )
    .await?;
    assert_eq!(
        stale_conflict["error"]["data"]["typed"], "revision_conflict",
        "{stale_conflict}"
    );

    // `alice` writes a new note, reads it back, and replays it.
    let new_body = "# Live Note\n\nWritten through hosted MCP.";
    let (_, live_write) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": new_body,
                    "idempotency_key": "live-write-1"
                }
            }
        }),
    )
    .await?;
    let live_payload = parse_tool_payload(&live_write);
    assert_eq!(live_payload["replayed"], false, "{live_payload}");
    let live_source_id = live_payload["source_id"]
        .as_str()
        .expect("source_id")
        .to_owned();

    let (_, live_source) = mcp_post(
        &client,
        hosted_port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "lantern_get_source",
                "arguments": { "scope": { "project": "workshop" }, "source_id": live_source_id }
            }
        }),
    )
    .await?;
    assert_eq!(
        parse_tool_payload(&live_source)["source"]["content"],
        new_body
    );

    // `dot` writes to its own isolated scope `project:dot` (does not leak to `workshop`).
    let (_, dot_write) = mcp_post(
        &client,
        hosted_port,
        Some(DOT_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "dot" },
                    "content": "dot private note",
                    "idempotency_key": "dot-own-1"
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&dot_write)["scope_hash"], dot_hash);

    // 3. Stop server, revoke `bob`'s credential individually, restart, and verify.
    server.stop();
    let store = SurrealStore::connect(&embedded_config(store_path.clone())).await?;
    let revoked = SurrealIdentityRepository::new(store.clone())
        .revoke_credential(&bob_fp)
        .await?;
    assert!(revoked, "bob credential must be revoked");
    store.shutdown().await?;

    let native_port_2 = free_port()?;
    let hosted_port_2 = free_port()?;
    let mut server_2 = spawn_hosted_server(&store_path, &cwd, native_port_2, hosted_port_2)?;
    wait_for_health(&client, &mut server_2, native_port_2).await?;

    // `bob` is now rejected (401) while `alice` continues reading both migrated + live notes.
    let (bob_status, _) = mcp_post(
        &client,
        hosted_port_2,
        Some(BOB_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "lantern_status", "arguments": {} }
        }),
    )
    .await?;
    assert_eq!(bob_status, 401, "revoked bob credential must return 401");

    let (alice_status, alice_list) = mcp_post(
        &client,
        hosted_port_2,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "lantern_list_notes",
                "arguments": { "scope": { "project": "workshop" } }
            }
        }),
    )
    .await?;
    assert_eq!(alice_status, 200);
    assert_eq!(parse_tool_payload(&alice_list)["count"], 2);
    server_2.stop();

    // 4. Export -> restore -> re-export hash parity (including hosted_note, hosted_remember_replay, hosted_history).
    let exp_a_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat")
        .args(["export", export_a.to_str().expect("utf-8")])
        .output()?;
    assert!(exp_a_out.status.success());
    let exp_a_json = parse_cli_json(&exp_a_out.stdout)?;
    assert_eq!(exp_a_json["record_counts"]["hosted_note"], 3);
    assert_eq!(exp_a_json["record_counts"]["hosted_remember_replay"], 3);
    assert_eq!(exp_a_json["record_counts"]["hosted_source_alias"], 1);
    assert_eq!(exp_a_json["record_counts"]["hosted_history"], 4);

    let rest_b_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &restore_b)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat_b")
        .args(["restore", export_a.to_str().expect("utf-8")])
        .output()?;
    assert!(rest_b_out.status.success());

    let exp_b_out = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &restore_b)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat_b")
        .args(["export", export_b.to_str().expect("utf-8")])
        .output()?;
    assert!(exp_b_out.status.success());
    let exp_b_json = parse_cli_json(&exp_b_out.stdout)?;
    assert_eq!(
        exp_a_json["export_hash"], exp_b_json["export_hash"],
        "hosted_note / hosted_remember_replay / hosted_history must roundtrip with identical export_hash"
    );

    let _ = std::fs::remove_dir_all(&cwd);
    let _ = std::fs::remove_dir_all(&converted_dir);
    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&export_a);
    let _ = std::fs::remove_dir_all(&restore_b);
    let _ = std::fs::remove_dir_all(&export_b);
    Ok(())
}
