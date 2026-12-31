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
        "lantern_scopes",
        "lantern_resume",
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

    for (name, args) in [
        ("lantern_scopes", json!({})),
        ("lantern_status", json!({})),
        (
            "lantern_resume",
            json!({"scope":{"project":"workshop"},"query":"Migrated Heading"}),
        ),
        (
            "lantern_resume",
            json!({"scope":{"project":"other"},"query":"Migrated Heading"}),
        ),
        ("lantern_scopes", json!({"principal":"alice"})),
    ] {
        let (_,resp)=mcp_post(&client,hosted_port,Some(BOB_TOKEN),json!({"jsonrpc":"2.0","id":303,"method":"tools/call","params":{"name":name,"arguments":args}})).await?;
        if args.get("principal").is_some() {
            assert_eq!(resp["error"]["data"]["typed"], "invalid");
            continue;
        }
        let payload = parse_tool_payload(&resp);
        if args["scope"]["project"] == "other" {
            assert_eq!(payload["typed"], "forbidden");
        } else if name == "lantern_resume" {
            assert_eq!(payload["items"][0]["source_id"], source_id);
        } else {
            let identity = if name == "lantern_status" {
                &payload["identity"]
            } else {
                &payload
            };
            assert_eq!(identity["principal"], "bob");
            assert_eq!(
                identity["grants"],
                json!([{"scope":{"project":"workshop"},"can_read":true,"can_write":false}])
            );
        }
    }

    let (_,r)=mcp_post(&client,hosted_port,Some(BOB_TOKEN),json!({"jsonrpc":"2.0","id":504,"method":"tools/call","params":{"name":"lantern_search_projects","arguments":{"query":"Migrated Heading"}}})).await?;
    let groups = parse_tool_payload(&r);
    assert_eq!(groups["readable_scopes"], 1);
    assert_eq!(groups["groups"][0]["scope"]["project"], "workshop");
    assert_eq!(groups["groups"][0]["results"][0]["source_id"], source_id);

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
    let mut job = json!({"job_id":"dispatch77","goal":"publish digest","verified_progress":"draft","next_action":"review","blockers":"none","state":"proposed"});
    let mut previous = Value::Null;
    for state in ["proposed", "approved", "in_progress", "completed"] {
        job["state"] = json!(state);
        job["previous_source"] = previous.clone();
        if state == "completed" {
            job["evidence_source"] = json!(live_source_id);
            job["verified_progress"] = json!("published");
            job["next_action"] = json!("none");
        }
        let mut receipt = Value::Null;
        for retry in [false, true] {
            let (_,r)=mcp_post(&client,hosted_port_2,Some(ALICE_TOKEN),json!({"jsonrpc":"2.0","id":504,"method":"tools/call","params":{"name":"lantern_checkpoint","arguments":{"scope":{"project":"workshop"},"checkpoint":job}}})).await?;
            let body = parse_tool_payload(&r);
            assert_eq!(body["replayed"], retry, "{body}");
            if retry {
                assert_eq!(receipt, body["receipt_id"]);
            } else {
                receipt = body["receipt_id"].clone();
            }
            previous = body["source_id"].clone();
        }
    }
    let (_,r)=mcp_post(&client,hosted_port_2,Some(ALICE_TOKEN),json!({"jsonrpc":"2.0","id":505,"method":"tools/call","params":{"name":"lantern_resume","arguments":{"scope":{"project":"workshop"},"query":"dispatch77"}}})).await?;
    let history = parse_tool_payload(&r);
    assert_eq!(
        history["assessment"]["candidate_heads"],
        json!([previous]),
        "{history}"
    );
    assert_eq!(history["assessment"]["automatic_replay"], false);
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
    assert_eq!(exp_a_json["record_counts"]["hosted_note"], 7);
    assert_eq!(exp_a_json["record_counts"]["hosted_remember_replay"], 7);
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

