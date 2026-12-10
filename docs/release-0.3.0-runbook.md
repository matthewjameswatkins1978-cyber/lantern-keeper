# Lantern Keeper 0.3.0 — manual deployment runbook (owner-executed)

Prepared 2026-12-10 by Ember under LK-REL-030. **Lucy executes; agents do
not deploy.** This runbook uses only existing Wrangler credentials and
existing resources. It does not bypass the #48 workflow gates: it mirrors
them step-for-step, substituting the owner-controlled F-archive recovery
location for the not-yet-declared R2 bucket (see Backup). If any gate below
fails, stop — do not improvise around it.

## 0. Bind to the exact final SHA (do this first)

1. #47 (`87598fe`) and #48 (`0f07c19`) are merged; this release branch is
   rebased onto `0f07c193947427771439330b6a65269092a24bc1`. The deployable
   SHA is the merge commit of the release PR onto that base — record it
   as `$FINAL_SHA` at merge, update the manifest revision table, and use
   a clean checkout at $FINAL_SHA for every command below. Never deploy
   from a preparation-branch head.
2. Confirm `lantern-mcp-core` + `lighting-worker` versions read `0.3.0`
   (`cargo metadata --locked --no-deps`).

## 1. Declare target variables (operator, by exact value)

Repository variables (values are not secrets; declare them in GitHub repo
settings → Variables, or export equivalents for a manual run):

- `LANTERN_DEPLOY_EXPECTED_WORKER` = `lantern-keeper-mcp`
- `LANTERN_DEPLOY_EXPECTED_DATABASE_ID` = the `database_id` in
  `apps/lighting-worker/wrangler.jsonc`
- `LANTERN_DEPLOY_EXPECTED_WORKER_URL` = exact production origin
  (must equal `LANTERN_WORKER_URL` secret byte-for-byte)
- `LANTERN_DEPLOY_BACKUP_R2_BUCKET` = only if/when a private bucket is
  approved; until then the GitHub workflow fails closed at the backup gate
  and this manual runbook's F-archive route (step 2) is the recovery path.

Secrets by name must exist (verified 2026-12-10): `CLOUDFLARE_ACCOUNT_ID`,
`CLOUDFLARE_API_TOKEN`, `LANTERN_MCP_DEPLOY_TOKEN`, `LANTERN_WORKER_URL`.
Legacy cutover flag stays **false**. Do not re-enable it.

## 2. Backup first (existing route, proven tonight)

Run the one-script backup (daily + pre-upgrade trigger; no daemon) **from the $FINAL_SHA checkout** — its manifest records `git_head`; proceed only if that equals $FINAL_SHA and the export is fresh from this step (earlier preparation exports do not satisfy this gate):

```
$env:LANTERN_BACKUP_PASSPHRASE = '<owner passphrase, alphanumeric>'
powershell -File scripts\lantern-backup.ps1   # add -UploadDrive only if an rclone gdrive remote exists
```

Key custody: the passphrase lives only in the owner's environment /
password manager (never in this repo, manifest, or logs). Tonight's
proof-run encrypted archives used throwaway session passphrases that
were never stored: those .7z files are unrecoverable and must not be
treated as backups (their plaintext SQL/ZIP siblings are the proven
copies and are retained untouched). Production runs must use the
owner-held passphrase so the encrypted copy is actually recoverable.

