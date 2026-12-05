# MCP Integration

Lantern Keeper has two MCP transports over the same local HTTP service. Trusted local clients use `lighting mcp` over stdio and retain the existing eight-tool surface. Remote clients use `lighting mcp-http`, which exposes only four read tools through MCP Streamable HTTP. Both adapters call the existing service API; neither opens a database connection or creates a second store.

The remote transport uses the official [Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk), crate `rmcp` **3.5.0**, with Cargo features `server` and `transport-streamable-http-server`. The SDK is Apache-2.0 licensed, maintained in `modelcontextprotocol/rust-sdk`, and provides the current Streamable HTTP implementation as a Tower service that mounts directly in Lantern's existing Axum router. No legacy HTTP+SSE transport or additional web framework is used.

The design goal is deliberately narrow: an AI client gets useful memory operations without receiving raw database mutation authority.

## Start the service

```bash
cargo run -p lighting -- serve
```

Then configure the client to launch:

```bash
cargo run -p lighting -- mcp
```

The default service endpoint is `http://127.0.0.1:4317`.

## Read-only remote MCP

Start the normal service in one terminal:

```bash
cargo run -p lighting -- serve
```

Start the separate MCP adapter in another:

```bash
cargo run -p lighting -- mcp-http
```

It listens at `http://127.0.0.1:4318/mcp`. The bind host must be a loopback IP address. Configure the service URL with `LIGHTING_SERVICE_URL`; configure the adapter bind with `LIGHTING_MCP_HTTP_HOST` and `LIGHTING_MCP_HTTP_PORT` (defaults `127.0.0.1` and `4318`). Startup logs report the local bind address. The main REST service remains on its own loopback endpoint at port `4317`, and its routes are not mounted on the MCP listener.

The remote catalogue contains exactly:

- `lantern_status`
- `lantern_search`
- `lantern_context`
- `lantern_why`

Each advertises `readOnlyHint: true`, `destructiveHint: false`, and `openWorldHint: false`. Calls to `lantern_remember`, `lantern_correct`, `lantern_foreman_queue`, `lantern_foreman_review`, and all other unlisted tool names fail at the MCP routing boundary. Argument validation and service-call behavior use the existing stdio implementation.

To make a temporary HTTPS development proof, first confirm a Secure MCP Tunnel is available in the actual account and product surface. If it is unavailable, an ephemeral free HTTPS tunnel such as Cloudflare Quick Tunnel can forward only the adapter:

```bash
cloudflared tunnel --no-autoupdate --url http://127.0.0.1:4318 --http-host-header 127.0.0.1:4318
```

Use the generated `https://…/mcp` URL only while that tunnel process is running. Do not forward port `4317`, open a firewall port, or treat the random HTTPS URL as durable configuration. Stop the tunnel after the proof. This is temporary evidence plumbing; durable production exposure needs a separately designed authenticated/private deployment.

For protocol verification, connect an MCP client or MCP Inspector to `http://127.0.0.1:4318/mcp`, initialize, list tools, call all four reads, and attempt one unavailable tool name and one invalid argument. Repeat against the temporary HTTPS URL while the tunnel runs. A raw curl request alone is not protocol proof.

For the shared-store check, search for the known marker through remote MCP, take the memory ID from the actual result, call `lantern_why` with that ID, then independently repeat search and provenance retrieval through `lighting mcp` or Pi's existing stdio connection. Match both ID and provenance. Restarting the adapters or Lantern service must not change the record; the durable Lantern service remains the only store.

## Exposed tools

The local stdio bridge exposes exactly eight bounded tools:

- `lantern_context`
- `lantern_remember`
- `lantern_search`
- `lantern_why`
- `lantern_correct`
- `lantern_status`
- `lantern_foreman_queue`
- `lantern_foreman_review`

Remote MCP intentionally exposes only the four read tools listed above.

Unknown tool arguments are rejected. The MCP client does not receive a generic SQL/database tool.

## Remembering factual and soft material

`lantern_remember` accepts either a factual Claim or a supported soft Memory Item.

Supported soft kinds include:

