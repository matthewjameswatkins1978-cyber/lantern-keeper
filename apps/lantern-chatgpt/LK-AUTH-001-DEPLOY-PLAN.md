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

## Deployment sequence

1. **Snapshot the live grant inventory** (names + expirations only,
   never values):
   ```
   wrangler kv key list --namespace-id 81a38d7e530e4e9e82589548fcb126aa --remote
   ```
   Effectively there should be 8 `client:` keys and 1 `grant:` key.
   Record the list in the mission evidence.
2. **Wait for the serving window**: the live grant
   `grant:lantern-chat:YwsCUx0kP41srMsA` expires **2026-12-06T22:13:37Z**.
   Deploy after Lucy's latest usage attempt, ideally before 21:00Z on
   Dec 6 so the repair lands while the standing grant is still alive — but
   this is not required: if the grant has expired, one final interactive
   re-approval mints a durable grant (and after this deployment that
   re-approval is the last one this repair ever requires).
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
