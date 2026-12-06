# Lantern Plug — LP-001 Inventory, Contract and Evidence

Task LP-001 (first Lantern Plug work packet, LP-SPEC-001 rev 0.1 §9).
Branch `lk/plug-001`, baseline `2fe9cdce697638e5d8488642b6efaf70ccbdef36`
(origin/master, 0.2.1). Date: 2026-12-06. Operator session:
pi `01a249ba-5458-7005` (D:\Projects\lantern-keeper), work isolated in
`D:\Projects\lantern-plug-001`.

## 1. What exists (inventory)

Surfaces able to carry the Plug contract, as reviewed at baseline
`2fe9cdce`:

| Surface | Location | Write path | Keyed idempotency | Scope auth |
| --- | --- | --- | --- | --- |
| Hosted MCP worker | `apps/lighting-worker/src/lib.rs` (`/mcp`, Streamable HTTP `2026-07-28`) | `lantern_remember` → `lighting-store-d1` keyed batch | yes, `(principal, scope_hash, idempotency_key)`, replay returns original receipt | exact normalised scope membership, fails closed |
| MCP core (shared parsing) | `crates/lantern-mcp-core/src/lib.rs` (`parse_remember`, `parse_search`, `parse_get_source`, tool catalog, typed errors) | — | key rules: 1..=128 chars, no `|`; content ≤ 1 MiB, non-blank | — |
| D1 store semantics | `crates/lighting-store-d1` (`build_remember_batch`, `lookup_remember`, `idempotency_composite_key`, `WRITE_ENVELOPE_VERSION`) | atomic D1 batch; source row content-addressed | proven by `tests/remember_m1.rs`, `tests/atomic_semantics.rs` (real SQLite harness) | `tests/source_owner_isolation.rs` |
| Local stdio MCP bridge | `apps/lighting/src/mcp.rs` | **legacy native** → `/api/v1/memory-items`; rejects `idempotency_key` | **no** | none (loopback) |
| Local CLI | `crates/lighting-cli` (`lighting remember`) | **legacy native**; `--agent` defaults to `lucy` | **no** | none |
| Local REST service | `crates/lighting-service` (127.0.0.1:4317) | legacy native | **no** | none |

Conclusion: the keyed, scoped, receipt-bearing contract exists **only** on
the hosted worker (plus the deterministic store/core layers beneath it).
The local CLI/stdio/REST surfaces are the legacy native write path. A Plug
client should speak the hosted MCP wire contract; nothing new was invented.

## 2. The one semantic contract (hosted, 0.2.1)

Wire: JSON-RPC 2.0 over `POST /mcp`. Notifications → HTTP 202, no body.
`initialize` echoes protocol version; `ping` → `{}`; `tools/list`; `tools/call`.

* `lantern_status {}` → `{server, version, protocol, schema_version, writer,
  legacy_native_write_path}`.
* `lantern_remember {scope, content, idempotency_key}` → receipt
  `{receipt_id, source_id, memory_id, envelope_version, accepted_at,
  scope_hash, replayed}`. Ordinary remember is always a **note**; a note can
  never silently become a claim. Replay with identical key+payload returns
  the original receipt with `replayed: true`. Same key with changed payload
  → typed `idempotency_conflict` (HTTP 409), nothing written.
* `lantern_search {query, scope, limit}` → bounded scored candidates
  (`source_id`, `kind`, `match_kind`, `score`, payload preview, …) with
  `candidate_count`, `truncated` (fetch capped at 128).
* `lantern_get_source {source_id, scope}` → `{scope_hash, source:{content,
  content_bytes, created_at, fingerprint, kind, truncated, next_offset}}`.
  `source_id` is the first 32 hex of the content SHA-256 `fingerprint`.
  Exactness = full `content` equality when `truncated: false`.

Error mapping (worker `tools/call`, LK-021-B): domain refusals
(`forbidden`, `not_found`) surface as HTTP 200 + `result.isError: true`
with the typed payload verbatim; authentication (`unauthenticated`, 401),
argument (`invalid`, 400) and conflict (`idempotency_conflict` /
`revision_conflict`, 409) keep the typed JSON-RPC error contract.

## 3. What was implemented (this branch)

* `crates/lantern-plug` — minimal blocking Rust client (`PlugClient`):
  `ping`, `status`, `remember`, `search`, `get_source`; typed
  `PlugError` classification (transport errors are distinct and never
  downgraded to an empty success); local mirrors of the server argument
  rules so bad requests fail before any network call.
