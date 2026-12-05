# LK-AUTH-001 deployment plan — ChatGPT OAuth gateway repair

Status: DRAFT — do not deploy. Production deployment requires the
independent review to pass first (mission constraint: "No production
deployment until independently reviewed").

Repair commit: `9c6f6dca04a2bb9e08553e93fbff5a1e69f0c5a7` on
`lk/lk-auth-001-gateway-repair` (base `7ea7e28`, the commit currently
deployed as Worker version `101706ab-ca42-4799-a6cd-3e6ddbb37f40` of
`lantern-keeper-chatgpt`).

## What this repair changes in production behavior

1. **Refresh grants become durable.** No `expiresAt`, no KV auto-delete.
   Consent for `grant:lantern-chat:YwsCUx0kP41srMsA`-style grants no
   longer dies 7 days after approval; access tokens still rotate every
   hour via the refresh flow.
2. **Revocation remains complete and immediate** via grant deletion
   (`wrangler kv key delete`, or ChatGPT-side connector removal followed
   by gateway-side grant cleanup), or by removing the redirect from
   `CHATGPT_OAUTH_REDIRECTS`.
3. **Scope/consent changes stay meaningful** (semantic comparison) but
   cosmetic JSON reformatting no longer revokes anything.
4. **New diagnostics**: `X-Lantern-OAuth-Diagnostic` response codes and a
   sanitized hourly `lantern.oauth.health` inventory (grant/client
   counts only).

## Pre-deployment gates (all must pass)

- [x] Typecheck + 12/12 vitest suite green at `9c6f6dc` (local
      evidence, recorded in the mission ledger).
- [ ] Independent code review of the `9c6f6dc` diff (diff reviewers:
      Lucy or a designated inspector; the diff touches only
      `apps/lantern-chatgpt`).
- [ ] LK-AUTH-003 staging verification pass (Pi 2, test-only additions
      against `9c6f6dc`, no shared-file edits, separate worktree).

## Standing-grant rescue (verified semantics, decision for Lucy)

The deployed code stamps `expiresAt` **at approval time only**; neither the
old nor the repaired refresh path ever clears or re-creates a pre-existing
stamp (`saveGrantWithTTL` re-puts with `expiration: max(expiresAt, …)`
whenever the field exists — verified in `@cloudflare/workers-oauth-provider`
1.2.4, dist/oauth-provider.js:4608, refresh flow ~3697/3778; independently
re-verified by the LK-AUTH-003 suite: 27/27 green at 587db91, control run
on pre-repair source fails 7/15). Rotation therefore does NOT rescue a
stamped grant, and an old stamp survives a migration even under the
pre-repair code (verified: the old refresh path never re-stamps), so a
migration performed before the deploy is durable — but between migration
and deploy the old code's lost-response replay dedup no longer works for
that grant (it needs `expiresAt`). **Cleanest order: deploy first, then
migrate, connector idle.**

The **8 standing `client:` records also carry 90-day registration stamps,
and the repair does NOT heal them**: with `clientRegistrationTTL: undefined`,
`renewClientRegistrationIfDue` returns early and `putRegisteredClient` only
runs at registration, so pre-repair client records keep their
`registrationExpiresAt` and KV TTL and are deleted on their original stamp
dates (≈90 days after registration), after which the connector fails with
`invalid_client` and needs re-registration + re-consent. This is true under
BOTH options below — migrating those 8 records is therefore required in
either case to make this the last re-approval ever (mission constraint: no
deletion of existing client grants).

`grant:lantern-chat:YwsCUx0kP41srMsA` refreshes only until
**2026-12-06T22:12:37Z** (expiry minus the 60 s KV minimum), and its KV
record auto-deletes at 2026-12-06T22:13:37Z.

- **Option A — one-time operator migration** (protocol drafted and pinned
  by the LK-AUTH-003 review suite, migration tests prove each property):
  after the repaired code is serving and before 2026-12-06T22:12:37Z,
  rewrite the still-valid stamped records — strip `expiresAt` from `grant:`
  records, `registrationExpiresAt` from `client:` records (the ONE field
  only; everything else byte-identical → no scope widening), re-put
  **without** a KV TTL. Never create a record that is already absent
  (expired/revoked records stay gone; no resurrection — asserted 400/401).
  This preserves the CURRENT consent and all 8 standing client
  registrations. Residual risks, disclosed: production KV record values are
  read and rewritten by the operator tool (encrypted payloads stay
  encrypted; the tool never logs or emits values — summary output is key
  names and rewritten/untouched counts only), and KV read→put is not
  atomic — a ~1-round-trip window per record in which a concurrent grant
  deletion could be undone by the migration write. Mitigation: run it
  connector-idle, one record at a time, re-verify after each, record
  pre/post key lists. The migration tool is written only after this option
  is chosen, and its behavior is pinned by the LK-AUTH-003 migration tests.

  **Migration acceptance gates (witness evidence chain, per the
  independent reviewer — evidence not in this shape is unverified):**
  1. Pre-migration key list: every `grant:`/`client:` key with its KV
     expiration (null vs timestamp) — key names only, never values.
  2. Per record: JSON before/after as hashes plus a diff showing exactly
     one field removed (`expiresAt` for grants, `registrationExpiresAt`
     for clients) and no other change.
  3. Post-write re-read per record showing no KV expiration.
  4. A post-migration refresh returning 200 that serves a read, with the
     rotated access token's scope identical to before.
  5. The negative: any record that was already absent (or deleted as a
     control) stays absent and its refresh still returns 400
     invalid_grant — proving the tool did not recreate it.
  6. Timing: start/end timestamps and confirmation the connector was idle
     throughout.
- **Option B — one final re-approval** (zero migration of the grant): let
  the standing grant expire; after the deploy Lucy performs one final
  interactive re-approval through the ChatGPT connector. The new grant is
  immortal under the repaired configuration. This violates no mission
  constraint (repeated authentication is forbidden *during investigation*,
  which is over), but it discards the standing consent and adds ~24 h of
  connector downtime for Lucy. NOTE: Option B still requires migrating the
  8 standing `client:` records (or accepting a fresh registration),
  because the repaired code does not heal them — otherwise the same
  re-auth cycle returns ≈90 days later.

Either way, item 6 below (25-hour no-expiration confirmation) is the
acceptance-critical durability evidence.


## Deployment sequence

1. **Snapshot the live grant inventory** (names + expirations only,
   never values):
   ```
   wrangler kv key list --namespace-id 81a38d7e530e4e9e82589548fcb126aa --remote
   ```
   Effectively there should be 8 `client:` keys and 1 `grant:` key.
   Record the list in the mission evidence.
2. **Wait for the serving window**: the live grant
`grant:lantern-chat:YwsCUx0kP41srMsA` expires **2026-12-06T22:12:37Z** for
refresh purposes (KV auto-delete at 2026-12-06T22:13:37Z). Deploy early
enough to leave a decision-and-action window for the standing-grant rescue
(see the previous section: Option A migration, or Option B's one final
re-approval). If neither rescue is performed before expiry, Option B
applies by default and the re-approval after this deployment is the last
one this repair ever requires.
3. **Private deploy config**: already created and locally present at
   `apps/lantern-chatgpt/wrangler.lk-auth-001.deploy.local.jsonc`
   (gitignored via `apps/lantern-chatgpt/*.deploy.local.jsonc`). All
   non-secret values were recovered *from the live worker version* with
   `npx wrangler versions view 101706ab-ca42-4799-a6cd-3e6ddbb37f40 --name lantern-keeper-chatgpt --json`
   so the redeploy changes exactly two things and nothing else:
   - adds `observability.enabled = true` and `triggers.crons = ["0 * * * *"]`
   - ships the repaired source
   Everything else matches the currently deployed version verbatim:
   `OAUTH_KV` id `81a38d7e530e4e9e82589548fcb126aa`, ratelimit
   `CHATGPT_OAUTH_LIMIT` namespace `2711260137` (60/60s), vars
   `CHATGPT_OAUTH_ORIGIN=https://lantern-keeper-chatgpt.matthewjameswatkins1978.workers.dev`,
   `CHATGPT_OAUTH_REDIRECTS=https://chatgpt.com/connector_platform_oauth_redirect`,
   `CHATGPT_OAUTH_SCOPE_JSON={"project":"lantern"}`,
   `CHATGPT_OAUTH_DISABLED=0`, `CHATGPT_ENABLE_REMEMBER=1`,
   `CHATGPT_WORKSHOP_STEWARD=1`,
   `LANTERN_MCP_UPSTREAM=https://lantern-keeper-mcp.matthewjameswatkins1978.workers.dev/mcp`,
   compatibility date `2026-11-01`, flags `nodejs_compat` +
   `global_fetch_strictly_public`. The two secrets
   (`CHATGPT_OAUTH_OWNER_HASH`, `LANTERN_MCP_CREDENTIAL`) remain bound
   on the worker and persist across this deployment; no credential is
   written to any file. `wrangler deploy --dry-run` against this config
   was verified locally on 2026-12-05: bindings list matches, bundle
   builds.
4. **Deploy** from the repaired revision:
   ```
   git checkout 9c6f6dca04a2bb9e08553e93fbff5a1e69f0c5a7
   cd apps/lantern-chatgpt
   npx wrangler deploy --config wrangler.lk-auth-001.deploy.local.jsonc
   ```
   (never the base `wrangler.jsonc`, which carries no bindings; the
   deploy config adds an announcement message such as
   `--message "LK-AUTH-001 durable grants 9c6f6dc"`).
   Record the new Worker version id:
   ```
   wrangler deployments list --name lantern-keeper-chatgpt
   ```
5. **Immediate post-deploy qualification** (from the LK-CHAT-001
   post-deploy checklist):
   - `GET /.well-known/oauth-authorization-server` returns 200.
   - `GET /oauth/chatgpt/authorize` with known-bad params returns
     either a typed `X-Lantern-OAuth-Diagnostic` code (reachable cases)
     or the catch-all; body must be plain text (never ambiguous HTML).
   - Hourly health inventory visible in `wrangler tail` /
     observability: `lantern.oauth.health` with `grants>=1`,
     `clients>=8`, and **no** grant ids, client ids, tokens, or key
     names in the payload.
   - Lucy performs **one** connector call; the standing grant must
     refresh and succeed **without** any interactive re-approval.
6. **Grant-durability confirmation (the acceptance-critical check)**:
   after ≥ 25 hours of the new version serving (past the point where
   the old code would store/expire), verify the standing grant:
   ```
   wrangler kv key list --namespace-id 81a38d7e530e4e9e82589548fcb126aa --remote
   ```
   The `grant:` key must show **no expiration**. Successful reconnection
   alone is not acceptance evidence; the missing expiration is.

## Rollback

`wrangler rollback lantern-keeper-chatgpt` or redeploy `7ea7e28` via the
same private config. Rollback cost: grants minted after deployment
remain valid KV records but revert to 7-day behavior... (they carry no
`expiresAt`; the old code would keep serving them until next refresh
rotation re-writes an `expiresAt` — see the repair's
`grant-persistence.test.ts` continuity tests for the semantics).

## Known limitations / follow-ups

- Item 7 of the original packet: the deployed gateway source lives on
  unmerged lanes (`lk-chat-001`, now `lk/lk-auth-001-gateway-repair`).
  Merge into master is a separate decision after independent review.
- `pkce_s256_required` / `connector_resource_mismatch` diagnostic codes
  are defense-in-depth: with the current library the client-validation
  error surfaces first (catch-all code); the typed codes fire only if
  gateway capabilities change.