fn spawn_single_port_mounted_server(
    store_path: &Path,
    cwd: &Path,
    port: u16,
) -> Result<ChildGuard, std::io::Error> {
    let child = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(cwd)
        .env("WARDEN_PUBLIC_DEMO", "0")
        .env("LIGHTING_AUTH_MODE", "require")
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", port.to_string())
        .env("LIGHTING_HOSTED_MCP_MOUNT", "1")
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", store_path)
        .env("LIGHTING_SURREAL_NAMESPACE", "lk_home_hosted_mcp")
        .env("LIGHTING_SURREAL_DATABASE", "compat_join")
        .env_remove("LIGHTING_HOSTED_MCP_PORT")
        .env_remove("LIGHTING_SURREAL_USERNAME")
        .env_remove("LIGHTING_SURREAL_PASSWORD")
        .arg("serve")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok(ChildGuard(child))
}

#[test]
fn single_port_hosted_mcp_mount_and_non_loopback_bind_fail_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let cwd = scratch("mount-guard-cwd");
    let store_path = scratch("mount-guard-store");
    std::fs::create_dir_all(&cwd)?;
    let port = free_port()?;

    let mount_auth_off = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("WARDEN_PUBLIC_DEMO", "0")
        .env("LIGHTING_AUTH_MODE", "off")
        .env("LIGHTING_HOST", "127.0.0.1")
        .env("LIGHTING_PORT", port.to_string())
        .env("LIGHTING_HOSTED_MCP_MOUNT", "1")
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .arg("serve")
        .output()?;
    assert!(
        !mount_auth_off.status.success(),
        "LIGHTING_HOSTED_MCP_MOUNT=1 must refuse LIGHTING_AUTH_MODE=off"
    );

    let non_loopback_auth_off = Command::new(env!("CARGO_BIN_EXE_lighting"))
        .current_dir(&cwd)
        .env("WARDEN_PUBLIC_DEMO", "0")
        .env("LIGHTING_AUTH_MODE", "off")
        .env("LIGHTING_HOST", "0.0.0.0")
        .env("LIGHTING_ALLOW_NON_LOOPBACK_AUTH", "1")
        .env("LIGHTING_PORT", port.to_string())
        .env("LIGHTING_STORAGE", "embedded-surrealkv")
        .env("LIGHTING_SURREAL_PATH", &store_path)
        .arg("serve")
        .output()?;
    assert!(
        !non_loopback_auth_off.status.success(),
        "LIGHTING_ALLOW_NON_LOOPBACK_AUTH=1 must refuse LIGHTING_AUTH_MODE=off"
    );

    let _ = std::fs::remove_dir_all(&store_path);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok(())
}

