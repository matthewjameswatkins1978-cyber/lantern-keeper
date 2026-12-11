# Lantern Keeper 0.3.0 workshop release manifest

Status: **prepared, not deployed**. Lucy owns final acceptance and deployment.
Matthew's direction: 0.3.0 installed and running in the workshop tonight
(2026-12-10). This manifest binds the release to exact revisions, the
hosted/native feature matrix, the #36 acceptance fixture, the real-client
smoke plan, deployment prerequisites by name, and the one precise blocker
(no declared durable backup destination). No production mutation is made by
preparing this manifest.

## Revisions

| Component | Revision | State |
|---|---|---|
| Final master (this branch rebased onto it) | `0f07c193947427771439330b6a65269092a24bc1` | merged |
| LK-14 adaptive lesson predicate (#46) | `663d198` in master, plus #49 cleanup `419ddaf` | merged |
| EW6 trusted scoped soft memory (#47) | merged as `87598fe` | merged |
| Cloud deploy workflow hardening (#48) | merged as `0f07c193947427771439330b6a65269092a24bc1`, CI fully green at head `79a9dc5` | merged |
| Adaptive applicability compiler wiring (PR-B, #51) | merged: pending (candidate head `9bc0977` on base `06ca2e6`, hosted CI fully green on both runs; verified on the release master: workspace check + fmt/clippy clean, focused suites green incl. ew6_retired_disclosure) | OPEN — include in 0.3.0 only if Lucy merges it before deployment (fill squash-merge SHA here at merge); see limitation below |
| This manifest + version bump | this branch | prepared |

The deployable release SHA is the merge commit of this PR onto
`0f07c193947427771439330b6a65269092a24bc1`; record that merge SHA here at
merge time and deploy from it. The preceding sentence (kept for history):
manifest rebased onto it. Do not deploy from this preparation branch head
until that rebase is recorded here.

## What changed since 0.2.1

- **LK-14 adaptive lessons (#46, merged):** structured, evidence-linked lesson
  applicability predicate in `lighting-core` (typed verdicts, observed-failure
  gate, evidence-link requirement, bounded metadata). It is a pure predicate:
  it gates nothing in production until compiler wiring (DeepSeek PR-B #51,
  pending merge: fixes a dead path where `lesson_applicability` was accepted
  by the DTO but never attached by `remember_soft`; the compile boundary
  verifies the outcome-evidence handle, including rejecting self-citation.
  #51 repair also requires an actual outcome record for verified lesson
  evidence (claim / Active non-stale belief / non-lesson memory item),
  refuses citing another lesson as indirect self-attestation, refuses a
  declared attribution that does not match the record's own attribution,
  and labels `source`/`episode` handles as reference resolution rather
  than a verified outcome. `LessonOfferDecision` gained `included`:
  `offered` is eligibility, `included` is final selection, so a
  budget-dropped lesson is disclosed rather than claimed.
  `retired_records` is now end-to-end tested (`ew6_retired_disclosure.rs`:
  retired value verbatim, non-active state, `retired_at`, the 512-char
  bound and explicit truncation flag). Remaining limitation stated in #51:
  the source/episode provenance-refusal branch has no end-to-end test
  (it needs a record citing a stored source/episode); scope is
  superseded beliefs only.)
- **Cloud deploy pipeline (#48, merged):** migrations before deploy with a
  never-downgrade 0001 guard and known-schema-state rejection; durable
  backup gate before remote migration; deployments-list active-traffic
  pinning with compare-before-restore rollback and post-rollback
  verification; derived (not hard-coded) tools/list and schema_version
  expectations; exact proof-origin binding.
- **EW6 scoped soft memory (#47, merged `87598fe`):** explicit scope
  binding and bounded scoped reads on the native path; trusted binding is
  DeepSeek's lane, not re-implemented here.

## Version bump

Following the 0.2.1 precedent, the deployable surfaces bump to `0.3.0`:
`crates/lantern-mcp-core` (whose package version is the MCP
`serverInfo.version` the deploy smoke checks) and `apps/lighting-worker`.
Other workspace crates keep their existing versions.

## Hosted/native feature matrix

| Capability | Native (lighting-service / SurrealDB) | Hosted (Worker / D1) |
|---|---|---|
| MCP tool catalogue (13 tools) | served by native transports from the same `lantern-mcp-core` catalogue | same catalogue; non-steward principals see 9 (`lantern_access_*` removed) |
| `lantern_access_*` management | not on the native catalogue path | steward-only; D1 access store (ACCESS-001) |
| Scoped soft-memory reads (EW6) | service/store scoped path (#47, merged) | scope_hash-qualified D1 queries; deploy-proof scope `{project: deploy-proof}` locally proven |
| Adaptive lesson applicability | pure `lighting-core` predicate (#46); compiler wiring is PR-B, not yet live anywhere | no hosted wiring |
| Named-document recall (#36) | native title/alias handling in service recall | hosted search is the #36 defect site; fixture below is the acceptance gate |
| Backup / restore | operator-held local SurrealKV files | D1 export gate in workflow (see blocker); restore = SQL import rehearsed locally |

## #36 acceptance fixture and real-client smoke plan

Fixture: `fixtures/recall-doctrine-001/acceptance-v1.json` (merged with #46).
It is prepared acceptance, **not executed acceptance**: it defines the seeded
corpus (canonical doctrine + superseded version + 140 distractors + wrong-scope
namesake) and exact expectations (top-1 by exact title/alias, byte-identical
hydration by source id, ambiguity disclosure, topical/no-match/wrong-scope
controls, preview bounds and coverage disclosure).

Real-client smoke plan (run by Lucy at deployment, in order):

1. Deploy via the repaired workflow (declared target variables set; backup
   gate green — see blocker below).
2. `initialize` → server name/version `0.3.0`; `tools/list` matches the
   role-specific catalogue exactly (9 non-steward / 12 steward).
3. Synthetic proof (workflow steps 1–14): seed, search, keyed correction,
   fresh-session read-back, idempotent replay, 409/400 refusals with no
   writes, no-match, typed forbidden/not_found.
4. Named-doctrine check: query `Matthew Way` in scope `lantern` at the
   production revision; canonical source first, exact hydration by id;
   repeat with alias `Agent Engineering Plugin`; wrong-scope and no-match
   controls from the fixture. Record candidates/returned/truncated and
   latency against the #36 baseline (124 candidates, canonical absent).
5. Client discovery refresh in Chat, Pi, Muse, Pip where available:
   each approved client re-lists tools and completes one read and one write
   in its entitled scope; cross-scope read must return typed `forbidden`.
6. Confirm currently working RW connections still work (Lucy RW, Muse
   Personal writer) and the legacy cutover flag remains **false** — do not
   re-enable it for this release.

## Deployment prerequisites (checked by name, read-only, 2026-12-10)

Repository **secrets by name** (values never inspected): `CLOUDFLARE_ACCOUNT_ID`,
`CLOUDFLARE_API_TOKEN`, `LANTERN_MCP_DEPLOY_TOKEN`, `LANTERN_WORKER_URL` — all present.

Repository **variables**: none declared yet. The repaired workflow fails
closed until an operator declares, by exact name:

- `LANTERN_DEPLOY_EXPECTED_WORKER` (= `lantern-keeper-mcp` per `wrangler.jsonc`)
- `LANTERN_DEPLOY_EXPECTED_DATABASE_ID` (= the `wrangler.jsonc` database id)
- `LANTERN_DEPLOY_EXPECTED_WORKER_URL` (= exact `LANTERN_WORKER_URL` value)
- `LANTERN_DEPLOY_BACKUP_R2_BUCKET` (see blocker)

Live read-only baseline (wrangler, this host): latest deployment
`bf1868d3-a1d7-4f78-8dad-9a6c451e0071` (2026-12-06) serving version
`31f131ad-e596-4f08-9d79-704f1a7fa07f` at 100% (single active version, no
split). This supersedes the v15 rollback baseline written in
`docs/release-0.2.1.md` — the workflow captures the live prior deployment at
deploy time regardless; do not blindly roll back to v15.

## Backup route update (2026-12-10 evening, LK-REL-030 owner update)

The existing owner-controlled F archive is practical tonight and proven:
fresh authenticated D1 export (29,459,567 bytes, sha256
`ea7081ec8876094cfa68ebabba53f3011b1c9432ab5e828d367116559e021f96`) in
`F:\Matthew Logic Archive\Lantern Keeper\2026-12-10\` with sha256 sidecar;
disposable restore reconciled exactly (counts + hosted-3); AES-256
encrypted copy decrypts to the identical sha256 and re-imports to the
same counts. `scripts/lantern-backup.ps1` automates this (daily +
pre-upgrade, no daemon). Off-device upload to the existing private
Drive folder "Lantern Keeper Backups" remains blocked only on transport:
no rclone remote is configured and no Drive mount exists on this host
(smallest route: owner one-time `rclone config`, remote `gdrive`).
The workflow gate stays fail-closed until the bucket variable is
declared; the manual route in `docs/release-0.3.0-runbook.md` uses the
F archive as the owner-authorized recovery location.

## Owner-authorized backup gate (precise, supersedes any looser reading above)

The GitHub workflow gate is unchanged and fail-closed: without
`LANTERN_DEPLOY_BACKUP_R2_BUCKET` declared (private bucket), the workflow
refuses before migration. The F archive does **not** satisfy that
workflow gate and is **not** off-device durable. For a manual
deployment tonight, the F archive (owner-controlled, restore-proven) may
serve as the recovery location **only** if Lucy explicitly accepts it
as the recovery gate for that manual run in the release PR; absent that
explicit acceptance, do not deploy. Off-device durability (Sol-owned
Drive transport) remains unmet until configured.

## Blocker: no declared durable backup destination

The account's only R2 bucket visible read-only is `bunny-deluxe-assets`
(unrelated asset bucket, not an approved private backup destination). No
lantern backup bucket exists in config or variables. The repaired workflow
therefore (correctly) refuses to migrate until an operator declares a
destination. Smallest existing-resource route, with no new infrastructure or
spend by agents:

- **Operator route (Lucy/Matthew):** designate an existing private,
  operator-owned bucket (or approve a dedicated prefix in a bucket they
  control for this purpose) and declare `LANTERN_DEPLOY_BACKUP_R2_BUCKET`.
  The workflow then exports, uploads, and read-back-verifies (sha256)
  before migrating. Byte readback is a durability check, not a full
  restore proof; full restore evidence remains the local fresh-database
  import + reconcile rehearsal.
- If no existing bucket can be approved, the precise blocker is: no safe
  durable backup destination is declared — deployment must wait for that
  one operator decision. Installing tonight does not require new cloud
  resources beyond that declaration if an existing bucket is approved.

Auth/proof capability today is intact by name (deploy secrets present,
legacy connections untouched, cutover flag false). Nothing in this
preparation reads secrets, changes credentials, or mutates production.
