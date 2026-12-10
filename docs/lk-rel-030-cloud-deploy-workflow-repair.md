# LK-REL-030 — cloud deploy workflow repair (issue #45 defects)

Status: repaired in one small PR; qualified against a **local disposable D1
engine only**. No deploy, no live migration, no credential change, no
production write and no spending happened.

File under repair: `.github/workflows/lantern-cloud-deploy.yml`.

## The five defects and what changed

| #45 defect | Evidence before | Repair |
| --- | --- | --- |
| Deploy ran before migration `0005` | There was **no migration step at all**; `wrangler deploy` was the first Cloudflare-touching write, then the proof ran. `0005_source_alias.sql` states the ordering as load-bearing: a worker build that probes `source_alias` fails closed against a pre-0005 schema. | New `Apply D1 migrations before deploying` step, ordered before `Deploy worker`, applying `crates/lighting-store-d1/migrations` in file order. |
| `tools/list` length hard-coded to 8 | The worker returns `tool_catalog()` minus `lantern_access_*` for a non-steward principal: 13 catalogue tools − 4 access tools = **9**. The deploy-proof credential is not a steward, so the assertion could never pass. | The step now derives the expected non-steward set from `crates/lantern-mcp-core/src/lib.rs` and requires set equality with the live `tools/list`, printing the diff when they differ. |
| Reconciliation expected `hosted-2` | `schema_meta.schema_version` is `hosted-3` (written by `0004_access_grants.sql`); `0005` is additive and does not bump it. | The expected value is derived from the last migration file, so it cannot drift from the schema the workflow just applied. |
| Wrangler config targets production, not a verified staging target | `wrangler.jsonc` carries the production worker name and the production `database_id`; the job deployed whatever that file said, with no declaration of intent. There is still no verified staging Worker/D1 in this account. | New `Assert deploy target identity` step: repository variables `LANTERN_DEPLOY_EXPECTED_WORKER` and `LANTERN_DEPLOY_EXPECTED_DATABASE_ID` must be declared **and** match `wrangler.jsonc`, otherwise the job refuses before building. A staging lane now needs an explicit target rather than an assumption. |
| A post-deploy failure did not roll back traffic | The synthetic proof and reconcile steps could fail while traffic stayed on the new build; nothing restored the previous deployment. | New final step `Roll back worker traffic if the deploy or proof failed` (`if: failure()`), which runs `wrangler rollback` and fails loudly if the rollback itself fails. The deploy step drops a marker in `$RUNNER_TEMP` so a failure before deploy does not attempt a rollback. |

### Migration idempotency

`0002` and `0003` use `ALTER TABLE ... ADD COLUMN`, which SQLite cannot make
idempotent, so replaying every file on every run would fail a rerun. The step
therefore classifies each file explicitly:

- `0001`, `0004`, `0005` — fully idempotent (`CREATE ... IF NOT EXISTS`,
  `INSERT OR REPLACE`): always applied.
- `0002`, `0003` — applied only while `memory_item.source_id` / `memory_item.actor`
  is genuinely absent (`pragma_table_info`).
- **anything else — the step fails** (`migration <name> has no idempotency
  classification`), so a new migration cannot slip into an unattended deploy
  without someone deciding how it replays.

### Rollback direction

Rollback is the reverse of the deploy order: the worker goes back first, and the
additive migration objects stay in place. `0005_source_alias.sql` says the same
thing for the manual path ("NEVER drop them before the worker rollback").
`wrangler rollback` restores the previous Worker version; it does not undo DDL,
which is why the migrations are additive only.

## Local qualification (no deploy)

Environment: Windows host, `wrangler@4.168.0` via `npx`, WSL `bash`/`jq`/`sqlite3`,
disposable local D1 state under a temporary persist directory.

1. The **exact** `Apply D1 migrations before deploying` step body was extracted
   from the workflow (`python` + PyYAML) and run unmodified through bash, with a
   shim that substitutes only the transport: `--remote` becomes wrangler's
   `--local --persist-to <temp>`. Same script text, same `jq`, same SQL, real D1
   engine (miniflare) instead of the hosted account.

   Run 1 — fresh database:

   ```
   migrations applied this run: 5 (the rest were already present)
   RUN1_EXIT=0
   ```

   Run 2 — replay against the same database:

   ```
   skip 0002_hosted_remember.sql (memory_item.source_id already present)
   skip 0003_hosted_actor.sql (memory_item.actor already present)
   migrations applied this run: 3 (the rest were already present)
   RUN2_EXIT=0
   ```

   Replay is clean: no `duplicate column name` error, and the idempotent files
   re-apply harmlessly.