Tonight's proven result (2026-12-10): authenticated remote export
29,459,567 bytes, sha256
`ea7081ec8876094cfa68ebabba53f3011b1c9432ab5e828d367116559e021f96`
in `F:\Matthew Logic Archive\Lantern Keeper\2026-12-10\` with sidecar;
disposable restore reconciled exactly (schema `hosted-3`; source 902,
episode 179, claims 1047, beliefs 4, memory_items 902, revisions 6,
correction keys 4, receipts 151); AES-256 encrypted copy decrypts to the
identical sha256 and re-imports to the same counts. Note: wrangler-local
`--file` import hits `SQLITE_TOOBIG` on this export — restore via sqlite3
CLI `.read` into a fresh local DB file (script does this). Production
currently has **no `source_alias` table** (0005 not yet applied) — expected;
step 3 applies it.

Gate precision: this F-archive route does NOT satisfy the workflow
bucket gate and is not off-device durability. Use it for a manual run
only with Lucy's explicit acceptance recorded in the release PR; the
workflow itself stays fail-closed until the bucket variable is declared.
The native-store snapshot in the zip is a live file copy excluding LOCK
with no quiesce — it is **not** a proven consistent native restore
(only the D1 export/restore above is proven).

Off-device copy status: the private Drive folder "Lantern Keeper Backups"
(id `1WwCwSSzci1hD7pGZzTzln0X8TDyDZ_Iw`) exists, but `rclone listremotes`
is empty and no Drive mount exists on this host, so no upload path is
configured. Smallest route: owner runs one-time `rclone config` (Google
Drive OAuth, remote name `gdrive`), after which `-UploadDrive` uploads the
encrypted archive and verifies readback sha256 + decrypt. Until then the
F archive is the recovery location; nothing plaintext leaves the machine.

## 3. Migrations (additive, guarded — mirror of workflow step)

From `apps/lighting-worker` at $FINAL_SHA, apply
`crates/lighting-store-d1/migrations` in filename order with the workflow's
own classification (extract the step body from
`.github/workflows/lantern-cloud-deploy.yml` and run it; do not hand-roll):
0001 only when no schema marker exists (never downgrade), 0002/0003 only
while their columns are absent, 0004/0005 always; unknown/future markers
refuse before any mutation. Postcondition: `schema_version` equals the
value derived from the migrations in this commit (`hosted-3`), and
`source_alias` + `memory_item_source_scope` exist. (Local proof:
`scripts/test-known-schema-states.py`, `scripts/qualify-cloud-deploy-workflow.py`.)

## 4. Deploy with pinned rollback

1. Capture active traffic from **deployments** (never `versions list`):
   `wrangler deployments list --json` → latest `created_on`, exactly one
   `version_id` at `percentage` 100 required; split/unknown = stop.
   Observed baseline 2026-12-10: deployment
   `bf1868d3-a1d7-4f78-8dad-9a6c451e0071` serving
   `31f131ad-e596-4f08-9d79-704f1a7fa07f` @100% — re-read at deploy time;
   the captured value then is the pin. Record the pin outside the repo.
2. `wrangler deploy --config wrangler.jsonc` from `apps/lighting-worker`.
3. Run the workflow proof (step body from the workflow file, origin exact):
   initialize (version `0.3.0`), role-exact `tools/list`, seed/search/
   correct/replay, 409/400 no-write checks, no-match, typed
   forbidden/not_found, follow-up read.
4. On any failure: re-read deployments. If active == pin, traffic never
   moved (an upload alone is not traffic) — no rollback. If active moved,
   `wrangler rollback <pinned-version-id> --yes`, then re-read deployments
   and verify the pin is active at 100% before declaring recovery.
   Additive schema stays in place in all cases.

## 5. Real-client smoke (after deploy)

Per `docs/release-0.3.0.md`: named-doctrine exact title/alias top-1 with
byte-identical hydration (fixture `fixtures/recall-doctrine-001/`), Chat /
Pi / Muse / Pip discovery refresh + one entitled read/write each,
cross-scope typed `forbidden`, existing RW connections verified, legacy
flag still false. Record exact $FINAL_SHA, deployment/version ids, and
client results in the release PR. Lucy owns acceptance; agents do not
declare success.

## Stop conditions

Any of: backup/restore reconcile mismatch; unknown schema marker; split
active traffic; pin capture failure; proof step failure with traffic moved
and rollback verification failure; missing declared variables. In every
case: stop, preserve evidence (hashes, deployment ids, counts), and report
to Lucy. No credential changes, no new resources, no spend.