`quote`, `idea`, `fragment`, `impression`, `anecdote`, `creative_seed`, `pattern_candidate`, `strength_observation`, `lesson`, `open_loop`, `tension`, `rejected_path`, `negative_constraint`, `reference`, `humour`, and `other`.

There is no generic `memory` kind because Lantern deliberately distinguishes types of remembered material.

For `kind: "claim"`, `predicate_key` and `evidence_text` are required.

- `content` is the normalised Claim value.
- `evidence_text` is preserved as immutable Source content.
- Lantern creates or reuses the Source and whole-text Episode.
- The Claim receives the Source/Episode provenance and UTF-8 byte span.
- Reconciliation then produces or updates the current Belief projection.

Clients do not supply trusted Source or Episode IDs for this path. Unknown predicates remain explicitly unmapped rather than being silently promoted into a made-up schema.

## Asking why

`lantern_why` accepts exactly one of:

- `belief_id`
- `memory_id`
- `query`

A belief ID returns its Claim and revision lineage. A memory ID returns its recorded provenance. A natural query uses deterministic belief search and explains a result only when there is one unambiguous match. Multiple matches are returned as ambiguity rather than having the model quietly choose one.

## Corrections

Corrections are additive evidence events.

The command-line equivalent is:

```bash
cargo run -p lighting -- correction record <belief-id> <correction-text> <replacement-value>
```

The MCP correction tool can also accept a target query when it resolves to exactly one active belief. Empty or ambiguous queries are rejected without mutation.

The previous Source, Episode, Claim and Belief history remains inspectable after correction.

## Connected-client proof

A real Codex Desktop client has completed the full connected MCP lifecycle, including:

- factual capture;
- soft-memory capture;
- search and bounded context retrieval;
- provenance explanation;
- correction;
- current/history separation;
- restart persistence.

That proves the bridge itself with a real MCP client. Other clients can use the same stdio contract where their product exposes a compatible local MCP/process integration surface.

## Security boundary

The MCP bridge is designed for local use. Do not expose the local write service as unauthenticated remote infrastructure.

MCP memory access also does not create authority to execute arbitrary external effects. Lantern's authority/grant path remains a separate boundary.

## Switchboard observer identity

A Switchboard identity may observe Lantern memory, but only through a narrow mapping that issues one read-only Lantern authority grant. Nothing in this section adds an MCP tool: the observer gate is a service-level primitive that composes with existing source reads.

A caller presents a Switchboard identity claim containing `endpointId`, `projectId`, `role`, `scopes`, `state`, and `expiresAt`. Lantern accepts it only when `role` is exactly `observer`, `scopes` is exactly `["read"]`, `state` is `active`, and the claim has not expired. Any other role, any wider scope set, a `suspended` or `retired` credential, and an expired credential are all refused before a grant exists, so a refused claim leaves the authority ledger unchanged.

An accepted claim yields a verified claim object, and only that type can name a principal or a grant scope. A raw claim confers nothing, and a Switchboard `endpointId` is never a Lantern principal by itself: the delegated principal is always namespaced as `swb:<endpointId>`, and project labels are not treated as proof of membership.

Provisioning issues one grant for capability `lantern.observer.source_read` version `1` with the exact scope `{project: <projectId>, access: read}`. The grant's expiry is the earlier of the requested expiry, the default one-hour bound, and the claim's own `expiresAt`, so a Lantern grant never outlives the Switchboard credential it came from. Provisioning and revocation both go through the existing authenticated control-plane path and require a control-plane session and CSRF token.

Reads consult the local authority ledger only. There is no per-read call to Switchboard, and a denied observer never reaches stored content. The consequence is an explicit exposure window: a Switchboard-side suspension or retirement after provisioning does not by itself stop Lantern reads. Lantern-side revocation or grant expiry stops them, bounded by the grant expiry above. The two sides are independent, so an operator removing an observer revokes the Lantern grant as well as acting at Switchboard.

The scope comparison itself is the ledger primitive's superset-tolerant match; the observer gate always requests exactly the `{project, access: read}` scope shape, so no extra key can ride along on an observer read.

