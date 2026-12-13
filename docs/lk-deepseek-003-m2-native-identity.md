# LK-DEEPSEEK-003 Mission 2 — native identity boundary

Status: **IMPLEMENTED AND VERIFIED (identity + enrolment migration). Route-level
enforcement is not yet wired; see "What is not done".**

The native lane had no identity: scope arrived in the request body and the correcting
principal was the constant `"matthew"`. This is the smallest boundary that can
replace that, modelled on hosted ACCESS-001 so an existing enrolment can be carried
across rather than re-invented.

## What exists

`lighting-core::identity` (pure, no I/O):
- `AccessPrincipal`, `Credential`, `ScopeGrant` mirroring the hosted
  `access_principal` / `access_credential` / `access_grant` columns.
- Secrets are never stored or logged: only the SHA-256 fingerprint is compared.
- `authorize` matches scope **exactly** after normalisation — the same rule
  `memory_item_authorized` already applies — so a broader caller scope cannot reach
  a narrower record, and a narrower caller scope cannot be widened by one.
- Fail-closed: unknown credential, revoked credential, inactive principal, missing
  grant, or a read-only grant used for a write are all refusals.
- `idempotency_key(principal, scope, caller_key)` makes the principal part of the
  key, so two principals reusing a client key cannot replay each other's receipts.
  This is the replacement for the hard-coded operator principal.
- Explicitly **not** the Tethers authority path: permission on memory and permission
  to run an effect stay separate systems.

`lighting-store-surreal::identity_store`: durable `access_principal`,
`access_credential`, `access_grant` with unique indexes, credential binding keyed by
fingerprint, and a revocation that reports whether it actually transitioned (a
second revocation is not a second success). `authenticate` and `authorize` delegate
the decision to `lighting-core`, so a service and a test cannot disagree about it.

The native logical export now carries the access plane. Before this change a native
backup silently lost every credential and grant.

## Evidence

- 8 core unit tests: two principals resolve independently; unknown, blank and
  revoked credentials refused; suspended principal refused with a live credential;
  exact-scope allow and wrong-scope refusal; a read grant never authorizes a write;
  no grant at all refused; identical caller keys do not collide across principals
  while a genuine retry still deduplicates; scope fingerprints are order-independent.
- 6 store integration tests against a real embedded database with two fictional
  principals (alice/bob) and synthetic secrets: separate grants, wrong-scope refusal,
  read-only grant refusing a write, revocation effective on the next request,
  suspended principal, unknown secret, replay isolation.
- Migration test: an enrolment converted from the D1 fixture restores into a native
  store and **works** — credential present and active, principal active, grant
  matched, `authorize` allows read+write on the granted scope and refuses a
  different one. The families `access_principal`, `access_credential` and
  `access_grant` moved from "incompatible" to "converted": 11 of 16 hosted families
  now convert, 4 declared incompatible, 1 informational.
- Whole suite green: lighting-migrate 8/8, store export/fence/gitattributes/changes
  14/14, identity_boundary 6/6, `clippy -D warnings` clean.

Two facts the tests forced into the design:
- the identity store's record-id derivation had to become the single source for both
  the store and the converter, otherwise a migrated credential collides with the
  unique index and the restore fails;
- the derivation had to be a bare-safe key (`id<hex>`, not `id-<hex>`) because a
  quoted id restores correctly but then diffs as changed against a native re-export.

`access_idempotency` remains explicitly unconverted: it guards grant mutations, and
inventing a native receipt chain for it would claim tamper evidence the hosted row
never carried.

## What is not done (stated, not implied)

- **Route-level enforcement.** The native HTTP and MCP surfaces do not yet require a
  credential. This is the remaining piece of Mission 2 and it is the consequential
  one: until it lands, identity exists and is correct but is not *required* by the
  routes, and `CORRECTION_IDEMPOTENCY_PRINCIPAL` is still the constant in
  `epistemic_ops.rs`. Wiring it is a per-route change with client-compatibility
  consequences (native MCP currently has no credential check at all), so it should
  be reviewed rather than slipped in.
- No control-plane route for enrol/revoke yet; operations go through the repository
  API. Hosted has `lantern_access_set/get/list`.
- Existing client enrolments have a conversion path but no automated drill yet.

## Route-level enforcement (part 3)

The correction route now resolves a caller before it writes:

1. `Authorization: Bearer <secret>` → `IdentityService::resolve` → a principal, or a
   typed refusal (`credential_required` 401, `malformed_authorization` 401,
   `credential_unknown` 401, `credential_revoked` 401, `principal_inactive` 401).
2. `authorize_scope(caller, request.scope, Write)` → `scope_forbidden` 403 when the
   caller holds no write grant for that exact scope.
3. `record_correction_as(request, caller.principal)` — the composite idempotency key
   is `principal|scope_hash|caller_key`, so the hard-coded operator principal is no
   longer used on an authenticated path, and two principals reusing one client key
   cannot replay each other's receipts.

`record_correction` (no principal argument) remains, delegating to the legacy
operator constant, so the reconciliation helpers and the existing suite are
unaffected. `CORRECTION_IDEMPOTENCY_PRINCIPAL` is now documented as the legacy
fallback rather than the identity of every correction.

### Mode, and why the default is `off`

`LIGHTING_AUTH_MODE=require` enforces identity on wired routes. The default remains
`off`, and that is a deliberate, stated trade:

- the native MCP surface has no credential check at all, and native clients send no
  `Authorization` header; flipping the default would break every existing caller in
  one release with no migration path;
- `off` still honours a credential when one is presented, so a caller can upgrade
  before the flag flips and immediately gets the stricter path. Identity can never
  make a request *less* checked than it was.

What `off` does **not** do is enforce scope for unauthenticated callers; that is the
historical behaviour and it is named here rather than implied.

### Evidence

`crates/lighting-service/tests/native_identity_wiring.rs` (4 tests, real embedded
identity store, two fictional principals):

- `require` mode: missing header, malformed scheme, unknown secret and empty header
  each refused with the distinct code; a live credential authorized on its granted
  scope and refused on another; revocation effective on the very next resolve.
- `off` mode: no header keeps the legacy principal unauthenticated, and a presented
  credential is still authorized and still refused outside its grant.
- unwired service: `caller_from_headers(None, ..)` and `authorize_scope(None, ..)`
  behave exactly as before identity existed.
- two principals are never the same caller, each authorized only within its own
  grant, with a read-only grant refusing a write.

Existing suite unaffected: `lighting-service` lib 88 passed / 1 ignored,
`q18_correction_gap` 5/5.

### Still not enforced (unchanged statement)

Only the correction route is wired. The remaining native routes still accept scope
from the request body without a credential, and there is no control-plane route for
enrol/revoke. Wiring the rest is mechanical but consequential (each route needs a
client-compatibility decision), so it is queued rather than half-done.
## Next action

Wire authentication into the native routes: an extractor that resolves a bearer
credential through `SurrealIdentityRepository`, authorize per request scope, and
replace the hard-coded principal in the correction path. Keep a documented
compatibility mode only if a caller cannot be upgraded in the same release.
