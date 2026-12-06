# Lantern Plug — Specification and Road to 1.0

**Specification:** LP-SPEC-001, revision 0.1  
**Date:** 2026-12-06  
**Status:** Proposed engineering baseline; first implementation slice subject to preflight and independent acceptance.  
**Home:** Lantern Keeper repository. **Licence:** MIT OR Apache-2.0, consistent with Keeper.  
**Owner of product direction:** Matthew. **Technical acceptance:** workshop technical reviewer.

## 1. Product promise

Give an ordinary program durable, attributable, model-independent memory in approximately three lines of application code. Install a small open client, connect through an already authorised environment, remember and retrieve useful knowledge. No repeated passwords, copying codes or tokens, hand-built authentication plumbing, compulsory model calls or separate database. A developer outside the workshop can implement the same documented interface and use their own authorised Lantern Keeper deployment.

Lantern Keeper is the canonical durable knowledge service. Lantern Plug is its official lightweight client component, not a new memory engine, hosted service, agent or universal application database. Temporary computation belongs in the consumer; transactional state, message queues and execution authority remain in their owning systems. An application's failure to access memory must not silently invent a second authoritative store.

### Users and priority

1. Small Python tools and research programs.
2. TypeScript/JavaScript applications and Pi extensions.
3. Rust applications, with reuse of the existing native client where sensible.
4. Shell scripts and arbitrary languages through the CLI and open protocol.
5. AI agents through existing MCP surfaces; ordinary code does not need an MCP agent loop.

First prove a real program-to-program memory exchange. Prefer the easiest useful vertical slice over four simultaneous SDK projects.

## 2. Established baseline and verification boundary

At drafting, Keeper master was observed at 2fe9cdce697638e5d8488642b6efaf70ccbdef36 (release 0.2.1). Live hosted status reports version 0.2.1, schema hosted-2, protocol 2026-07-28, writer lighting-worker (D1 batch). The workspace already contains lighting-cli, lantern-mcp-core, lighting-core, lighting-service, store adapters and parity harness. The Rust workspace includes reqwest, serde, serde_json, Tokio, clap. Existing local documentation describes a native service, local stdio MCP, and a read-only loopback HTTP MCP adapter. Hosted production currently exposes bounded status, search, context, why, remember, exact source retrieval and note listing to an authorised writer. Existing client and credential facilities must be inspected at their actual revisions, not inferred from historic local documentation.

Do not claim hosted/local feature parity, unattended machine enrolment, a supported public SDK protocol, or existing package distributions before proving them. Current hosted note write is not interchangeable with local claim capture or correction. The starting inventory must identify actual URLs/config discovery, authentication flows, scope/identity binding, request/response schemas, client reuse seam, failure behaviour, and compatibility limits for both profiles. Use the published service/MCP contract and current deployed evidence; no direct database access.

## 3. Architecture and non-goals

```
 Python   TypeScript/JS   Rust   CLI   third-party client
      \         |         |     /          /
           Lantern Plug public contract
           lightweight client / bindings
         existing authorised service interface
                    |
               Lantern Keeper
         sources, notes, beliefs, provenance
```

- One semantic contract and shared conformance fixtures; prefer reuse of existing Rust/client/CLI logic and thin wrappers. A native HTTP implementation in a language is acceptable if simpler than FFI, subprocess startup or packaging a Rust runtime, provided it follows the same wire contract and passes identical tests. Do not mandate a native library or daemon before measurement.
- Choose the narrowest supported transport from verified existing APIs. Prefer one request per routine operation after discovery/authorisation; reuse connection/session if supported. MCP is a compatibility interface, not a mandatory dependency of every ordinary program. Local and hosted profiles expose capabilities explicitly.
- Public contract is versioned and independently implementable, with schemas, examples and conformance fixtures in the same repository. No raw SQL or storage internals in client API. Stable semantic IDs are independent of storage engine and language.
- No new daemon, broker, synchronisation system, embedded model, parallel knowledge store, general database abstraction, automatic knowledge promotion, new OAuth provider or compulsory subscription. Do not change Keeper's core storage solely to support this client. Do not treat the plug as permission to execute external actions.

## 4. Developer experience and contract

Illustrative target interfaces, not claims that packages exist today:

```python
from lantern_plug import Memory
m = Memory.connect()
receipt = m.remember("A useful lesson.")
```

```typescript
import { Memory } from "lantern-plug";
const m = await Memory.connect();
const receipt = await m.remember("A useful lesson.");
```