async fn seed_join_test_identity(
    store: &SurrealStore,
    identity: &SurrealIdentityRepository,
    id: &str,
    fingerprint: &str,
    pending_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use lighting_core::PrincipalId;
    use lighting_core::identity::{
        AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState, ScopeGrant,
    };
    use lighting_core::knockknock::{JoinRequest, VerifiedChannel, VerifiedRecipient};
    use lighting_store_surreal::knockknock_store::SurrealJoinRepository;

    let principal = PrincipalId::new(id)?;
    let grant = ScopeGrant::new(
        Scope::from([("project".into(), "workshop".into())]),
        true,
        true,
    )?;
    identity
        .upsert_principal(&AccessPrincipal::new(
            principal.clone(),
            PrincipalState::Active,
            PrincipalRole::Ordinary,
        ))
        .await?;
    identity
        .bind_credential(&Credential {
            token_sha256: fingerprint.to_owned(),
            principal: principal.clone(),
            state: CredentialState::Active,
            created_at: chrono::Utc::now(),
            revoked_at: None,
        })
        .await?;
    identity.set_grant(&principal, &grant).await?;

    let joins = SurrealJoinRepository::new(store.clone());
    joins.migrate().await?;
    let recipient =
        VerifiedRecipient::new("fixture", pending_id, VerifiedChannel::StewardInvitation)
            .expect("valid fixture recipient");
    let pending = JoinRequest::open(
        pending_id,
        pending_id,
        &recipient,
        vec![grant],
        "fixture-binding",
        chrono::Utc::now().timestamp(),
    )
    .expect("valid fixture join");
    joins.open(&pending, pending_id).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn ordinary_agent_access_knockknock_journey_on_single_port_mount()
-> Result<(), Box<dyn std::error::Error>> {
    use lighting_core::PrincipalId;
    use lighting_core::identity::{
        AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState, ScopeGrant,
    };

    let cwd = scratch("join-cwd");
    let store_path = scratch("join-store");
    std::fs::create_dir_all(&cwd)?;

    // Seed Lucy (steward) and Alice (ordinary) into an isolated store.
    let mut cfg = embedded_config(store_path.clone());
    cfg.database = "compat_join".to_owned();
    let store = SurrealStore::connect(&cfg).await?;
    store.initialise_schema().await?;
    let id_repo = SurrealIdentityRepository::new(store.clone());
    id_repo.migrate().await?;

    let lucy_token = "lk-home-001-lucy-steward-token";
    let lucy_fp = credential_fingerprint(lucy_token)?;
    let alice_fp = credential_fingerprint(ALICE_TOKEN)?;
    let agent_token = "lk-home-001-agent-ember-token";
    let agent_fp = credential_fingerprint(agent_token)?;
    let now = chrono::Utc::now();

    let lucy_id = PrincipalId::new("lucy-steward")?;
    id_repo
        .upsert_principal(&AccessPrincipal::new(
            lucy_id.clone(),
            PrincipalState::Active,
            PrincipalRole::Steward,
        ))
        .await?;
    id_repo
        .bind_credential(&Credential {
            token_sha256: lucy_fp,
            principal: lucy_id.clone(),
            state: CredentialState::Active,
            created_at: now,
            revoked_at: None,
        })
        .await?;
    id_repo
        .set_grant(
            &lucy_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "workshop".to_owned())]),
                true,
                true,
            )?,
        )
        .await?;

    let alice_id = PrincipalId::new("alice")?;
    id_repo
        .upsert_principal(&AccessPrincipal::new(
            alice_id.clone(),
            PrincipalState::Active,
            PrincipalRole::Ordinary,
        ))
        .await?;
    id_repo
        .bind_credential(&Credential {
            token_sha256: alice_fp,
            principal: alice_id.clone(),
            state: CredentialState::Active,
            created_at: now,
            revoked_at: None,
        })
        .await?;
    id_repo
        .set_grant(
            &alice_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "workshop".to_owned())]),
                true,
                true,
            )?,
        )
        .await?;
    let agent_principal = "agent-ember";
    seed_join_test_identity(
        &store,
        &id_repo,
        agent_principal,
        &agent_fp,
        "join-agent-ember-pending",
    )
    .await?;
    store.shutdown().await?;

    let port = free_port()?;
    let mut server = spawn_single_port_mounted_server(&store_path, &cwd, port)?;
    let client = reqwest::Client::new();
    wait_for_health(&client, &mut server, port).await?;

    // Public admission requires trusted recipient and credential proof.
    let join_resp = client
        .post(format!("http://127.0.0.1:{port}/api/v1/joins"))
        .bearer_auth(lucy_token)
        .json(&json!({
            "request_id": "join-agent-ember-1",
            "label": "Ember Workshop Agent",
            "issuer": "workshop-steward",
            "subject": "agent-ember",
            "binding_ref": "secret-hatch/agent-ember",
            "requested_grants": [{
                "scope": { "project": "workshop" },
                "can_read": true,
                "can_write": true
            }]
        }))
        .send()
        .await?;
    assert_eq!(join_resp.status().as_u16(), 403);
    let join_json: Value = join_resp.json().await?;
    assert_eq!(join_json["error"]["code"], "join_binding_unverified");

    let approve_resp = client
        .post(format!(
            "http://127.0.0.1:{port}/api/v1/joins/join-agent-ember-pending/decide"
        ))
        .bearer_auth(lucy_token)
        .json(&json!({
            "decision": "approve",
            "expected_revision": 0,
            "idempotency_key": "approve-agent-ember-1"
        }))
        .send()
        .await?;
    assert_eq!(approve_resp.status().as_u16(), 403);
    let approve_json: Value = approve_resp.json().await?;
    assert_eq!(approve_json["error"]["code"], "join_binding_unverified");

    // Step 3-4: Agent connects to mounted `/mcp` on the same port and reads/writes within scope.
    let (status, remember_resp) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "# Agent Ember Note\n\nAdmitted via Knockknock.",
                    "idempotency_key": "ember-write-1"
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(parse_tool_payload(&remember_resp)["replayed"], false);

    let (status, dot_refusal) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "lantern_search",
                "arguments": { "scope": { "project": "dot" }, "query": "Agent" }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(parse_tool_payload(&dot_refusal)["typed"], "forbidden");

    // Step 5: Unattended restart -> agent reconnects and reads without intervention.
    server.stop();
    let port2 = free_port()?;
    let mut server2 = spawn_single_port_mounted_server(&store_path, &cwd, port2)?;
    wait_for_health(&client, &mut server2, port2).await?;

    let (status, search_resp) = mcp_post(
        &client,
        port2,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "lantern_search",
                "arguments": { "scope": { "project": "workshop" }, "query": "Knockknock" }
            }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert!(
        parse_tool_payload(&search_resp)["count"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // Step 6: Non-admin (alice) cannot revoke; Lucy revokes agent-ember -> immediate 401 while alice works.
    let non_admin_revoke = client
        .post(format!(
            "http://127.0.0.1:{port2}/api/v1/principals/{agent_principal}/credentials/revoke"
        ))
        .bearer_auth(ALICE_TOKEN)
        .json(&json!({ "token_sha256": agent_fp }))
        .send()
        .await?;
    assert_eq!(non_admin_revoke.status().as_u16(), 403);

    let revoke_resp = client
        .post(format!(
            "http://127.0.0.1:{port2}/api/v1/principals/{agent_principal}/credentials/revoke"
        ))
        .bearer_auth(lucy_token)
        .json(&json!({ "token_sha256": agent_fp }))
        .send()
        .await?;
    assert_eq!(revoke_resp.status().as_u16(), 200);
    let revoke_json: Value = revoke_resp.json().await?;
    assert_eq!(revoke_json["revoked"], true);

    let (revoked_status, _) = mcp_post(
        &client,
        port2,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "lantern_status",
                "arguments": { "scope": { "project": "workshop" } }
            }
        }),
    )
    .await?;
    assert_eq!(revoked_status, 401);

    let (alice_status, alice_ok) = mcp_post(
        &client,
        port2,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "lantern_list_notes",
                "arguments": { "scope": { "project": "workshop" } }
            }
        }),
    )
    .await?;
    assert_eq!(alice_status, 200);
    assert!(
        !parse_tool_payload(&alice_ok)["notes"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    server2.stop();
    let _ = std::fs::remove_dir_all(&cwd);
    let _ = std::fs::remove_dir_all(&store_path);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn hosted_mcp_steward_tools_enforce_k08_isolation_and_lifecycle()
-> Result<(), Box<dyn std::error::Error>> {
    use lighting_core::PrincipalId;
    use lighting_core::identity::{
        AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState, ScopeGrant,
    };

    let cwd = scratch("k08-cwd");
    let store_path = scratch("k08-store");
    std::fs::create_dir_all(&cwd)?;

    let mut cfg = embedded_config(store_path.clone());
    cfg.database = "compat_join".to_owned();
    let store = SurrealStore::connect(&cfg).await?;
    store.initialise_schema().await?;
    let id_repo = SurrealIdentityRepository::new(store.clone());
    id_repo.migrate().await?;

    let lucy_token = "lk-home-001-lucy-k08-token";
    let lucy_fp = credential_fingerprint(lucy_token)?;
    let alice_fp = credential_fingerprint(ALICE_TOKEN)?;
    let agent_token = "lk-home-001-agent-k08-token";
    let agent_fp = credential_fingerprint(agent_token)?;
    let now = chrono::Utc::now();

    let lucy_id = PrincipalId::new("lucy-steward")?;
    id_repo
        .upsert_principal(&AccessPrincipal::new(
            lucy_id.clone(),
            PrincipalState::Active,
            PrincipalRole::Steward,
        ))
        .await?;
    id_repo
        .bind_credential(&Credential {
            token_sha256: lucy_fp,
            principal: lucy_id.clone(),
            state: CredentialState::Active,
            created_at: now,
            revoked_at: None,
        })
        .await?;
    id_repo
        .set_grant(
            &lucy_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "workshop".to_owned())]),
                true,
                true,
            )?,
        )
        .await?;

    let alice_id = PrincipalId::new("alice")?;
    id_repo
        .upsert_principal(&AccessPrincipal::new(
            alice_id.clone(),
            PrincipalState::Active,
            PrincipalRole::Ordinary,
        ))
        .await?;
    id_repo
        .bind_credential(&Credential {
            token_sha256: alice_fp,
            principal: alice_id.clone(),
            state: CredentialState::Active,
            created_at: now,
            revoked_at: None,
        })
        .await?;
    id_repo
        .set_grant(
            &alice_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "workshop".to_owned())]),
                true,
                true,
            )?,
        )
        .await?;
    id_repo
        .set_grant(
            &alice_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "outside".to_owned())]),
                true,
                false,
            )?,
        )
        .await?;
    let machine_token = "synthetic-k08-machine-bearer-00000000";
    let paired_token = "synthetic-k08-recipient-bearer-000000";
    let machine_id = PrincipalId::new("k08-enroller")?;
    id_repo
        .upsert_principal(&AccessPrincipal::new(
            machine_id.clone(),
            PrincipalState::Active,
            PrincipalRole::Enroller,
        ))
        .await?;
    id_repo
        .bind_credential(&Credential {
            token_sha256: credential_fingerprint(machine_token)?,
            principal: machine_id.clone(),
            state: CredentialState::Active,
            created_at: now,
            revoked_at: None,
        })
        .await?;
    id_repo
        .set_grant(
            &machine_id,
            &ScopeGrant::new(
                Scope::from([("project".to_owned(), "workshop".to_owned())]),
                true,
                true,
            )?,
        )
        .await?;
    let agent_principal = "agent-k08";
    seed_join_test_identity(
        &store,
        &id_repo,
        agent_principal,
        &agent_fp,
        "join-k08-pending",
    )
    .await?;
    store.shutdown().await?;

    let port = free_port()?;
    let mut server = spawn_single_port_mounted_server(&store_path, &cwd, port)?;
    let client = reqwest::Client::new();
    wait_for_health(&client, &mut server, port).await?;

    // 1. Ordinary agent (`alice`) sees ONLY the 13 memory tools and is refused on steward tools.
    let (status, alice_list) = mcp_post(
        &client,
        port,
        Some(ALICE_TOKEN),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await?;
    assert_eq!(status, 200);
    let alice_tools: Vec<&str> = alice_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(alice_tools.len(), 13, "{alice_tools:?}");
    assert!(
        !alice_tools
            .iter()
            .any(|name| name.starts_with("lantern_steward_"))
    );

    let (status, alice_steward_call) = mcp_post(
        &client,
        port,
        Some(ALICE_TOKEN),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "lantern_steward_list_joins", "arguments": {} }
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        parse_tool_payload(&alice_steward_call)["typed"],
        "forbidden"
    );

    // 2. Lucy (`steward`) sees all 19 tools (13 memory + 6 steward).
    let (status, lucy_list) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }),
    )
    .await?;
    assert_eq!(status, 200);
    let lucy_tools: Vec<&str> = lucy_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(lucy_tools.len(), 19, "{lucy_tools:?}");
    for expected in [
        "lantern_steward_list_joins",
        "lantern_steward_open_join",
        "lantern_steward_decide_join",
        "lantern_steward_inspect_principal",
        "lantern_steward_set_grant",
        "lantern_steward_revoke_credential",
    ] {
        assert!(lucy_tools.contains(&expected), "missing {expected}");
    }

    // 3. Out-of-ceiling scope (`project:dot`) and caller-supplied `actor` are refused.
    let (_, actor_spoof) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "lantern_steward_list_joins", "arguments": { "actor": "owner" } }
        }),
    )
    .await?;
    assert_eq!(actor_spoof["error"]["data"]["typed"], "invalid");

    let (_, ceiling_refused) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_open_join",
                "arguments": {
                    "request_id": "join-dot-oob",
                    "label": "Out of ceiling",
                    "issuer": "lucy",
                    "subject": "dot-oob",
                    "binding_ref": "secret-hatch/dot-oob",
                    "requested_grants": [{ "scope": { "project": "dot" }, "can_read": true, "can_write": false }]
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&ceiling_refused)["typed"], "forbidden");

    // 4. Caller assertions are refused. A separately seeded join is visible within ceiling.
    let (_, opened) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_open_join",
                "arguments": {
                    "request_id": "join-k08-1",
                    "label": "Agent K08",
                    "issuer": "workshop-steward",
                    "subject": "agent-k08",
                    "binding_ref": "secret-hatch/agent-k08",
                    "requested_grants": [{ "scope": { "project": "workshop" }, "can_read": true, "can_write": true }]
                }
            }
        }),
    )
    .await?;
    assert!(
        opened.to_string().contains("server-verified binding"),
        "{opened}"
    );

    let (_, listed) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "lantern_steward_list_joins", "arguments": {} }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&listed)["count"], 1);

    let (_, approved) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_decide_join",
                "arguments": {
                    "request_id": "join-k08-pending",
                    "expected_revision": 0,
                    "decision": "approve",
                    "idempotency_key": "approve-k08-1"
                }
            }
        }),
    )
    .await?;
    assert!(
        approved.to_string().contains("server-verified binding"),
        "{approved}"
    );

    let pairing_grants =
        json!([{"scope": {"project": "workshop"}, "can_read": true, "can_write": true}]);
    let pending = client
        .post(format!("http://127.0.0.1:{port}/api/v1/machine-enrollment"))
        .bearer_auth(machine_token)
        .json(&json!({
            "request_id": "join-k08-machine",
            "label": "Synthetic K08 recipient",
            "subject": "agents:k08",
            "proof_id": "proof-k08-machine",
            "credential_fingerprint": credential_fingerprint(paired_token)?,
            "proof_expires_at": chrono::Utc::now().timestamp() + 120,
            "requested_grants": pairing_grants,
        }))
        .send()
        .await?;
    assert_eq!(pending.status().as_u16(), 200);
    assert_eq!(pending.json::<Value>().await?["join"]["state"], "pending");

    let (_, decision) = mcp_post(&client, port, Some(lucy_token), json!({
        "jsonrpc": "2.0", "id": 81, "method": "tools/call", "params": {
            "name": "lantern_steward_decide_join",
            "arguments": {
                "request_id": "join-k08-machine", "expected_revision": 0, "decision": "approve",
                "idempotency_key": "approve-k08-machine",
                "grants": [{"scope": {"project": "workshop"}, "can_read": true, "can_write": false}]
            }
        }
    })).await?;
    let receipt = parse_tool_payload(&decision);
    assert_eq!(receipt["outcome"], "APPLIED", "{decision}");
    assert!(
        !decision
            .to_string()
            .contains(&credential_fingerprint(paired_token)?)
    );
    let (status, own_tools) = mcp_post(
        &client,
        port,
        Some(paired_token),
        json!({
            "jsonrpc": "2.0", "id": 82, "method": "tools/list", "params": {}
        }),
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        own_tools["result"]["tools"]
            .as_array()
            .expect("own tools")
            .len(),
        13
    );

    let (_, narrowed_write) = mcp_post(
        &client,
        port,
        Some(paired_token),
        json!({
            "jsonrpc": "2.0", "id": 83, "method": "tools/call", "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": {"project": "workshop"}, "content": "synthetic narrowing probe",
                    "idempotency_key": "k08-machine-write-refused"
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&narrowed_write)["typed"], "forbidden");

    for target in ["alice", "lucy-steward"] {
        for (tool, args) in [
            (
                "lantern_steward_inspect_principal",
                json!({"principal_id": target}),
            ),
            (
                "lantern_steward_set_grant",
                json!({
                    "principal_id": target, "scope": {"project": "workshop"}, "can_read": true, "can_write": false,
                }),
            ),
            (
                "lantern_steward_revoke_credential",
                json!({
                    "principal_id": target, "token_sha256": "0".repeat(64),
                }),
            ),
        ] {
            let (_, denied) = mcp_post(
                &client,
                port,
                Some(lucy_token),
                json!({
                    "jsonrpc": "2.0", "id": 80, "method": "tools/call",
                    "params": {"name": tool, "arguments": args},
                }),
            )
            .await?;
            let expected = if target == "lucy-steward" && tool == "lantern_steward_set_grant" {
                "may not alter own grants"
            } else {
                "outside the steward's authority"
            };
            assert!(denied.to_string().contains(expected), "{tool}: {denied}");
        }
    }

    // The independently seeded ordinary principal can still use the connector.
    let (_, agent_tools_resp) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list", "params": {} }),
    )
    .await?;
    assert_eq!(
        agent_tools_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        13
    );

    let (_, agent_write) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "# K08 Note\n\nSteward MCP approved.",
                    "idempotency_key": "k08-write-1"
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&agent_write)["replayed"], false);

    // Downgrade to read-only via `lantern_steward_set_grant` -> next write forbidden.
    let (_, narrowed) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_set_grant",
                "arguments": {
                    "principal_id": agent_principal,
                    "scope": { "project": "workshop" },
                    "can_read": true,
                    "can_write": false
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&narrowed)["can_write"], false);

    let (_, ro_refused) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "lantern_remember",
                "arguments": {
                    "scope": { "project": "workshop" },
                    "content": "should fail after downgrade",
                    "idempotency_key": "k08-write-2"
                }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&ro_refused)["typed"], "forbidden");

    // Inspect principal (no raw bearer) + revoke via `lantern_steward_revoke_credential`.
    let (_, inspected) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_inspect_principal",
                "arguments": { "principal_id": agent_principal }
            }
        }),
    )
    .await?;
    let inspected_str = inspected.to_string();
    assert!(!inspected_str.contains(agent_token));
    assert!(inspected_str.contains(&agent_fp));

    let (_, revoked) = mcp_post(
        &client,
        port,
        Some(lucy_token),
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "lantern_steward_revoke_credential",
                "arguments": { "principal_id": agent_principal, "token_sha256": agent_fp }
            }
        }),
    )
    .await?;
    assert_eq!(parse_tool_payload(&revoked)["revoked"], true);

    let (rev_status, _) = mcp_post(
        &client,
        port,
        Some(agent_token),
        json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": { "name": "lantern_status", "arguments": { "scope": { "project": "workshop" } } }
        }),
    )
    .await?;
    assert_eq!(rev_status, 401);

    server.stop();
    let _ = std::fs::remove_dir_all(&cwd);
    let _ = std::fs::remove_dir_all(&store_path);
    Ok(())
}
