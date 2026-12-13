# LK-DEEPSEEK-003 Mission 3 — transport inventory and the shared contract

Status: **INVENTORY VERIFIED FROM CODE; NAME-AND-SHAPE CONTRACT NOW ENFORCED BY TESTS.
Behavioural differential testing is NOT done — see "What is not covered".**

Three MCP surfaces exist. They do not expose the same tools, and there is no reason
they should expose *identical* sets — but the divergence was previously undocumented,
so a client written against one surface discovered the others by failing.

## The catalogue, as it actually is

Read from `apps/lighting/src/mcp.rs` (native stdio), `apps/lighting/src/mcp_http.rs`
(native Streamable-HTTP) and `crates/lantern-mcp-core/src/lib.rs` (hosted worker).

| tool | native stdio | native HTTP | hosted |
| --- | --- | --- | --- |
| `lantern_status` | yes | yes | yes |
| `lantern_search` | yes | yes | yes |
| `lantern_context` | yes | yes | yes |
| `lantern_why` | yes | yes | yes |
| `lantern_remember` | yes | — | yes |
| `lantern_correct` | yes | — | yes |
| `lantern_foreman_queue` | yes | — | — |
| `lantern_foreman_review` | yes | — | — |
| `lantern_get_source` | — | — | yes |
| `lantern_list_notes` | — | — | yes |
| `lantern_get_section` | — | — | yes |
| `lantern_access_set` | — | — | yes |
| `lantern_access_get` | — | — | yes |
| `lantern_access_list` | — | — | yes |
| `lantern_access_bind_credential` | — | — | yes |

Totals: **8 native stdio, 4 native HTTP, 13 hosted.** Six tools are shared core;
two are native-only; seven are hosted-only.

## The divergences that actually matter

1. **Scope is required on the hosted seam and advisory natively.** Every hosted
   tool except `lantern_status` takes a required `scope` and partitions on it. On the
   native surface, scope arrives in the request body and — until the correction route
   was wired — was unauthenticated. A client that trusts one surface's tenancy
   guarantees does not get them on the other.
2. **The HTTP surface is a read-only narrowing, not a catalogue.** It serves four
   shared-core tools and refuses everything else with `-32601`. That is deliberate:
   a Streamable-HTTP listener is reachable beyond the local machine.
3. **The foreman pair has no hosted equivalent.** The hosted lane has no foreman
   queue, so those two tools cannot be part of any shared contract yet.
4. **The access plane is hosted-only.** `lantern_access_*` has no native
   control-plane route; the native identity boundary (Mission 2) is a library and a
   route guard, not an enrolled admin surface.
5. **Error shape differs.** Hosted returns tool-domain refusals as HTTP 200 with
   `result.isError`; native returns typed `ApiError` codes with corresponding status
   codes. Same failure, two shapes.

## What is now enforced

`lighting_core::mcp_contract` is the single authority for which tool names exist on
which surface, and it partitions them into `SHARED_CORE_TOOLS` (6),
`NATIVE_ONLY_TOOLS` (2), `HOSTED_ONLY_TOOLS` (7) and `NATIVE_HTTP_READ_TOOLS` (4).

Drift now fails a test on the side that changed:

- `lighting-core` — the categories are disjoint, prefix-consistent, sorted, and each
  surface list is exactly its categories combined (4 tests).
- `crates/lantern-mcp-core/tests/transport_catalog.rs` — the hosted catalogue equals
  `hosted_tools()`; every shared-core tool is present; **only `lantern_status` may
  omit a required `scope`** (verified from the catalogue, and the one legitimate
  exemption, since status reports on the deployment rather than acting on a scope);
  no hosted tool is on neither list.
- `apps/lighting/src/mcp_http.rs` — the native stdio catalogue equals
  `native_stdio_tools()`; every shared-core tool is present; the HTTP surface equals
  `NATIVE_HTTP_READ_TOOLS` as a set (presentation order is not part of the contract).

Before this, adding a tool to one surface was invisible to the others. It is now a
compiler-and-test-visible decision.

## What is not covered, stated plainly

- **No behavioural differential test.** The contract pins names and shapes, not
  semantics. Two surfaces can agree on `lantern_search` and still differ in ranking,
  scope enforcement or error codes — and they do, per points 1 and 5 above. Proving
  behaviour parity needs a harness that drives all three surfaces with the same
  request and compares results; that is a real piece of work, not a test tweak.
- **No single implementation shared across surfaces.** Native stdio and HTTP already
  share `tool_definitions()`, which is why the HTTP list is generated rather than
  hand-written. The hosted catalogue is a separate implementation in
  `lantern-mcp-core` because it is a different deployment with a different storage
  seam. Replacing it with a shared implementation is an architectural change that
  should follow the hosted lane's own convergence work, not be forced now.
- **Tool descriptions are not compared.** They can and do differ in wording.

## Authorisation differential harness

`crates/lantern-mcp-core/tests/authorization_differential.rs` drives **both** decision
functions over the same matrix — hosted `lantern_mcp_core::authorize` and native
`lighting_core::identity::authorize` — and compares **outcome class** (allow / deny),
not payloads or error wording, because the surfaces legitimately word refusals
differently.

Agreement is asserted, and therefore enforced, on the four cases that matter:

| case | hosted | native |
| --- | --- | --- |
| granted scope, read+write grant, read request | allow | allow |
| granted scope, read+write grant, write request | allow | allow |
| granted scope, read-only grant, write request | deny | deny |
| scope never granted | deny | deny |
| wider scope requested than granted | deny | deny |

### One divergence, pinned rather than hidden

