# LK-021-B — MCP domain-refusal compatibility (1 December 2026)

Status: **development candidate, versioned 0.2.1 — not deployed.** Lucy
approved development only (mission note 386bb1d, scope `project=lantern`);
Matthew commissioned LK-021-B. Base: London candidate branch
`lk/021b-domain-refusal-compat`, linear on `lk/021a-deploy-proof-smoke`
@ `ba66842` (= current master `ef6d817` + Lane A's three recall commits +
Lucy's deploy-proof state-check `6e45f40`).

## The change

Authentic client SDKs render today's 4xx JSON-RPC error bodies as
**transport-level exceptions, not tool results**: TS SDK 1.32.2 throws
`StreamableHTTPError(403/404)` with the typed payload lost as message
text, and Python SDK v2 re-maps a 404 after session establishment to a
misleading `MCPError(-32600, "Session terminated")`. A typed refusal the
model never sees defeats the purpose of a typed denial (five-shape
matrix, evidence 922bad1 in docs/lk-dogfood-020b-isolation.md on
`lk/dogfood-020b-isolation`).

With this change, the hosted worker separates:

| Error class | Representation | HTTP |
| --- | --- | --- |
| `forbidden` (entitled credential, ungranted scope — `tools/call` only) | result `isError: true`, `content[0].text` = `{"message": …, "typed": "forbidden"}` | 200 |
| `not_found` (in-scope miss: unknown id ≡ wrong-owner id by construction) | result `isError: true`, typed payload verbatim | 200 |
| authentication (missing/bad credential, unconfigured) | JSON-RPC `-32000` typed `unauthenticated` — **unchanged** | 401 |
| protocol (`-32601` method not found, parse failures) | typed JSON-RPC error — **unchanged** | 404/400 |
| invalid arguments, write conflicts (revision/idempotency) | typed JSON-RPC error — **unchanged** | 400/409 |

Mechanism: `lantern_mcp_core::domain_refusal_result` (pure, in
`crates/lantern-mcp-core`) returns the `isError` result for domain
refusals and `None` otherwise; the worker's `tools/call` arm uses it and
falls back to the previous typed JSON-RPC envelope for everything else.
Permission scopes, fail-closed auth and the write/denial path are
untouched — only the **representation** of the two domain refusals
changes. The local console surface (`apps/lighting` `tool_failure`)
already rendered tool errors as `isError` results; this reconciles the
hosted worker with that precedent and with the MCP spec's intention
(tool execution errors travel inside a `CallToolResult`; JSON-RPC errors
are for protocol failures).

## What is deliberately preserved

- **No existence oracle**: wrong-owner and never-seen ids share one
  `scope_hash`-filtered miss and are byte-identical on the wire; the
  pinned test is `hosted_domain_refusal::unknown_id_and_wrong_owner_are_indistinguishable`
  (the worker-level B≡C equivalence the 020b review asked for, proven at
  the representation seam that is this slice's to change).
- **Authentication stays genuine transport status** (401 + gateway's
  unauthorised 403); the non-oracle and no-content-leak properties are
  asserted in `hosted_domain_refusal.rs`.
- **Existing smoke expectations unchanged**: the deploy smoke's steps 8/9
  (409 revision_conflict, 400 typed invalid) still pass — those classes
  never enter the `isError` branch. New steps 12–14 pin the new contract:
  unentitled scope → 200 + `isError` + `typed forbidden`; in-scope
  unknown id → 200 + `isError` + `typed not_found`; valid follow-up read
  after refusals.

## Legacy dependency check and compatibility tradeoff

- The deployment smoke asserts 409/400 (kept) and, from this change,
  200/`isError` on domain refusals (new steps 12–14 added in the same
  versioned change, single-writer agreed with Lane A after its
  `6e45f40` integration).
- The gateway never rewrites envelopes (verified
  `apps/lantern-chatgpt` @ `7ea7e28`, unmerged OAuth lane; the deployed
  gateway is byte-passthrough-proved by the 020b adversarial suite and
  live probes). A 200 JSON-RPC **result** body passes through exactly like
  any successful response; no gateway change is required or made.
- **Known tradeoff**: any external client that asserted HTTP 403/404
  *status codes* for tool-domain refusals will now see a 200 + `isError`
  result instead. The observed Chat clients (TS/Python SDK families)
  benefit — the refusal becomes visible to the model instead of
  surfacing as `INVALID_ARGUMENT` / "Session terminated". Recording the
  raw hosted exchange was never captured (020b limits), so macro behaviour
  was the only observable; the five-shape matrix (executed, TS 1.32.2;
  Python row documentation-derived) is the evidence this representation
  choice rests on.
- Version boundary: `lantern-mcp-core` and `lighting-worker` are
  **0.2.1** (serverInfo.version surfaces the core crate version); no
  production deployment is performed by this slice — deploy/tag/merge stays
  Lucy's integration gate.

## Gates for this slice (executed)

- `cargo fmt --all -- --check` — exit 0.
- `cargo test -p lantern-mcp-core` — 64 green (36 unit + 16
  context_packing regression + 1 deep_recall + 2 fuzzy_cue + 3 new
  hosted_domain_refusal + 6 hosted_scope_authorization).
- `cargo clippy -p lantern-mcp-core --all-targets -- -D warnings` — exit 0.
- `cargo check --locked --workspace -j 2` (native root) — exit 0; both
  crates resolve at 0.2.1 with the same lockfile.
- `cargo check --locked --target wasm32-unknown-unknown -j 2` in
  `apps/lighting-worker` — exit 0; `worker-build 0.9.0 --release`
  builds (index.js 24.6 kB).

Restricted-environment roundtrip (synthetic only; scope `deploy-proof`
plus fictional `lantern`; local D1 seeded with migrations 0001–0003 and
the smoke's synthetic canary `deploy-proof-b1`; local-only bearer with
read+write on `{"project":"deploy-proof"}`):

- unentitled scope, fictional id -> **HTTP 200**, `result.isError: true`,
  `{"message":"forbidden: scope not granted to this credential","typed":"forbidden"}`.
- entitled scope, unknown fictional id -> **HTTP 200**, `isError: true`,
  `{"message":"not found","typed":"not_found"}` (same execution path as
  wrong-owner; not a 404).
- stale `expected_revision` write -> still **HTTP 409** typed
  `revision_conflict` (code -32009); malformed arguments -> still
  **HTTP 400** typed `invalid` (-32602); bad bearer -> still **HTTP 401**
  typed `unauthenticated`.
- valid follow-up search after the refusals -> **HTTP 200**,
  `isError: false`, `count = 1` (reads the surviving canary).

Client SDK legs against the same local worker (was: five-shape matrix
TS-executed / Python documentation-derived — both now executed):

- **TS `@modelcontextprotocol/sdk` 1.32.2 (pinned family)** — wrong-scope
  and unknown-id `callTool` return `isError: true` results with typed
  payloads intact (pre-change: thrown `StreamableHTTPError` 403/404);
  follow-up read succeeds; a deliberately bad credential still throws
  `StreamableHTTPError` (auth unchanged);
  `getServerVersion().version == "0.2.1"`.
- **Python `mcp` 2.3.0 (the family whose 404 re-map yielded the misleading
  "Session terminated")** — both domain refusals surface as `is_error`
  tool results, no exception, so the 404 re-map path cannot fire;
  follow-up read succeeds; bad credential still raises at the transport
  layer.

No production probes, no deploy, no credentialed traffic, no corpus
writes. Deployment of the 0.2.1 candidate (tag + smoke with steps 12-14)
remains Lucy's integration gate.