`crates/lighting-service/src/observer.rs` holds the mapping; `crates/lighting-service/tests/observer_provisioning.rs` proves the four contract cases — in-scope reads allowed, foreign-scope reads denied against a populated ledger, mutations and non-read-only provisioning refused, and a revoked credential denied — plus state and expiry refusal with expiry capping. No live observer is enrolled by this code, and it changes no existing permission.

## Agent pairing provider (stable identity, mutable per-scope grants)

Pairing keeps the agent's identity stable while its per-project permissions move: grant, revoke and re-grant never require a new credential, and the bearer stays valid throughout. Native and hosted enforce the same contract through different stores.

Native (service/CLI): the `Principal` is the stable identity; `AuthorityGrant` rows carry the mutable per-scope permission sets, so revoking and re-granting under the same delegate principal changes effective access with no credential rotation. The observer mapping above is one narrow provisioning path into that ledger.

Hosted (Worker/D1): bearer credentials come from the `LANTERN_MCP_CREDENTIALS` secret, read per request with no cache, so an installed grant change converges on the next call under the same bearer — no reconnect. Each entry carries either flat `permissions` (one set for every granted scope) or per-scope `grants` (exact scope plus read/write set); the two forms are mutually exclusive and fail closed at load. `crates/lantern-mcp-core/src/pairing.rs` is the LK-owned provider control plane: pure functions over the registry text (`upsert_pairing_credential_fenced`, `retire_pairing_credential_fenced`, `verify_pairing_credential`, `registry_revision`). Mutation takes the registry's sha256 as a fencing token and refuses stale writers with `RevisionConflict` while leaving the registry untouched; retrying an applied intent is byte-identical, so crash/retry converges without a second authority. Secrets themselves cannot be rewritten from inside the Worker isolate — installation stays an operator/staging action — which is why the fenced functions return text instead of performing I/O.

Durable proof: both the correction and the remember batches write a `mutation_receipt` row inside the same atomic batch, and a same-key replay returns the original receipt instead of duplicating. Nothing in this section enrolls a live credential, rotates a secret, or deploys anything.

### Delegated install path (staged registry → Worker secret)

The paired-provider seam keeps a single `LANTERN_MCP_CREDENTIALS` secret as the hosted authority while removing the human from routine grant changes: an agent prepares a staged registry locally, a delegated operator (or staging agent acting under Lucy's authority) installs it in two auditable steps, and the Worker reads the secret per request with no cache — so an installed grant change converges on the next call without replacing credentials.

1. Stage: the publishing agent (Secret Hatch on `sh/ai-001`) writes the desired registry to a staged file (`SECRET_HATCH_LK_REGISTRY`), using the same pure functions in `crates/lantern-mcp-core/src/pairing.rs`, fenced on the registry's sha256 so concurrent publishers cannot widen each other's intent without new authority.

2. Pre-validate: `lighting pairing-verify --registry <staged.json>` reloads the registry from a local file — load-validate every entry, print the registry revision and a digest-only entry summary, fail closed on any invalidity. Add `--bearer-stdin` and pipe one bearer token to read back the exact effective grants the Worker would enforce; add `--json` for machine-readable output. This is the same loader the Worker runs per request (`load_credentials`, `verify_pairing_credential`), so validity here means validity there — there is no second validation implementation to drift.

3. Install: `pwsh scripts/install-pairing-registry.ps1 -RegistryPath <staged.json>` (or its bash twin `scripts/install-pairing-registry.sh`) runs step 2 automatically, then pipes the registry text directly into `wrangler secret put LANTERN_MCP_CREDENTIALS` on stdin — non-interactive, never printing bearer material. Registry content reaches the Worker secret through wrangler's stdin and nowhere else.

4. Confirm: the next MCP request under an enrolled bearer reads the new registry (no cache, no reconnect). A mismatch between the installed registry's `registry_revision` and a later read-back from the bearer's effective grants means the staged registry drifted after install — re-stage, re-verify, re-install.

The bearer read-back prints principals and grants only; raw bearer tokens are consumed in memory (hashed for the lookup) and never stored, echoed, or logged. Workshop stewards (`workshop_steward` credentials) are never managed by this path — the fenced functions refuse steward upserts.