When a credential has **no per-scope grants**, the models genuinely differ: hosted
falls back to the credential's own scope list plus its read/write ceiling (allow),
while native has only per-scope grants (deny). Both are internally consistent and
fail closed within their own model. The test asserts `hosted = allow`, `native = deny`,
and that they are **not equal** — so if the models ever converge, the pin fails and has
to be removed deliberately instead of going stale.

An ordering detail the same test exposed: when grants *are* present, hosted checks
them and returns without consulting the credential ceiling, which is why the divergence
only appears in the no-grants case. That was not obvious from reading either function
in isolation.

### One asymmetry with nothing to compare

`lantern_access_*` requires the workshop-steward flag on the principal itself, never
implied by scopes or grants. The native surface has no control-plane routes, so there is
nothing to differentially test; the test records the hosted refusal so the asymmetry is
deliberate rather than forgotten.

### Still not covered

Tool-level behaviour — ranking, persistence, error codes, payload shape — is not
compared. That needs a harness that runs the hosted **worker**, which lives in its own
workspace outside the buildable set here. The decision layer is now differentially
tested; the request/response layer is not.

## Refusal-semantics differential harness

`crates/lantern-mcp-core/tests/refusal_semantics_differential.rs` asks the question a
client asks next: *when* a request is refused, does it learn why with the same
granularity on both surfaces?

**No.** The two layers refuse in the same *family* — `Forbidden`, `InvalidInput` — but
at different granularity:

| refusal | hosted | native |
| --- | --- | --- |
| scope never granted | `Forbidden("scope not granted to this credential")` | `Forbidden { .. }`, unclassified |
| granted scope, wrong access kind | `Forbidden("lacks write permission for this scope")` | `Forbidden { .. }`, unclassified |
| access admin without steward flag | `Forbidden("requires workshop steward authority")` | no equivalent — no control-plane routes |
| invalid scope | `Invalid(..)` | `InvalidScope(..)` |

Five tests enforce the part that matters and pin the part that differs:

- the **family is asserted equal** on both surfaces for an ungranted scope and for an
  insufficient access kind, so a refusal can never become an *allow* on one side while
  the other refuses;
- the hosted **sub-classes are asserted distinct** (`ScopeUngranted` vs
  `AccessKindMissing`) and the native **collapse is asserted** — both native cases are
  the same `Forbidden` kind, deliberately: it names the principal, scope and access
  kind, which is what an operator needs, and it does not try to classify the cause;
- a sweep asserts no hosted refusal is ever **unclassified**, so a new failure mode
  cannot appear without somebody deciding how it is reported.

Practical consequence for a client: branching on hosted refusal *text* to distinguish
"scope not granted" from "wrong access kind" works hosted and silently degrades natively.
Branch on the family, or ask the surface for its reason field — do not parse prose.

## Read-side tenancy gap: identity is enforced, scope is not (found while repairing F-B6)

Repairing Ember's F-B6 (the scoped context route served the unscoped compile) made the
distinction visible: **the native read surface enforces identity but not tenancy on most of
its read routes**, because those routes carry no scope at all.

Audited by tracing every unscoped read call in `epistemic_ops.rs` back to its service method:

| route | service method | scope input | consequence in Require mode |
| --- | --- | --- | --- |
| `POST /api/v1/epistemic/context` | `compile_context_scoped` when a scope is supplied | yes | filtered — fixed at 510af469 |
| `GET /api/v1/beliefs/search` | `search_beliefs` → `list_claims(false)` + `list_beliefs(true)` | **none** | any authenticated caller sees every belief and claim |
| `POST /api/v1/memory-items/search` | `search_soft` → `search_memory_items` | **none** | any authenticated caller sees every soft-memory item |
| `GET /api/v1/beliefs/{id}/explain` | `explain_belief` → `list_beliefs(true)` | **none** | same |
| `GET /api/v1/claims` | `list_claims` | **none** | same |

This is not a filter that can be repaired inside the route: the DTOs have no scope field, so
adding one is an **API change with client consequences**, exactly the shape of Ember's F-B7
(two error envelopes). It is recorded rather than slipped in, and it is the honest answer to
"is the native lane tenant-safe?" — today: no, it is caller-safe.

The mitigations that do exist and are verified: the router-wide credential gate (every mutating
`/api/v1` request needs a credential in Require mode), scope authorization on every
scope-bearing write route, and now scope filtering on the scoped context compile.

## Next action

Build the behavioural harness: one request set, driven against native stdio and the
hosted worker, comparing outcome *classes* (accepted / refused-for-scope /
refused-for-credential / not-found) rather than payloads, since payload differences
are expected where the storage seams differ.

## Response envelope shapes, for client authors

Found while Ember built the integration journey, which cost her a debug cycle on the third
shape below. A client author reads the success path and the failure path of a route and assumes
they share a shape; across this API they do not.

| Surface | Success shape | Failure shape |
|---|---|---|
| Correction routes | `{correction:{...}}` — the record is nested under the operation name, not returned bare | domain failure `{code,message}` |
| Domain routes (`/api/v1/memories`, beliefs, claims) | the record itself | `{code,message}` — flat, no envelope |
| Identity / authorisation | the record itself | `{error:{code,message}}` — wrapped |

Two consequences worth naming rather than leaving to be discovered:

1. **A parser written against a successful correction must unwrap `correction`**, and a parser
   written against a successful belief must not. There is no single "record" accessor that is
   correct across the surface.
2. **A failure parser written against the identity shape misses every domain failure**, and
   vice versa: one looks for `error.code`, the other for `code`. A client that checks only one
   will treat the other family's refusals as malformed successes.

This is the F-B7 divergence, recorded here where a client author will meet it rather than only
in a commit message. It is **not** unified: collapsing the shapes is a breaking change for any
existing parser, so it needs Lucy's sign-off and a client-migration story, not a quiet
refactor. The safe interim rule for clients is to branch on HTTP status first and then probe
both `error.code` and `code`.