2. Resulting local D1 state:

   ```
   schema_version|hosted-3
   index|memory_item_source_scope
   table|access_principal
   table|remember_idempotency
   table|source_alias
   memory_item columns: source_id, actor
   ```

   That is exactly the schema the repaired reconcile step expects: `hosted-3`,
   `source_alias` and its index present.

3. `python scripts/qualify-cloud-deploy-workflow.py` (committed, rerunnable):

   ```
   derived schema_version: 'hosted-3'
   catalogue names greppable from lantern-mcp-core: 13
   expected non-steward tools: 9
   expected non-steward set: ["lantern_context", "lantern_correct", "lantern_get_section",
     "lantern_get_source", "lantern_list_notes", "lantern_remember", "lantern_search",
     "lantern_status", "lantern_why"]

   QUALIFY: PASS — the workflow derives schema_version and the non-steward catalogue from this commit
   ```

   The script also asserts the workflow contains the derivations (not literals),
   that the catalogue grep finds no name outside `tool_catalog()`, and that the
   migration step still guards `0002`/`0003`.

The workflow file parses as YAML and its step order is now:

```
0 checkout
1 validate credentials before build
2 rust toolchain (wasm32)
3 install pinned toolchain
4 tag toolchain with revision
5 verify worker entry path
6 assert deploy target identity      <- new
7 apply D1 migrations before deploy  <- new, before the first write to Cloudflare
8 deploy worker                      <- writes the marker the rollback reads
9 MCP health/version/synthetic proof
10 D1-direct reconcile probe
11 rollback traffic on failure       <- new, last, if: failure()
```

## Independent local qualification addendum (LK-REL-030-A, Ember)

Disposable local Worker/D1 only (wrangler 4.168.0 dev --local, fresh persist dir, jobs=4; no deploy, no remote calls, no credentials beyond a locally generated deploy-proof secret in gitignored .dev.vars):

- Target identity: wrangler.jsonc declares worker `lantern-keeper-mcp`, database `lantern-keeper` (`10d518bf-…`); the Assert step now also binds `LANTERN_WORKER_URL` to `https://<declared-worker>.…` and refuses otherwise.
- Migration replay (fresh local D1): 0001-0005 apply cleanly; marker `hosted-3`, `source_alias` + `memory_item_source_scope` present.
- MCP proof mirroring the workflow steps 1-14 against localhost: initialize (name/version 0.2.1), tools/list == exact 9-tool non-steward set (no lantern_access_*), seed belief, search, keyed correction with receipt, fresh-session read-back, idempotent replay (same receipt), stale revision -> 409, invalid envelope -> 400, canary state unchanged after refusals (value/revision/key/receipt counts identical), no-match count==0, wrong-scope get_source -> 200 typed `forbidden`, in-scope unknown id -> 200 typed `not_found`. All PASS. Extra observed case: wrong-scope search returns 200 isError typed `forbidden` (no rows), i.e. scope isolation holds.
- Backup/restore: local D1 sqlite dump imported into a fresh persist dir reproduced schema_version, belief/revision/receipt counts, canary value, and the alias index exactly. (wrangler 4.168 `d1 export` accepts no custom --persist-to locally, so the rehearsal used the underlying local sqlite dump; the workflow gate uses remote export, whose restore path is the same SQL import.)
- Rollback fakes (`scripts/test-deploy-rollback-fakes.py`, committed): post-change traffic restores the pinned prior version; unchanged traffic is a no-op (no rollback call); missing pin is a no-op. Live `wrangler rollback` remains unverified (needs a real prior deployment) — structural + fake evidence only.
- Migration interruption/retry: unguarded 0001 replay on a hosted-3 copy reproduced the downgrade (hosted-3 -> hosted-1); the guarded step skips 0001 whenever a schema marker exists, and a fresh DB interrupted after 0001 retries through 0002-0005 ending at hosted-3 with no duplicate-column errors. Non-numeric pragma/probe results fail closed.

### Native/hosted feature matrix (evidence-bound, not feature claims)

