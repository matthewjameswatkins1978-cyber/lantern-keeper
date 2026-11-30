# LK-DOGFOOD-020-B — typed cross-scope rejection without session loss (29-30 November 2026)

Status: **evidence-only closure — no code defect found on the server, gateway,
or shared library side; no code changes in this slice.** Base:
`origin/master` @ `ef6d8174a29a022fa106206a18c1e44b0d61942e` (CI 46453852789,
"Merge scoped Lantern deployment proof credential"; deployed Worker reports
`version 0.2.0`, `schema_version hosted-2`, `writer "lighting-worker (D1 batch)"`
— verified by live status read). Branch `lk/dogfood-020b-isolation` carries this
document only.

## What Matthew observed (the question)

In ordinary Chat against the native Primary at 0.2.0: an exact-source read with
the correct scope `{project: lantern}` (source `fbe48d69ea3569539eb84a8bb5e6139e`)
succeeds; the same id with explicit `{project: main}` produced a tool-level
`INVALID_ARGUMENT / McpServerError: Session terminated`. No source content was
returned; the next status call succeeded; subsequent scoped remember, readback
and idempotent replay succeeded. Isolation clean, or server defect?

## Verdict (narrowed after Lucy's independent review): the strings originate CLIENT-side; the wire contract is an OPEN follow-up

The strings `Session terminated` and `INVALID_ARGUMENT` have **zero occurrences
anywhere in this repository** (repo-wide search at the base, target caches
excluded). Neither the worker nor the gateway can have emitted them. This now holds at THREE refs: base `ef6d817` (zero hits, re-verified by Lane B), gateway source at `7ea7e28` (zero hits for both strings over `apps/lantern-chatgpt` — `git grep -c` exits 1), and the codex shared checkout where this review first ran. What that proves, and ONLY that: neither our worker nor our gateway *emitted those strings*. It does not identify which case of the matrix the failing Chat call actually hit, and it does not prove the server representation is fully protocol-compatible — see the open follow-up below. Two limits on the causal claim, added per Lucy's review: (i) no raw failing exchange was ever captured (the observation is a client-side label, not a wire recording); (ii) the failing Personal Primary principal was qualified with `project=main` in earlier qualification, so the same-id request with `scope: {project: main}` may have been case B (scoped 404 miss on a lantern-owned source) rather than case A (403 unentitled) — the matrix distinguishes the cases; the original event does not, from what was recorded.

## The three-case matrix, as the deployed code actually implements it

Verification provenance is stated per source below — amended after Lane B's review found the original blanket sentence over-claimed for the gateway paths (worker/library claims at the base sha; gateway claims at ref 7ea7e28, absent from the base tree; live controls through the deployed endpoint).

| Case | Where it stops | HTTP | JSON-RPC | `data.typed` | Content? | Live evidence |
| --- | --- | --- | --- | --- | --- | --- |
| A. principal unentitled to the requested scope (e.g. `{project: main}`) | `authorize` BEFORE any lookup (`tools/call` arm, worker `lib.rs`; `rpc_code`/`http_status`/`typed` in `lantern-mcp-core`) | 403 | -32002 | `forbidden` | never (no store call) | production: 403 + `-32002 forbidden: scope not granted to this credential`, seven times in one bounded session (2026-11-30 acceptance run) plus my own morning probe; follow-ups healthy |
| B. entitled scope, source owned elsewhere | `source_bytes(id, scope_hash)` misses — same path as C | 404 | -32000 | `not_found` | none | B≡C by construction (below); no live B: exercising it needs another project's real id, and probing real private content cross-scope is forbidden |
| C. entitled scope, unknown source id | `rows.first().ok_or(CoreError::NotFound)` | 404 | -32000 | `not_found` (`message: "not found"`) | none | **live today**: in-scope fictional id `ffff…ff01` → HTTP 404, body `{"error":{"code":-32000,"data":{"typed":"not_found"},"message":"not found"},"id":2}` |
| D. wrong/missing credential | `authenticate_request` / registry precedence | 401 | -32000 | `unauthenticated` | none | code maps (`Auth/Unconfigured → 401`); gateway adversarial suite asserts the shape (stubs + `denies unauthenticated…` test) |

Per-row provenance: rows A-C code paths = base `ef6d817` (worker + lantern-mcp-core); row D worker mapping = base, its gateway-side assertion = `7ea7e28`; all live cells = production endpoint through the deployed gateway.

**No existence oracle**: B and C are the *same* code path filtered only by
`scope_hash`, so a wrong-owner id and a never-seen id are indistinguishable by
construction — the "distinction" the contract requires is A vs (B=C), not B vs C.

## Session lifecycle: the server never had a session to lose

- The worker has **no session concept at all** (zero occurrences in
  `apps/lighting-worker/src/lib.rs`); it is stateless Streamable-HTTP POST.
