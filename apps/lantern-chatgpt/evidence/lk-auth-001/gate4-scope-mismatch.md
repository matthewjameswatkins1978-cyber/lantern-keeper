# LK-AUTH-001 — Gate 4 incident: connector scope mismatch (fixed, pending review)

Reported by Lucy (Switchboard thread `lk-auth-001`), observed by Matthew during the
primary live connector witness on 2026-12-05:

> `connector_scope_mismatch: the connector requested scope "lantern:read" but this
> gateway currently requires "lantern:read-and-remember"`.

## Diagnosis (sanitized)

- The requested `lantern:read` is a scope name **this gateway itself issued
  before remember mode existed** (it is in `issuedScopeNames`, and the refresh
  path already honours it, down-scoped to the grant's own scope).
- The gateway was deployed with `CHATGPT_ENABLE_REMEMBER=1`, making
  `lantern:read-and-remember` the configured name. The authorize gate added by
  the LK-AUTH-001 repair required brand-new authorization to request the
  configured name **exactly**, so any reconnect by the standing ChatGPT
  connector — whose manifest still carries the historic read-only name — was
  refused with the typed code above. This is the gate's exact-scope rule
  regressing a legitimate narrower read request, not a misconfigured connector
  and not a stale grant.
- The standing grant `grant:lantern-chat:YwsCUx0kP41srMsA` is unaffected by this
  incident and remains durable (no TTL) as migrated.

## Fix (smallest reversible change; no new security, no expirations, no architecture change)

In `apps/lantern-chatgpt/src/lantern-chatgpt-oauth.ts`:

1. Brand-new authorization accepts the currently configured name **or**, when
   remember is enabled, the historic read-only name `lantern:read`. Exactly
   ONE acceptable name may be requested per authorization (independent-review
   tightening): a request carrying both names is refused rather than minting
   a union grant with write capability. When
   remember is disabled, the remember name remains refused (it names a
   capability the deployment cannot serve). Advertised metadata
   (`scopes_supported`, `requiredScopes`) is unchanged: new clients should
   still prefer the configured name.
2. The consent **approval** previously stamped the configured name into
   `completeAuthorization({ scope: [scope] })`, which would have widened a
   read-only consent to remember capability once (1) made such consents
   reachable. It now approves exactly the scope the authorize gate validated
   (`approved.request.scope`) — **no widening**: a read-only consent stays
   read-only, a remember consent keeps remember.
3. The consent page wording matches the actual prospective grant: "read and
   save memories" only when the request carries the remember name, otherwise
   "read-only memory access".

Serving is unchanged and already derives capability from the grant's own scope
(`grantRemember`), so legacy-named grants never gain remember. The refresh path
(`validIssuedScopes`) is unchanged. The standing grant's behavior is unchanged.

## Verification (local, Miniflare)

- `tsc --noEmit`: clean.
- `vitest run`: 12/12 passed, including the extended regression test
  ("remember flip") which now drives the **full** authorize → approve → code
  exchange → refresh → tool-call path under remember-enabled config with a
  legacy `lantern:read` request and asserts: exchange scope `lantern:read`,
  no `lantern_remember` in the catalogue, direct remember call refused at the
  gateway with `-32601`, read tool call 200, refresh 200 returning scope
  `lantern:read`; garbage scopes still refused with the typed
  `connector_scope_mismatch` code; and — added at independent review — a
  request carrying BOTH names is refused instead of minting a union grant.
  The remember-disabled refusal of the
  remember name (typed code) remains pinned.

## Deployment state

- NOT deployed. Production gateway remains `02b3403a` (the deployed gate still
  refuses legacy-name reconnection). Deploy is gated on review acceptance,
  same private-config deploy path as the previous revision.
- Rollback available: previous deployment `7ea7e28`.

## Consequential properties kept

- No scope expansion beyond what the connector itself requested and the owner
  approved; consent-page text equals granted capability.
- Standing grants keep the scope they were consented under, never widened.
- Explicit revocation and redirect approval rules unchanged.