* `bindings/python/lantern_plug.py` — same contract, standard library only
  (no dependencies), identical fixture parsing and typed errors.
* `bindings/python/examples/lp001_proof.py` — the fresh tiny non-AI
  consumer demo: status → recall → exact readback → keyed remember with
  replay + exact readback; degrades honestly to a typed-denial report when
  the credential lacks write permission.
* `fixtures/lp001/` — shared language-neutral fixtures; every file records
  its provenance (`observed-live` vs `expected`), see its README.
* `crates/lantern-plug/tests/wire_contract.rs` — offline fixture-driven
  contract tests + an ignored, env-gated read-only live test.

## 4. Live evidence (hosted, real authorised profile)

Credential: the existing workshop `lantern-shared` principal (adapter
OS-keyring bearer store; project=lantern, **read-only**). Values never
printed. Endpoint `https://lantern-keeper-mcp.matthewjameswatkins1978.workers.dev/mcp`.

| Check | Result | Evidence |
| --- | --- | --- |
| status | `server=lantern-keeper-mcp version=0.2.1 protocol=2026-07-28 schema=hosted-2 legacy_native_write_path=false` | `fixtures/lp001/observed-live/status-result.json` |
| recall (`lantern_search` "Lantern Plug") | 3 scored candidates, `lanes_capped=true`, `truncated=true` | `observed-live/search-result.json` |
| exact readback (`lantern_get_source`) | full content, `truncated=false`, `fingerprint` prefix = `source_id` | `observed-live/get-source-result.json` |
| write denial | typed `forbidden` "credential lacks write permission"; nothing written | `observed-live/forbidden-write-tool-result.json` |
| cross-scope denial | typed `forbidden` "scope not granted to this credential" | `observed-live/forbidden-scope-tool-result.json` |
| unauthenticated probe | HTTP 401, typed `unauthenticated` (fails closed) | observed 2026-12-06 |

### Observed discrepancy (recorded, not silently accepted)

A nonsense query (`zzqx-empty-check-0a1-nomatch`) still returned 3
**unrelated** candidates with `match_kind: "exact"`,
`reasons: ["lexical-match:2"]`
(`observed-live/empty-search-discrepancy.json`). Hosted 0.2.1 recall does
not return a clean zero-hit response for no-match queries. Consequence for
clients: empty ⇒ no match; non-empty ⇒ **not** proof of relevance. Flagged
for LP-002 to decide intended semantics.

## 5. Deterministic evidence (no credentials needed)

`crates/lighting-store-d1` tests prove the write semantics against real
SQLite (the engine D1 exposes): atomic all-or-nothing batches, keyed
idempotent replay returning the original receipt, conflict on changed
payload, composite key scoping (`remember_m1.rs`, `atomic_semantics.rs`).
Run: `cargo test -p lighting-store-d1 --test remember_m1 --test atomic_semantics`.

## 6. Gaps and provisioning (exact, smallest first)

1. **Write-capable hosted principal for Plug** — the only reachable
   credential is read-only. Provisioning an isolated Plug test writer
   (e.g. `LANTERN_MCP_PROJECT_CREDENTIALS` entry for a dedicated
   `project=plug-test` scope) requires Lucy's worker-secret step; no code
   change needed. Until then the live write half of the acceptance is
   covered by §5 determinism + the observed typed denial.
2. **Machine enrolment absent** — there is no existing path for a new
   tool to obtain an identity without an operator minting a credential
   (`LANTERN_MCP_ENROLLMENT_CREDENTIALS` exists as a worker secret name but
   no Plug-consumable enrolment flow is exposed). SWB-ENROL-001 (held,
   head `dfd7067`) targets this; it is competing work, not part of LP-001.
3. **Local profile does not speak the new contract** — local CLI/stdio
   remember is legacy (no key, no scope, `--agent lucy` default). Either
   the local bridge adopts `parse_remember`+D1-store semantics, or Plug
   stays hosted-only for 0.1. Decision belongs to LP-002.
4. **Recall no-match semantics** — see §4 discrepancy.
5. **Hosted URL discoverability** — the workers.dev URL appears in no
   committed repo file; Plug ships it as configuration, not code.

## 7. What was NOT done (scope discipline)

No production deployment, no secret values in source/Git/logs, no new
service or broker, no model calls, no permission widening, no changes to
the main `D:\Projects\lantern-keeper` checkout (branch
`lk/pairing-provider-002` untouched), no Switchboard writes after the
SWB-ROUTING-001 pause (identity collision isolation; coordination went
via Intercom).