- The gateway forwards `mcp-session-id` and `mcp-protocol-version` verbatim in
  both directions (`FORWARD_REQUEST_HEADERS`/`FORWARD_RESPONSE_HEADERS`,
  `index.ts`) and contains **no session-kill or terminate path** — its own
  contract comment: "Non-200 upstream responses (including typed JSON-RPC
  errors) pass through verbatim; this gateway never rewrites the error
  envelope."
- Tool errors return `json_status(rpc_code, message-with-typed,
  http_status)` — "typed refusals carry their HTTP status in the JSON-RPC
  error body" (worker, documented contract).

## Gateway envelope passthrough: asserted at ref 7ea7e28 (unmerged OAuth branch), NOT present at the base

The deployed 0.2.0 base tree does NOT contain `apps/lantern-chatgpt` at all (`git ls-tree ef6d817 apps/` = worker + lighting only, re-verified). The gateway source lives on the OAuth lane's branch `7ea7e28` (`fix/lk-oauth-scope-compat` worktree, the branch the OAuth thread ties to the live gateway deployment) and is unmerged into master. Every gateway claim below is verified THERE, not at the base — and the deployed gateway's behavior is separately proven branch-independently by the live end-to-end probes: our typed denials travelled through the ACTUAL deployed gateway and back.

`apps/lantern-chatgpt/tests/adversarial/lantern-chatgpt-oauth.test.ts` stubs
upstream typed failures (including `-32002/403 forbidden: scope not granted to
this credential`) and asserts verbatim envelope preservation end to end
(`preserves protocol negotiation: GET 405, headers, SSE and error envelopes` —
`__force_error` round-trip asserting `error.code` + `data.typed` unchanged).
Scope authorization itself is unit-covered by
`crates/lantern-mcp-core/tests/hosted_scope_authorization.rs` (granted scope
read+write; denied scope forbidden BEFORE data access; steward bound to
project-only; read-only cannot write; argument validation).

## The precise client limitation (do not "fix" server-side)

1. Upstream + gateway return: HTTP 403, JSON-RPC `-32002`, `data.typed
   = "forbidden"`, no content — a clean, typed, deterministic refusal.
2. The ordinary Chat MCP client renders that refusal as tool-level
   `INVALID_ARGUMENT` **and terminates its own local session**; the next call
   re-establishes it. Server-side nothing terminated: **follow-up proof, same
   flow, after a live 404 control today: HTTP 200, `result.isError:false`,
   real payload (hosted-2 / 0.2.0)** — plus the acceptance run's seven denials
   each followed by successful status/remember/readback/replay.
3. Therefore: no server change is warranted, and **relaxing auth or rewriting
   the error to appease the client is explicitly the wrong repair** — it would
   trade a correct refusal for a client-appeasing lie. TWO READS REMAIN OPEN, and Lucy's review forbids asserting either as settled. (1) TRANSPORT CONTRACT: the worker returns HTTP 403/404 with a JSON-RPC error body for TOOL-domain refusals, while MCP SDK v2 documentation distinguishes ordinary tool errors (200 result with `isError: true`) from protocol/transport errors, and documents 404/session-termination ambiguity — an HTTP 404 on a Streamable-HTTP POST is transport-meaningful (session not found) in the SDK world, so a tool-miss 404 may be indistinguishable from session loss at the client. Whether the current representation is a genuine interoperability defect against the actually negotiated protocol is the subject of the bounded synthetic investigation now running under this ticket — with the hard rule that the alternative (200/isError) must NOT be asserted as appropriate until spec and client tests prove it, and with legacy expectations on record (the deployment smoke workflow asserts status codes). (2) CLIENT RENDERING: the strings themselves are still client-produced, still unexplained by any code here at three refs — that fact stands. Security posture unchanged: fail-closed auth, typed denials, no existence oracle, zero content leakage — investigation targets representation, never permission. The observation is reproducible on demand by any wrong-scope tool call through the Chat surface.

## Bounds, reuse, what was deliberately NOT done

- Reused: production deployment proof and typed-isolation evidence (no
  re-run of the deployment workflow), the gateway adversarial suite, the
  hosted-scope unit tests, this morning's acceptance run.
- **No production error spam**: exactly one new bounded probe today (control C,
  in-scope fictional id) plus one healthy follow-up; never real private content
  cross-scope; no tokens/bodies/content logged — shapes and codes only.
- No credential/grant/config/schema/deploy changes; no staging diagnosis
  (reconnect stays a separately reported issue); no graph/alias/section work;
  no gateway writes (the OAuth lane owns `wt-lantern-oauth-compat` @ `7ea7e28`).