```rust
use lantern_plug::Memory;
let m = Memory::connect().await?;
let receipt = m.remember("A useful lesson.").await?;
```

```sh
lantern remember "A useful lesson." --json
lantern recall "useful lesson" --json
```

Names are working proposals; reuse the existing lighting CLI rather than introduce a second executable if appropriate. Check package-name availability before public distribution. Show actual runnable installation examples for each released profile. Common workflows use automatic connection and scope discovery where unambiguous; explicit authorised overrides remain available. The three-line target excludes package installation and one-time deployment trust setup, not repeated application-specific authentication.

### Required semantic operations (1.0)

| Operation | Purpose / contract |
|---|---|
| connect / status | Resolve deployment and authorised identity/scope; expose protocol version, supported operations and limits; distinguish configured from actually connected. |
| remember(content, options) | Durable ordinary note write with explicit kind where supported; automatically generate or accept a stable idempotency key; return canonical receipt and stable source/memory references only after confirmed server commitment. |
| recall(query, options) | Bounded search with kind, stable reference, short summary/excerpt and available provenance; no unbounded dump. Maps to existing search semantics. |
| context(query, budget) | Bounded context pack with selection/provenance and truncation signals; use existing server capability rather than client-side materialising all memory. |
| get_source(id, options) | Exact authorised source retrieval, preserving source identity; support native bounded range/pagination where available, or document profile limit. |
| why(belief_id) | Return lineage and revision for an existing belief. Never fabricate provenance, claim status or unsupported graph reasoning. |

The first slice only needs connect/status, remember, recall and exact readback. Context and lineage operations can follow. Correction/claim capture may be exposed only where existing profile semantics and authority support them; not required to expand the production mutation surface for Plug 1.0. Optional features are discoverable and return UNSUPPORTED rather than approximated results. No delete, generic mutation or direct authority grant in routine client.

### Results, errors and compatibility

Use a small shared logical schema with native naming/typing conventions; publish exact normative JSON after inventory. A successful note receipt includes status, source_id, memory_id where supplied, receipt_id and replay indication where supplied. Search entries preserve server-provided kind and reference; missing fields remain absent/unknown, not fabricated. Context includes actual bounds, truncation and relevant references where the server supplies them. Full source bodies and explanations are opt-in, not attached to every result.

Distinguish INVALID_ARGUMENT, NOT_CONFIGURED, AUTH_REQUIRED, FORBIDDEN, AMBIGUOUS_SCOPE, NOT_FOUND, UNSUPPORTED, VERSION_INCOMPATIBLE, RATE_LIMITED, UNAVAILABLE, TIMEOUT, CONFLICT and UNKNOWN_COMMIT as appropriate; map real server semantics, not a second error system. A legitimate empty search is successful, not an error. A transport failure is never an empty successful search. Include retryability and retry-after when supported, safe concise diagnostic, and request reference when available. Native exceptions/results and CLI JSON/exit codes must agree semantically. Unknown optional fields may be ignored; incompatible required contract changes require explicit negotiation. Publish compatibility matrix rather than promise unsupported versions.

### Attribution, scopes and retry

The service is authoritative for identity, granted scopes, revision, timestamps and accepted provenance; caller labels are hints, not credentials. Project inference may use explicit configuration, registered application identity, or repository metadata only when unambiguous and authorised. Ambiguity fails clearly; never guess the wrong project. Scope override must still be server authorised. Ordinary note is not a verified claim. Do not conflate observations, hypotheses or deductions with established facts. Keep exact original text and available attribution; no automatic destructive normalisation.

A remember call may be retried only with the same idempotency key and payload. After uncertain commit, expose the original key for safe recovery; no automatic fresh write. A retry must recover the same canonical record or give conflict/error. Never report success before confirmed commit. Do not automatically replay unrelated application actions. Bound retries and deadlines; honor server backoff. No background polling or outbox in 1.0 unless evidence of a real need and separate acceptance; offline writes return a clear failure/unknown commit so callers can decide what to do.

## 5. Zero-ritual enrolment and trust

Product goal: one secure deployment/workshop setup, then a new authorised tool can connect without the operator typing tokens or passwords again. Zero interaction is conditional on a valid trust anchor; a fresh untrusted machine cannot magically receive private memory access.

### Required behaviour

