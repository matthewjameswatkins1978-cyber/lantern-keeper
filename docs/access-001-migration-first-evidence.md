# ACCESS-001 — migration-first and legacy-fallback evidence (findings 3 & 4)

Executed 2026-12-06 against the binding-split code with the steward and
deploy-proof fixes, on **local miniflare only** (wrangler `--local`,
port 8799, ephemeral state under `.wrangler/`). Zero production or
staging contact. Synthetic bearers only; raw values live under
`apps/lighting-worker/.preview-secrets/` (gitignored) and are never
printed. The cutover flag was set and cleared **locally for this
evidence only** — it is never set by schema application or ordinary
grant operations, and the hosted flag remains owner-authorised one-time
release work.

## Why this ordering is hard (finding 4)

The managed digest lookup runs first on every request. Against a
database without the `0004_access_grants.sql` tables it fails closed —
so deploying this worker before applying the migration would deny ALL
authentication. The safe order is migration-first: `0004` is additive,
old code ignores it, and it sets no cutover flag.

## Phase 1 — schema WITHOUT 0004 (deploy-first mistake, simulated)

Procedure: wipe local D1 state; apply only `0001`, `0002`, `0003`;
`worker-build --release`; `wrangler dev --local --port 8799`; probe
`lantern_status`.

```
PROBE A: legacy steward bearer (a credential that works today)
HTTP 500: {"error":{"code":-32000,"data":{"typed":"storage"},
  "message":"storage error: statement failed","id":null,"jsonrpc":"2.0"}}

PROBE B: garbage bearer
HTTP 500: {"error":{"code":-32000,"data":{"typed":"storage"},
  "message":"storage error: statement failed","id":null,"jsonrpc":"2.0"}}
```

Observed: **every request is denied — no data, no fallthrough to any
deployment secret**, for valid and invalid bearers alike. This is the
fail-closed proof: deploy-first would take authentication down
entirely (HTTP 500 typed `storage` is the operator signal that the
schema is missing, not an auth answer).

## Phase 2 — apply 0004, still pre-cutover

```
0004 applied, exit=0
legacy-steward -> HTTP 200: {"server":"lantern-keeper-mcp",
  "schema_version":"hosted-3","protocol":"2026-07-28","version":"0.2.1", ...}
```

Observed: migration-first restores normal operation; schema reports
`hosted-3`; legacy credentials keep working (legacy fallback active).

## Phase 3 — cutover flag set LOCALLY (finding 3 evidence)

```
INSERT access_managed_cutover (local evidence only)

legacy-steward (post-cutover, ordinary registry retired)
  -> HTTP 401 {"data":{"typed":"unauthenticated"},"message":"authentication failed"}

deploy-proof (post-cutover, dedicated credential preserved)
  -> HTTP 200 {"server":"lantern-keeper-mcp","schema_version":"hosted-3", ...}
```

Observed: after cutover the ordinary secret registry retires with
**401 typed `unauthenticated` and no fallthrough**, while the
dedicated deployment-proof credential (fixed synthetic scope
`project=deploy-proof`, `workshop_steward=false` — isolated, cannot
manage access) **keeps working across the cutover**, as contract §6
requires. The enrollment secret retires with the ordinary registry
(post-cutover new identities bind through the managed path or the
owner migration) — recorded as a deliberate reading Lucy may override.

## Phase 3b — clear the local flag

```
legacy-steward (flag cleared) -> HTTP 200
```

Observed: pre-cutover legacy behaviour is fully restored; the local
database is left pre-cutover.

## Phase 4 — full lifecycle at this head

`python bindings/python/examples/access001_preview.py ...` →
**19/19 checks passed** (grant-only receipts with leak-canary
assertions, digest-only binding, revoke→typed 401, regrant without
rebinding, credential-level revocation with principal active, stale
revision and idempotency conflicts typed 409).

## Commands (exact)

```powershell
# Phase 1
Remove-Item .wrangler\state -Recurse -Force
foreach ($m in '0001_hosted_schema.sql','0002_hosted_remember.sql','0003_hosted_actor.sql') {
  npx wrangler d1 execute lantern-keeper --local --file "..\..\crates\lighting-store-d1\migrations\$m" }
worker-build --release
npx wrangler dev --local --port 8799     # then POST lantern_status with a legacy bearer
# Phase 2
npx wrangler d1 execute lantern-keeper --local --file ".../0004_access_grants.sql"
# Phase 3 (LOCAL ONLY — never on hosted)
npx wrangler d1 execute lantern-keeper --local --command \
  "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('access_managed_cutover','local-evidence-only')"
# probe legacy steward (expect 401) and deploy-proof (expect 200)
# Phase 3b
npx wrangler d1 execute lantern-keeper --local --command \
  "DELETE FROM schema_meta WHERE key = 'access_managed_cutover'"
```

## Related code-level evidence (findings 1 & 2)

- Finding 1 (steward authorization): `crates/lantern-mcp-core` — the
  per-scope grants block now skips workshop stewards (the flag is
  operator authority and never narrowed); pinned by
  `access_admin.rs::steward_flag_is_never_narrowed_by_grants` (steward
  with a read-only grant still writes anywhere; the same grants on an
  ordinary principal stay narrowed).
- Finding 2 (mixed-scope leak): pinned by
  `access_admin.rs::mixed_scope_principals_enforce_grants_per_scope`,
  demonstrated red on a flattened `authorize` (disposable worktree,
  never pushed: `per-scope enforcement broken: write allowed on a
  read-only scope: Ok(())`) and green on every head of this PR; the
  release lineage carries the pairing per-scope path that closes it.
