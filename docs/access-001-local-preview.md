# ACCESS-001 §6 — local preview receipt (reversible, contract §9.4)

> **Superseded interface note (binding split, Lucy HOLD 2026-12-06):**
> this receipt documents the PRE-split run (15/15 at head `812793e`),
> kept as history. The current interface moves credential binding to the
> dedicated `lantern_access_bind_credential` (digest-only) and strips all
> credential/role fields from conversational `lantern_access_set`. The
> corrected head re-ran the preview at **19/19** — the current executed
> matrix is Part 1 of
> `docs/access-001-denial-regrant-test-plan.md`.

Status: **15/15 checks passed** on 2026-12-06. Local preview only: real
worker binary + real D1 engine (miniflare via `wrangler dev --local`),
zero production or staging contact, synthetic bearers in local
`.dev.vars` only (gitignored; raw values never printed or recorded).
No deploy, no cutover flag, no hosted migration.

Scope note: "no migration execution" is applied here to the
owner-authorised *hosted* migration; applying the checked-in DDL to
miniflare's ephemeral local state is schema setup required by the
approved lifecycle and touches nothing shared.

## Prerequisites (verified on this machine)

- `wrangler` 4.171.0 (resolves via npx), `worker-build.exe` in
  `C:\Users\Matmus\.cargo\bin`
- `apps/lighting-worker/wrangler.jsonc` carries the `LANTERN_DB` binding
- synthetic bearer digests (raw values live only under
  `apps/lighting-worker/.preview-secrets/`, gitignored):

  | role | principal | sha256 binding |
  |---|---|---|
  | legacy steward | preview-steward | `f10b3051b3da52e1de2e5848fa977363b8acfe4fdf8d79e9a302e7ae0aae03d8` |
  | legacy reader | preview-reader | `6e77c01f230358516d8472c4924c7bbb568134c1006d0c54fab0993c58e3e45e` |
  | managed agent | preview-agent | `e55aa0e2dc3961fdc2a5daeea7ce2fd19b27255c6bcd2eac676cb8c51468b5ff` |
  | enrollment | preview-enrollment | `3dccc2eb340a7257e26ccf3dd667362bc17c575a765ca0775b2f053577d3e5ec` |

## Exact commands

```powershell
# 1. local D1 schema (ephemeral miniflare state, .wrangler/ is gitignored)
cd apps\lighting-worker
foreach ($m in '0001_hosted_schema.sql','0002_hosted_remember.sql','0003_hosted_actor.sql','0004_access_grants.sql') {
  npx wrangler d1 execute lantern-keeper --local --file "..\..\crates\lighting-store-d1\migrations\$m"
}

# 2. build the real worker wasm
worker-build --release          # ~35s warm

# 3. serve locally (synthetic .dev.vars auto-loaded)
npx wrangler dev --local --port 8799

# 4. run the lifecycle driver (separate shell)
python bindings\python\examples\access001_preview.py `
  --endpoint http://127.0.0.1:8799/mcp `
  --secrets-dir apps\lighting-worker\.preview-secrets `
  --out apps\lighting-worker\.preview-secrets\transcript.json
```

## Observed results (verbatim driver output)

```
PASS  S1 legacy steward status via pre-cutover path (schema hosted-3) — http=200 schema=hosted-3
PASS  S2 steward sees all three access tools (11 total) — http=200 total=11 access=['lantern_access_get', 'lantern_access_list', 'lantern_access_set']
PASS  S3 access_set creates managed principal, revision 1, digest bound — http=200 revision=1 replayed=False
PASS  S4 replayed mutation returns original receipt (replayed=true, same id) — http=200 replayed=True same_id=True
PASS  S5 access_get readback: active, rev 1, grant r/w, digest bound — http=200 state=active grants=[{'can_read': 1, 'can_write': 1, 'scope_json': '{"project":"lantern"}'}]
PASS  S6 managed bearer authenticates (managed digest path, not secrets) — http=200
PASS  S6b managed bearer granted read on project scope — http=200 count=0
PASS  S7 revoke applies at revision 2 (identity preserved) — http=200 state=revoked revision=2
PASS  S8 revoked bearer denied with typed 401 (revocation is immediate) — http=401 typed=unauthenticated
PASS  S9 regrant applies at revision 3 without rebinding any credential — http=200 state=active revision=3
PASS  S9b same credential works again after regrant (no fresh token) — status_http=200 search_http=200
PASS  S10 non-steward sees no access tools in tools/list — http=200 leaked=[]
PASS  S10b non-steward access_get denied typed forbidden — http=200 isError=True typed=forbidden
PASS  S11 stale revision rejected with typed 409 revision_conflict — http=409 typed=revision_conflict
PASS  S12 same key + different payload rejected typed idempotency_conflict — http=409 typed=idempotency_conflict

15/15 checks passed
```

## What this proves / does not prove

Proves, on the real worker binary and real D1 engine: pre-cutover legacy
bootstrap → provider-enforced managed lifecycle (create, server-side
digest binding, byte-identical replay, live readback), immediate typed
401 on revoke, regrant under the SAME credential with no fresh token,
steward-only tool visibility and typed denial, and typed 409s for stale
revision and idempotency conflicts. No defects surfaced.

Does not prove: the hosted deployment (owner-gated), the one-time
migration/cutover (owner-gated), Muse's 401 (host-side client run, plus
the deployed worker predates this code), or the ChatGPT live journey
(matrix C, owner session).

## Evidence pointers

- driver: `bindings/python/examples/access001_preview.py` (committed)
- parity dry-run generator: `crates/lighting-store-d1/examples/access_parity_dryrun.rs`
  with sample fixture `fixtures/access001/parity-sample-credentials.json`
- full HTTP transcript: local-only at
  `apps/lighting-worker/.preview-secrets/transcript.json` (contains
  responses only; no raw bearer material)
- native proofs: `crates/lighting-store-d1/tests/access_grants.rs`,
  `crates/lantern-mcp-core/tests/access_admin.rs`