- Reuse current approved native credential provisioning and Secret Hatch integration if proven available. Keep a machine-level trust anchor in the existing OS-backed credential mechanism or supported equivalent, outside application source, transcripts, command arguments and logs.
- Each enrolled application/principal receives a distinct identity and appropriately scoped durable authorisation. Identity is stable across ordinary restart and upgrade; parallel instances may reuse the same application identity only if explicitly intended. Separate tools/projects must not silently inherit a different principal's credentials.
- Trusted internal tools may receive owner-authorised read/write access in their allowed scope. An enrolment mechanism must not mint wider permissions than its delegated authority. External access is configured by the deployment owner, never implicitly trusted.
- Persistent authorisation has no arbitrary forced expiry. Use existing revocation and supported transparent credential renewal/rotation where applicable; respect server-enforced credential lifetime and revocation. Do not require routine human reapproval. Do not promise indefinite validity of access tokens.
- Never embed a shared administrator credential, duplicate raw tokens, disable authentication or bypass scope boundaries. Do not log secrets. Automatic reconnection may retry safely; explicit denial or revocation must remain denied until genuine reauthorisation.
- If existing machine enrolment is absent, deliver the client proof using an already authorised isolated test principal and document the exact missing capability. Propose the smallest compatible repair, coordinate with the relevant owner and obtain review before production permission changes. Do not stall unrelated client work on that gap, and do not label the manual fallback as zero-configuration acceptance.

Public deployments may require a documented initial authorisation step. Open protocol and open source are not open access to anyone's memory.

## 6. Economy and reliability requirements

Targets below are proposed engineering budgets, to be measured against the existing direct client in the same environment and adjusted only with evidence and reviewer agreement. Correctness and durable semantics take precedence over artificial microbenchmarks.

| Metric | 1.0 target / evidence |
|---|---|
| Routine application code | ~3 lines for a simple authenticated connection and memory write, short additional read example, no bespoke auth code. |
| Setup | Fresh project on already authorised machine: one install command, no manual credential entry; target under 2 minutes excluding slow downloads, measured on workshop Windows and Linux test environment. |
| Model usage | Exactly zero inference calls/tokens inside Plug. |
| Network | One domain request per normal operation on a warm authorised connection when supported; no redundant status/discovery on each call, no idle polling. Account unavoidable protocol handshake separately. |
| Default search | Aim for 8 results, concise excerpts <= 256 Unicode characters each, configurable within server bounds. Return explicit truncation/continuation semantics; exact content retrieved separately. |
| Default context | Aim for 1,024-token server budget where supported and small item count (8); configurable and honest about server token estimation. |
| Latency | Compare cold and warm p50/p95 on 100 controlled requests, excluding provisioning from warm path; target warm added client overhead <= max(5 ms, 10% of direct baseline). Report observed hosted round-trip separately. |
| Dependencies | Reuse runtime standard libraries and existing dependencies; no new runtime service. Report package size and dependency count for each interface, justify any new runtime dependency. |
| Reliability | No lost/duplicate accepted notes under supported retries, no cross-scope access or attribution, no silent stale cache, no false success; tested restart and transient failure. |

Do not call status repeatedly just to reassure the model. Default compact typed outputs and stable references; no whole documents, full histories or repeated tool schemas when not required. Never cache permissions to circumvent revocation. Bound response size and input validation consistently with service limits. Opt-in diagnostics/telemetry only, no private content by default. Reuse existing instrumentation and provide reproducible measurements; do not add a metrics service. No hidden background calls. Client should not prevent unrelated program operation when memory is unavailable; caller decides whether memory is required for a specific action.

## 7. Implementation plan — Road to 1.0

Versions below describe Lantern Plug milestones independently of Keeper's release numbering; final package versioning follows the existing repository/release policy.

| Milestone | Deliverable | Acceptance gate |
|---|---|---|
| 0.1 — Establish the spine | Current API/credential inventory, wire contract draft, one minimal CLI/native client path, conformance fixtures; ordinary note write and exact readback | Real authorised local or hosted test, distinct attribution, retry/error test, baseline latency; list actual gaps. No production change. |
| 0.2 — Useful bindings | Python and TS/JS thin clients using the shared contract; native Rust integration and CLI aligned | Two different languages write/read each other's notes against same canonical deployment; identical semantic fixtures, no duplicated database/auth policy. |
| 0.3 — Just connect | Verified supported machine onboarding, automatic stable identity, scope and credential resolution, reconnect/revocation | Fresh small programs on trusted Windows machine install and read/write without manual token entry; distinct identities and scoped access; revocation/isolation tests; one-time setup documented. If server gap remains, milestone remains open. |
| 0.4 — Useful memory | Context, exact source, belief lineage where supported; compact defaults and capability discovery | Real bounded retrieval with evidence and revision, unknown/unsupported behaviour, no invented facts; published schema and examples. |
| 0.5 — Workshop dogfood | One real small non-AI tool and one AI-adjacent consumer (e.g. Fieldmouse lessons or Thimble read-only experiment), selected after owners coordinate | Evidence of successful repeated use, fewer setup steps and context cost, operator feedback; no unnecessary coupling, no mass migration. |
| 0.9 — Release candidate | Public protocol docs, fixtures, language packaging, installation, update/rollback, compatibility and licences | Clean installs in supported Windows/Linux environments; macOS only if tested, CI gates, exact artifacts/hashes, independent failure/security review; external deployment onboarding proof. |
| 1.0 — Stable | Official open client component, supported API, four interfaces, examples, release notes and support matrix | All mandatory gates passed, independent technical acceptance, owner approves public release. Unproven platforms/features excluded explicitly, not silently claimed. |

