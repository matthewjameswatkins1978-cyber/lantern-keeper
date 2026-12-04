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

The remote adapter fails closed unless Auth0 resource-server configuration is supplied. Set these environment variables for the adapter process:

- `AUTH0_ISSUER`: the exact issuer from the Auth0 tenant's OpenID discovery document, including its trailing slash when present.
- `LIGHTING_MCP_OAUTH_AUDIENCE`: the Lantern MCP resource identifier configured in Auth0; it must exactly equal `LIGHTING_MCP_OAUTH_RESOURCE`.
- `LIGHTING_MCP_OAUTH_JWKS_URL`: the exact JWKS URI published by that issuer's OpenID discovery document.
- `LIGHTING_MCP_OAUTH_SUBJECT`: Matthew's immutable Auth0 `sub` claim. The adapter authorizes only this subject.
- `LIGHTING_MCP_OAUTH_RESOURCE`: the public HTTPS origin for the MCP server (no path). The MCP transport endpoint itself is `<origin>/mcp`.

At startup, Lantern fetches the issuer's OpenID discovery document and JWKS over HTTPS and verifies that the advertised issuer and JWKS URI match the configured values. Configure Auth0 to accept the MCP `resource` identifier and issue tokens for that exact resource (Auth0's Resource Parameter Compatibility Profile). Each tool call requires an RS256 access token with the exact issuer and audience, a live `exp` claim, and `lantern:read` in `scope`; the verified `sub` must equal the configured subject. The adapter publishes OAuth protected-resource metadata and marks every remote tool as OAuth-protected. Unauthenticated initialize and tool discovery remain available; unauthenticated tool calls return the OAuth challenge. Invalid bearer tokens receive HTTP 401.

Access-disable procedure: stop the MCP adapter to disable remote access immediately, or remove the allowed subject from its environment and restart it (startup then fails closed). Auth0 JWT revocation does not invalidate already-issued self-contained access tokens at Lantern; keep their lifetime short and stop the adapter for immediate cutoff. The loaded JWKS is refreshed on process restart.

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

## Remote read-only MCP

The `lighting mcp-http` adapter binds only to a loopback address and exposes exactly `lantern_status`, `lantern_search`, `lantern_context`, and `lantern_why`. Keep the Lantern write service private; route remote MCP traffic through this adapter only.

Before startup, configure `AUTH0_ISSUER`, `LIGHTING_MCP_OAUTH_AUDIENCE`, `LIGHTING_MCP_OAUTH_JWKS_URL`, `LIGHTING_MCP_OAUTH_SUBJECT`, and `LIGHTING_MCP_OAUTH_RESOURCE`. The resource and audience are the same public HTTPS origin; the MCP transport endpoint is that origin plus `/mcp`. Startup checks the issuer's HTTPS OpenID configuration and JWKS URI. Each tool call must carry an RS256 access token with the configured issuer, audience and exact subject plus the `lantern:read` scope. The protected-resource metadata endpoint is `/.well-known/oauth-protected-resource`; missing or invalid credentials do not reach a tool handler.

The adapter emits structured receipts with timestamp, principal subject, tool, outcome and duration. Receipts exclude tokens, queries and returned memory. Use access-token expiry and the identity provider's subject disablement to revoke access; there is no immediate per-token denylist.

Remote retrieval is fixed to the configured Matthew subject. Context generation is capped at 500 candidate beliefs and memories, soft-memory search at 500 candidates and 50 results, belief search at 500 candidates and 50 results, and belief explanation at 50 revisions and 50 lineage claims. The adapter rejects responses larger than 256 KiB. Context packs and traces are not persisted by the remote context route. These are bounded retrieval limits; a search can omit matching records outside its bounded candidate window.

The OAuth adapter still requires deployment-specific identity-provider and HTTPS endpoint configuration before any private data can be exposed. Do not expose the local write service as unauthenticated remote infrastructure.

MCP memory access also does not create authority to execute arbitrary external effects. Lantern's authority/grant path remains a separate boundary.

## Switchboard observer identity

A Switchboard identity may observe Lantern memory, but only through a narrow mapping that issues one read-only Lantern authority grant. Nothing in this section adds an MCP tool: the observer gate is a service-level primitive that composes with existing source reads.

A caller presents a Switchboard identity claim containing `endpointId`, `projectId`, `role`, `scopes`, `state`, and `expiresAt`. Lantern accepts it only when `role` is exactly `observer`, `scopes` is exactly `["read"]`, `state` is `active`, and the claim has not expired. Any other role, any wider scope set, a `suspended` or `retired` credential, and an expired credential are all refused before a grant exists, so a refused claim leaves the authority ledger unchanged.

An accepted claim yields a verified claim object, and only that type can name a principal or a grant scope. A raw claim confers nothing, and a Switchboard `endpointId` is never a Lantern principal by itself: the delegated principal is always namespaced as `swb:<endpointId>`, and project labels are not treated as proof of membership.

Provisioning issues one grant for capability `lantern.observer.source_read` version `1` with the exact scope `{project: <projectId>, access: read}`. The grant's expiry is the earlier of the requested expiry, the default one-hour bound, and the claim's own `expiresAt`, so a Lantern grant never outlives the Switchboard credential it came from. Provisioning and revocation both go through the existing authenticated control-plane path and require a control-plane session and CSRF token.

Reads consult the local authority ledger only. There is no per-read call to Switchboard, and a denied observer never reaches stored content. The consequence is an explicit exposure window: a Switchboard-side suspension or retirement after provisioning does not by itself stop Lantern reads. Lantern-side revocation or grant expiry stops them, bounded by the grant expiry above. The two sides are independent, so an operator removing an observer revokes the Lantern grant as well as acting at Switchboard.

The scope comparison itself is the ledger primitive's superset-tolerant match; the observer gate always requests exactly the `{project, access: read}` scope shape, so no extra key can ride along on an observer read.

`crates/lighting-service/src/observer.rs` holds the mapping; `crates/lighting-service/tests/observer_provisioning.rs` proves the four contract cases — in-scope reads allowed, foreign-scope reads denied against a populated ledger, mutations and non-read-only provisioning refused, and a revoked credential denied — plus state and expiry refusal with expiry capping. No live observer is enrolled by this code, and it changes no existing permission.