- Existing gaps noted as observations, not fixed here: CI has no gateway
  (vitest/Miniflare) job — the passthrough suite runs locally only; a
  worker-level unit test for the B≡C NotFound equivalence does not exist yet
  (case proven by code reading + live C; a synthetic test would be a cheap
  future addition under the worker's owner).

## Gates for this slice

Documentation-only delta: no cargo run was needed (none was run — build
protocol respected: Lane B holds the heavy lanes; nothing heavy was due).
`git diff` shows exactly this one new file on `lk/dogfood-020b-isolation`.

Review request: independent review of this evidence document at the pushed sha,
same non-author discipline as the release pins.

- Existing gaps noted as observations, not fixed here: CI has no gateway
  (vitest/Miniflare) job — the passthrough suite runs locally only; a
  worker-level unit test for the B≡C NotFound equivalence does not exist yet
  (case proven by code reading + live C; a synthetic test would be a cheap
  future addition under the worker's owner).

## Transport representation — bounded synthetic investigation (30 November 2026)

Commissioned by Lucy as a continuation: does a protocol-compatible rejection
representation exist? **Local synthetic only** — a five-shape stub server, one
local client run per shape, no production request, no deploy-path change, no
credentials. Client: the installed `@modelcontextprotocol/sdk` **1.32.2**, the
real streamable-HTTP transport, exercising `initialize` + `tools/call`.
Results, machine-observed:

| # | Shape (HTTP status + body) | Client outcome |
|---|---|---|
| A | 404 + JSON-RPC error `{-32000, data.typed=not_found}` — today's unknown/wrong-owner shape | `THREW StreamableHTTPError(code=404)`; the JSON-RPC body survives only as **message text** — `code`/`data.typed` are not machine-reachable |
| B | 403 + JSON-RPC error `{-32002, data.typed=forbidden}` — today's unentitled-scope shape | `THREW StreamableHTTPError(code=403)`; same loss |
| C | 200 + `result.isError=true` + typed content | **RETURNED** `isError=true`, typed payload **intact** — a tool result |
| D | 200 + success (control) | `RETURNED isError=false` |
| E | 200 + JSON-RPC error `{-32002, data.typed=forbidden}` | `THREW McpError(code=-32002)` — typed code preserved, but as a **protocol exception** |

Findings.

1. Under the SDK families clients actually use, today's A/B shapes arrive as
   **transport-level exceptions**, not as domain refusals: only the HTTP status
   is structured; our typed body is opaque text. The Python SDK v2 error table
   goes further for A: a 404 after a session is established is re-mapped to
   `MCPError(-32600, "Session terminated")` — a **misleading** protocol meaning
   (session loss) for what is actually a domain `not_found`.
2. E preserves the typed code as a machine-readable `McpError`, but per the MCP
   errors documentation a JSON-RPC error is a *protocol* error: "the model
   never sees it". A permission refusal that the operator's model cannot see
   defeats the purpose of a typed denial — denials must reach the tool caller.
3. C is the only observed shape where a domain refusal surfaces **as a tool
   result with the typed payload intact** — which is exactly what the MCP spec
   asks for: tool execution errors SHOULD be reported inside a `CallToolResult`
   with `isError`, while JSON-RPC errors are reserved for protocol-level
   failures (parse/validation/unknown-method — e.g. this server's `-32601`).
   C keeps the non-oracle property: unknown-source and wrong-owner keep the
   same observable shape, and authentication failures (401, plus gateway
   unauthorised 403) stay genuine transport status — representation, never
   permission.

Legacy constraints recorded before anyone wires this to a decision:

- The deployment smoke asserts status codes (403/404 on domain denials);
  moving domain denials to C changes that contract and the smoke must move in
  the same versioned change.
- The hosted client's *macro* behaviour with A is already observed healthy
  (the earlier 404 probe, then an `isError:false` follow-up), but the raw
  hosted exchange was never captured, so how it rendered A is unrecorded.
- The gateway passthrough is byte-verified only on `7ea7e28` (not deployed);
  current-source behaviour is unverified.
- The Python SDK row is documentation-derived (SDK not installed locally, not
  executed); the matrix rows are execution-derived on TS 1.32.2 only.

Candidate change (proposal, not implementation — requires Lucy's separate
approval per her instruction; not automatic 0.2.1 material): in the worker,
separate **authentication** failures (stay HTTP 401/403 — genuine transport)
from **domain** refusals (`forbidden`, `not_found` → HTTP 200 + `isError:true`
+ the existing typed content payload), keep `CoreError::typed` verbatim in the
payload, update the smoke's expected status codes in the same commit, and add
the worker-level test that does not exist yet (the B≡C equivalence, oracles
checked). What this investigation does **not** claim: that C is appropriate
for every deployment, that no client depends on A/B status codes, or that any
production behaviour changes without a version boundary.

Gates for this slice: documentation delta (this section); the matrix script
lives outside the repo (temp tool, harness-only), run to exit 0 with all five
rows printed; no cargo run was due (docs-only), build protocol respected.