Each milestone is a small reviewable change with exact commit, evidence and limitations. Commit often, targeted tests during development, full CI and independent review before release. Reuse existing worktree/branch ownership. Do not pull additional agents into an isolated slice unnecessarily.

## 8. Acceptance suite and release evidence

Publish one versioned, language-neutral fixture suite for request/response compatibility and common semantics. Run native unit tests, integration tests against actual supported local/hosted test profiles, and live isolated smoke tests with synthetic content. No testing with real secrets or private memory in public fixtures.

Mandatory cases:

- fresh connect with available authorised identity; absent config, unavailable server and ambiguous scope; actual capability negotiation;
- exact Unicode note round-trip and stable receipt; cross-language retrieval; identity/project attribution; note remains note;
- retry with identical key/payload after simulated lost response; concurrent same-key retries; changed payload conflict; no duplicate durable record;
- separate authorised principals and scopes, unauthorised read/write rejected, revocation denies continued use, no secrets in source/logs/errors;
- bounded results, empty results, missing source, truncation, unsupported capability, revision/provenance preserved, error parity across wrappers;
- timeout, 429/backoff, transient failure and restart; no endless retries, no false success, unknown commit recoverable;
- package clean install, normal upgrade/rollback, compatibility and environment detection; no mandatory model/provider dependency;
- real zero-ritual machine onboarding, cross-language smoke and external documented initial authorisation; prove old clients continue to work;
- performance report (startup, warm latency, requests, dependency/size, context output), actual supported versions/platforms, operator feedback and remaining trade-offs.

Use existing test harness and live test scope, never alter production access as an incidental test. Any blocker is an open gate, not an excuse to fabricate passing evidence.

## 9. First work packet — LP-001

**Objective:** prove the smallest reusable client path from an ordinary program to canonical Lantern Keeper.  
**Scope:** inventory current native CLI/service/MCP and hosted 0.2.1 contract; inspect existing credential provider, determine reuse path; produce a minimal vertical slice with connect, remember, recall and exact source verification, compact typed results and errors. Prefer current Rust or CLI implementation and a tiny Python consumer; choose another first binding only with concrete lower effort. Add fixtures and tests, draft public contract, document actual usage.  
**Authority:** implement on dedicated branch in Keeper repository after checking active work and ownership. Existing authorised test access only. No deployment, new service, global changes or production grants.  
**Acceptance:** synthetic write/readback against real authorised test profile, exact record and actor evidence, idempotent retry and denial test, simple integration example, no model calls, measured request/latency baseline, source/commit/test evidence. Identify hosted/local discrepancies and enrolment gap if present. Do not claim three-line unattended onboarding until proven.  
**Attention:** only escalate genuine authority, conflicting ownership, missing required interface or meaningful design trade-off. Continue independent nonconflicting tasks. Stop for technical acceptance before broad SDK or provisioning expansion.

## 10. Source and decision references

- Keeper repository: https://github.com/matthewjameswatkins1978-cyber/lantern-keeper
- Baseline: https://github.com/matthewjameswatkins1978-cyber/lantern-keeper/tree/2fe9cdce697638e5d8488642b6efaf70ccbdef36
- Existing local API documentation: docs/mcp.md; source workspace Cargo.toml; docs/ROADMAP.md (dated, not live proof).
- Live hosted status observed 2026-12-06, as recorded in section 2.
- Working decisions: shared memory default, open official component, Python/TS/Rust/CLI, context economy, one-time trust and no repeated credentials. Thresholds, API names, milestone numbering and transport choice in this specification are proposed design decisions; use preflight evidence to refine, not quietly expand scope.

**Success:** a new ordinary program remembers something useful, another retrieves it, and neither developer nor AI has to build a memory system to make it happen.