| Capability | Native (lighting-service/Surreal) | Hosted (Worker/D1) | Evidence |
|---|---|---|---|
| MCP tool catalogue (13) | same lantern-mcp-core catalogue served by the native transport | same catalogue; non-steward principals see 9 (access tools removed) | qualify script derivation + local tools/list exact-set PASS |
| lantern_access_* management | not in native catalogue path | steward-only, D1 access store | catalogue grep; deploy-proof principal is non-steward by construction |
| Scoped soft-memory reads (EW6 #47) | service/store scoped path (in PR #47, pending integration) | scope_hash-qualified D1 queries; deploy-proof scope {project: deploy-proof} | local proof: wrong-scope search typed forbidden; #47 still OPEN, not merged |
| Adaptive lesson applicability (#46) | pure lighting-core predicate only, NOT wired into either compile path yet | same — no hosted wiring | PR-B (DeepSeek) owns compiler wiring; predicate gates nothing in production today |
| Named-document recall (#36) | native title/alias lane exists in service recall | hosted search is the #36 defect site | fixtures/recall-doctrine-001/acceptance-v1.json (unexecuted acceptance) |
| Backup/restore | local SurrealKV files (operator-held) | D1 export (workflow gate added); restore = SQL import rehearsed locally | local dump/import equality above |

## LK-REL-030-B addendum (Lucy second HOLD; final fix: exact-line known-state membership)

- Known-state membership now uses exact-line matching (`grep -Fxq` over the newline-separated derived set); the prior space-padded case pattern could miss interior states. `scripts/test-known-schema-states.py` executes the extracted workflow shell for hosted-1/2/3 (allowed) and hosted-9/trailing-space/case variants (refused): PASS. Replaying 0004+0005 twice on a disposable hosted-3 copy leaves the marker at hosted-3 (no regression).
- Backup destination contract: the R2 bucket must be operator-approved and private (operator-owned, not publicly accessible); the workflow provisions nothing and spends nothing, and fails closed until `LANTERN_DEPLOY_BACKUP_R2_BUCKET` is declared. Byte readback (sha256 round-trip) is a durability check, not a full restore proof; full restore evidence is the local fresh-database import + reconcile recorded above.

## LK-REL-030-B addendum (Lucy second HOLD)

- Active traffic is read from `wrangler deployments list --json` (latest deployment by created_on; exactly one version at 100% required, split/unknown fails closed), never from `versions list` (uploads are not traffic). Deploy pins the active version before deploying and refuses without one; rollback compares live active traffic to the pin (unchanged = no-op even when a new version was merely uploaded), restores only the pinned version, then re-reads deployments and verifies the pin is active at 100%. Fake-wrangler harness (`scripts/test-deploy-rollback-fakes.py`) covers post-change restore+verify, upload-only no-op, no-marker no-op, and split-traffic refusal: PASS.
- Backup durability: the pre-migration export now must be uploaded to the operator-declared private R2 bucket (`LANTERN_DEPLOY_BACKUP_R2_BUCKET`) and read back with sha256 equality before any mutation; RUNNER_TEMP is staging only and the backup is never a workflow artifact. Undeclared bucket = fail closed (documented operator follow-up).
- Proof origin is bound by exact equality to declared `LANTERN_DEPLOY_EXPECTED_WORKER_URL` (no prefix matching).
- Known schema states only: the migration step derives known markers from the checked-in migrations (hosted-1/2/3) and refuses any other/future marker before mutating (proven locally with marker hosted-9 on a disposable copy). Probe failures are captured outside condition contexts with explicit fail-closed handling (no swallowed conditional failures).

## What this does NOT prove

- **Nothing was deployed.** The proof steps (health, search, correction, replay,
  typed refusals, reconcile) have not run against a hosted Worker in this change.
  They remain the release acceptance evidence, and they now run after the
  migration step rather than before it.
- The rollback step is exercised only structurally (order, marker, failure
  gating). `wrangler rollback` against a real deployment is unverified here, and
  it also requires a previous deployment to exist.
- The `LANTERN_DEPLOY_EXPECTED_WORKER` / `LANTERN_DEPLOY_EXPECTED_DATABASE_ID`
  repository variables do not exist yet. Until an operator declares them, the
  deploy job refuses — which is the intended fail-closed behaviour, not a
  regression.
- No verified staging Worker/D1 exists in this account, so "deploy to staging,
  then production" is still an operator decision. The workflow can no longer
  silently treat the production target as staging.

## Operator follow-up (needs account authority, not this PR)

1. Declare `LANTERN_DEPLOY_EXPECTED_WORKER` and `LANTERN_DEPLOY_EXPECTED_DATABASE_ID`
   for the target being deployed (production today).
2. Decide whether a distinct staging Worker/D1 is provisioned before the next
   release; if it is, its own `wrangler` config and variable values are the
   declared target for staging runs.
3. The three `episode_api_integration` tests still need a live SurrealDB 4.0.1
   server (the local install is 3.3.0), unrelated to this workflow.
