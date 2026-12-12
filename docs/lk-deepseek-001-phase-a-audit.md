# LK-DEEPSEEK-001 — Phase A system truth audit (in progress)

Mission: LK-ACCELERATION-001, Agent 1 (DeepSeek lane: infrastructure, consolidation, operational reliability).

Status: **draft**. Facts below are verified against the working revision (audit children cite path:line). Nothing here is a release claim.

- Revision audited: `lk/pairing-provider-002` @ `4a6bb91619ab53a05f40e55cff54a7625fa847ec` (verified ancestor of `origin/master`). §1–§7 describe truth at that revision; **§8 records the verified delta to `origin/master` @ `9ec43a0`**, which this branch is rebased onto (work continues from master).
- Audit lane worktree: `D:\Projects\lantern-ds-infra` on `lk/deepseek-infra-001` (base `9ec43a0`, audit content from `4a6bb91`).
- Toolchain pins verified at this revision: `surrealdb = "=4.0.1"` with features `kv-surrealkv` + `protocol-ws` (`Cargo.toml:31`); Rust 1.98.1 / Edition 2024 per `rust-toolchain.toml`.

## 1. Canonical memory contract

The single semantic authority is `lighting-core` (no I/O by design, `crates/lighting-core/src/lib.rs:1-8`):

- `EpistemicRepository` trait (`crates/lighting-core/src/epistemic.rs:695`) — ~35 async operations: claim/belief storage and lookup, scoped belief reads, correction idempotency, stale marking, (guarded) belief transitions, correction batches, dedupe-key claim lookup, belief revisions, context packs, memory items + search, traces, proposals, relations, predicate/dimension definitions.
- Reconciliation engine: `reconcile_claim`, `propagate_stale_beliefs`, scope normalisation/overlap — pure functions in `epistemic.rs`, covered by in-crate unit tests (`epistemic.rs:1128-1400`).
- Additive bounded hosted seam (LK-HOST-001 v1.1, `crates/lighting-core/src/bounded.rs:1-20`): keyset cursor paging with hard page limit (MAX_PAGE_LIMIT=128), one all-or-nothing idempotent transition with expected-revision precondition and principal/scope/payload-hash key binding, typed nonacceptance (`BoundedError`), bounded dependency traversal (depth 2, fanout 64). Nothing writes on a read path.
- Authority layer: `authority.rs` (grants, revocations, scoped checks), `receipt.rs` (execution receipts with hash chaining), `write_envelope.rs` (versioned write envelope, `WRITE_ENVELOPE_VERSION = "lantern-keeper-write-envelope-v1"`, `write_envelope.rs:33`).

## 2. Deployment topologies present in the tree

- **A. Embedded SurrealKV** — normal local path via `lighting-store-surreal`. The embedded/remote switch is **runtime env config, not a cargo feature**: `LIGHTING_STORAGE` = `embedded-surrealkv` (default) | `remote-surreal` (`ss/src/config.rs:4-6,51-59,77-81`); single switch point `SurrealStore::connect` (`ss/src/connection.rs:62-71`) via `surrealdb::engine::any::Any` — all repositories are engine-agnostic across both lanes.
- **B. Standalone SurrealDB on same host** — fully scripted at this revision: `scripts/start-surreal.ps1` starts SurrealDB 4.0.1 (`--bind 127.0.0.1:8000`, `surrealkv:$DataDir` backend, version-gated, readiness-probed via `surreal is-ready`, PID file `.lighting-runtime/surrealdb.json`); `stop-surreal.ps1`, `check-surreal.ps1` exist. Remote URL default `ws://127.0.0.1:8000` (`ss/src/config.rs:5`); **remote durability is unconfigured** (`ss/src/connection.rs:64`).
- **C. Hosted Worker + D1** — `apps/lighting-worker` + `crates/lighting-store-d1`. Implements a narrow keyed-write seam (remember + correction) and scoped reads only — see §6.1.

## 3. Migration dataset (Phase C source truth)

- `D:\Projects\lantern-keeper\$out\d1-export.sql` (untracked, generated — keep out of Git): 28.09 MB, dated 2026-12-10. Hosted D1 schema, 15 tables:
  - content: `source` (902), `memory_item` (902), `epistemic_claim` (1047), `belief` (4), `belief_revision` (6), `episode` (179), `trace`
  - durability: `mutation_receipt` (151), `remember_idempotency` (338), `correction_idempotency` (4), `schema_meta` (1)
  - access plane: `access_principal` (6), `access_credential` (7), `access_grant` (10), `access_idempotency`
- Verified: **no code in the repository reads a D1 export** (repo-wide grep). Existing D1 tooling is write-direction only: `lighting-cli` `hosted-seed-sql` builds D1 seed SQL *from* a Lantern logical export (LK-CUTOVER-001 C3-IMPORT, `crates/lighting-cli/src/lib.rs:360-365`).
- Prior cutover engineering to reuse (branches `cutover/*`): C1 D1 keyed write seam with atomic write path, C2 hosted MCP worker (adopted), LK-CUTOVER-003 write-freeze + high-water mark method, C3-IMPORT three-way reconcile, C3-RELATIONS lossless relations/history mapping with `--strict` gate, C4 CI deploy with synthetic MCP proof.

## 4. Phase C migration pipeline (design, pending implementation)

1. New deterministic reader: D1 export SQL → Lantern logical export (manifest.json + ndjson, per `docs/recovery.md`). Must preserve stable identities, provenance, revisions, supersession/stale state, scopes, idempotency receipts, and the access plane. TIMESTAMP NORMALISATION AND NULL/MISSING HANDLING TO BE SPECIFIED against actual D1 rows.
2. `lighting restore` (`apps/lighting/src/main.rs:271`) into the configured store — the same command targets embedded SurrealKV or remote SurrealDB.
3. Independent semantic verification: resolved knowledge, historical retrieval, scope enforcement, client behaviour across stores. The existing parity harness (`crates/parity-harness`) proves reconcile-decision parity (native vs WASM, one fixture) — it does NOT provide store-to-store parity. A cross-store semantic parity harness is a Phase C deliverable.
4. **Exporter gap discovered (must close)**: the native logical export omits `correction_idempotency`, `bounded_receipt`, `bounded_cas`, `bridge_intent`, `__lighting_schema` entirely (`export.rs:105-141,169`) and `context_pack` is exported but refused at restore — the mission requires idempotency receipts to survive migration, so Phase C needs the reader to carry them AND the exporter/restore allow-list fixed.

## 5. Open PR / release state (verified 2026-12-12 via gh)

- #51 EW6/LK-15 PR-B lesson compile boundary: OPEN, mergeable, CI green — awaiting Lucy's acceptance (not ours to merge).
- #52 LK-BACKUP-001 encrypted Drive backup verification: OPEN, mergeable, CI green; SHA-256-verified upload/download round-trip evidence recorded in PR body — awaiting Lucy.
- #23 competing-hypothesis v0.1 (`exp/inquiry-lite`): OPEN, CONFLICTING, draft; review found acceptance gaps; stale since 2026-10.
- #54 docs fix for 0.3.0 manifest note: OPEN.
- 0.3.0 release line lives on `lk/rel-030-*` branches (merged PRs #50/#48/#53 + one-off owner-approved release commit 4b7bd4f); `docs/release-0.3.0.md` does NOT exist at 4a6bb91 (mission brief drift; `docs/release-0.2.1.md` is the latest release doc here).

## 6. Capability matrix

### 6.1 Hosted lane (lighting-store-d1 + lighting-worker) — audited

The D1 crate is pure SQL construction — it implements **none of the 8 core repository traits**; the worker executes statements (`lighting-store-d1/src/lib.rs:1-25`, `apps/lighting-worker/src/lib.rs:922-942`).

Implemented (hosted seam only):
- Keyed correction write (revision guard + projection advance + receipts) and ordinary remember write (source + note + receipts) (`lib.rs:168-234,389-447` → `worker lib.rs:689-868`).
- Reads: scoped belief candidates, belief search ± window, belief detail, revision lineage, idempotency lookups, note list/search, exact source bytes (`lib.rs:251-572`); status reads `schema_meta` only (`worker lib.rs:34,267-273`).

NOT implemented in hosted lane (native Surreal lane implements all 8 traits — `lighting-store-surreal/src/{epistemic_store.rs:198, memory_store.rs:281, bounded_store.rs:241, ledger_store.rs:41, memory_path_store.rs:70, bridge_intent_store.rs:54, source_store.rs:78, envelope_native.rs:80}`):
- `EpistemicRepository` (33 methods) — hosted has **no claim/episode/trace write at all** (`remember` provably writes none, `tests/remember_m1.rs:315-325`).
- `MemoryRepository`, `BoundedEpistemicRepository`, `LedgerEventRepository`, `MemoryPathRepository`, `BridgeIntentRepository`, `SourceRepository` (standalone), `NativeWriteEnvelope`.

Auth/identity: Worker auth is **secret-based and stateless-capable at 4a6bb91** — bearer extraction + SHA-256 match against env secrets (`LANTERN_MCP_CREDENTIALS/PROJECT/ENROLLMENT/DEPLOY_PROOF`, `worker lib.rs:35-40,155-196`); only D1 reads are `schema_meta` status and replay/idempotency lookups. The `access_principal/credential/grant` tables seen in the production D1 export belong to the newer pairing/identity control plane (branch work 3997e82), not to the current worker auth path — **see §8 for the master delta, where the access plane lands in the hosted schema**.

Idempotency/transactions: composite key `principal|scope|caller_key` (`lib.rs:242-244`); one logical transition = one D1 `batch()` = one transaction with full rollback (`lib.rs:9-15`); CAS enforced by `UNIQUE(belief_id, from_updated_at)` + `belief_cas_expected` trigger (`0001_hosted_schema.sql:118-146`); no retry loop anywhere — conflicts resolve via one-shot replay re-lookup returning the winner's receipt (`worker lib.rs:746-758,853-866`); payload-hash mismatch → typed `IdempotencyConflict` (`worker lib.rs:871-879`). Honest boundary: "not D1-proven until the deployed lane runs it" (`lib.rs:21-25`).

Scope enforcement is two-layer: `authorize()` before any D1 call, then `scope_hash = ?` in every WHERE (`worker lib.rs:265-535`); empty pattern → `WHERE 0`, never unscoped (`tests/recall_lanes.rs:172-180`); wrong-scope identical text never leaks — "exact scope is the partition, not a post-filter" (`tests/recall_matrix.rs:285-289`).

Known hosted divergences (test-evidenced):
- Hosted baseline recall **cannot recall ordinary notes** — belief lane only (`tests/recall_matrix.rs:1-7,247-257`); fetch-gate `LIKE %token%` recorded as parity with old native scorer, and the worker itself reports ranking as "not native compile_select parity" (`worker lib.rs:344,447`).
- GAP-1/2/3 in `tests/hosted_correction_proof.rs:17-29`: search-stale suppression; replay receipts must carry `scope_hash`; `current_value` column must move with token/payload. Live-found divergence recorded in `tests/atomic_semantics.rs:183-185` (projection moved token/payload but left `current_value` stale, "so `why` contradicted itself").
- Contention tests serialise on one connection — "not true concurrency" (`tests/atomic_semantics.rs:5-8,202`); shared workshop scope spans principals — principal is not the read/write partition key (`tests/atomic_semantics.rs:371-399`).
- Hosted `source` has no scope column; the `memory_item` join confines exact-byte reads; wrong-owner ≡ unknown id at the seam (`tests/source_owner_isolation.rs:46-47,128-189`).
- Schema drift: hosted `memory_item` carries `scope_hash`/`archived`; native `MemoryItem` does not (`0001_hosted_schema.sql:155-157`).

### 6.2 Surreal store lane (lighting-store-surreal) — audited

All 8 core repository traits implemented (`epistemic_store.rs:198` with all 34 methods, `memory_store.rs:281`, `bounded_store.rs:241`, `memory_path_store.rs:70`, `ledger_store.rs:41`, `bridge_intent_store.rs:54`, `source_store.rs:78`, `envelope_native.rs:80`). `AuthorityRepository` and `SurrealReceiptRepository` are crate-local (no core trait exists, `authority_store.rs:174`, `receipt_store.rs:53-170`).

Query plans (exact, for Phase B qualification):
- BM25 full-text exists for memory (`DEFINE ANALYZER lantern_ws` + `memory_fts` on `searchable`, `memory_store.rs:589-592`, consumed by ranked lane 3 `memory_store.rs:240-270`).
- **No index on any sort key** (`created_at`, `updated_at`, `issued_at`, `salience`, …) — every `ORDER BY` read is a scan.
- Full-table scans: all claims/beliefs/relations/registry defs/proposals (with `OR payload CONTAINS`), authority grants/revocations, ledger without source filter, receipts (`SELECT *` + `count() GROUP ALL`), bridge intents, sources by kind+title, memory base `WHERE 1 = 1`, memory_item, export/restore dumps (`epistemic_store.rs:235,288,690,754,852,977`; `authority_store.rs:86,102`; `ledger_store.rs:136`; `receipt_store.rs:90,151`; `memory_store.rs:131,379`; `export.rs:354,515`).
- `search_memory_items` emits `LIMIT` only when `limit > 0` → **0 = unbounded scan** and phrase search uses `content CONTAINS`, bypassing BM25 (`epistemic_store.rs:690-706,694`).
- `LIMIT 50` hard caps on link listings may silently truncate (`memory_path_store.rs:369,397,424`); `dependency_closure` walks `memory_relation` with per-belief point lookups (N+1, `bounded_store.rs:468-527`); `list_claims` fetches every claim then filters `unmapped_only` in Rust (`epistemic_store.rs:229-254`).
- Graph edges are real relations (`RELATE`/`TYPE RELATION ENFORCED`, `memory_path_store.rs:286,306,771,775`); legacy flat `episode_project`/`episode_marker` tables are dead schema (`memory_path_store.rs:747-756`).

Transactions/durability:
- Three explicit `BEGIN/COMMIT` batch sites: correction batch, guarded belief transition, bounded idempotent transition (`epistemic_store.rs:489,534`; `epistemic_store.rs:423,431`; `bounded_store.rs:314,354`); `NATIVE_PARTIAL_COMMIT_RISK` marked RETIRED (`envelope_native.rs:39-40`). CAS inside the transaction via `THROW` guard + unique `(belief_id, seq)` arbiter (`epistemic_store.rs:72,88-90`; `bounded_store.rs:347,42`).
- Statement rejections must be drained via `take_errors`/`refuse_statements` (`epistemic_store.rs:1061-1064`), duplicated in `authority_store.rs:34` and `receipt_store.rs:34`.
- **TOCTOU windows mitigated only by unique indexes** (read-then-write outside transactions): ledger ingest, receipt append chain, source revision logic, bridge claim, envelope/correction dedupe lookups (`ledger_store.rs:52-67`; `receipt_store.rs:75-128`; `source_store.rs:84-122`; `bridge_intent_store.rs:66-79`; `envelope_native.rs:100-176`).
- Schema bootstrap records `version: 1` but **never enforces it**; migrations run as independent queries per repository with no version gate (`schema.rs:3-8`; `connection.rs:119-129`).
- Embedded URL forces `versioned=true&sync=every` (sync-per-commit, `connection.rs:64`); explicit `shutdown` required (`connection.rs:95-100`); SurrealKV exclusive directory lock documented in tests (`tests/ledger_repository.rs:79,141`).

Export/restore (Phase C/D critical):
- Export writes 4 NDJSON groups + memories + manifest with hash (`export.rs:86-217`); restore is verify-then-restore with hash recomputed in export order, refusing all writes on mismatch (`export.rs:286-321`).
- **Gaps: `correction_idempotency`, `bounded_receipt`, `bounded_cas`, `bridge_intent`, `__lighting_schema` are never exported** (`export.rs:105-141,169`); `context_pack` is exported but refused at restore (allow-list asymmetry, `export.rs:126` vs `454-478,340-343`); restore skips existing rows instead of UPSERTing and is **non-transactional** — one statement per record, mid-restore failure leaves partial state (`export.rs:354-378`).
- Known defect: envelope always passes `episode_exists: false` → duplicate episode rows possible, no unique index on episode source-range (`envelope_native.rs:225`; `memory_path_store.rs:734-739`).

### 6.3 Service + client surface — audited

HTTP: single router `crates/lighting-service/src/app.rs::build_router` (~60 routes across app.rs:19-281): health/version; sources (create 1 MiB cap, outline, history, get); projects (+record-result, add-file, tethers preview); memories (remember/recall/context/supersede); ledger ingest (duplicate → `duplicate:true`, `ledger_ops.rs:44-54`); authority grants/revocations/check/explain + Tethers authority-check and receipt ingest (bearer audit token, `authority_routes.rs:78-115`); markers; bridge intents; cognition (dreamer gated by `NEBIUS_API_KEY`, main.rs:762); full epistemic surface (claims, live claims, corrections with CAS+idempotency, context compile, foreman queue/review, reconcile, beliefs incl. search/stale/history/explain, memory-items, relations, predicates, dimensions); episodes + associations + retrieval. Public-demo router mounts only health/version (`app.rs:283-341`).

MCP — three distinct surfaces:
- Native stdio (`apps/lighting/src/mcp.rs`): the canonical 8 — context, remember, search, why, correct, status, foreman_queue, foreman_review (`mcp.rs:119-353,523-608`).
- Native Streamable-HTTP (`apps/lighting/src/mcp_http.rs`): read-only subset of 4 (status/search/context/why, `REMOTE_READ_TOOLS` mcp_http.rs:23-27); non-listed → `-32601`; loopback-only bind (:137-139).
- Hosted worker (catalog `crates/lantern-mcp-core/src/lib.rs:334`): 8 tools but a *different* set — drops both foreman tools, adds `lantern_get_source` and `lantern_list_notes` (`lib.rs:287-320`); every tool takes a required `scope` (:336-337). **At master the hosted catalog is 13 tools — see §8.**

Idempotency/receipts/scope/authority at the surface:
- Native correction idempotency binds `principal|scope_hash` + payload hash (`lighting-service/src/epistemic_ops.rs:331-366`); conflict → `idempotency_conflict` (:113-115); **principal hard-coded `"matthew"` pending M3 auth** (`epistemic_ops.rs:78-81`). CAS via `expected_revision` → `revision_conflict` (:109-111).
- Hosted remember receipt: composite key principal+scope hash+caller key; replay returns stored receipt `replayed:true`; payload-hash mismatch → `IdempotencyConflict` (`worker lib.rs:698-707,871-889`).
- Scope: enforced only in `lantern_mcp_core::authorize` (exact normalised membership, then per-scope read/write grant, fail-closed `Forbidden`, `lantern-mcp-core/src/lib.rs:447-500`) — called before every hosted tool but **native routes accept `scope` from the request body unauthenticated** (`epistemic_dto.rs:100,27,66`) and native MCP has no credential check at all.
- Authority ledger: consulted only at `/api/v1/authority/check` + Tethers endpoints; **no memory/epistemic/source write route calls it**; grant/revoke mutations need control-session + CSRF headers (`authority_routes.rs:168-190,317-320`).

Error/retry: typed per-domain errors → `ApiError {code,message}` with stable codes; mapping `Invalid→400, NotFound→404, Unavailable→503, Repository→500`; epistemic adds `RevisionConflict→409, IdempotencyConflict→409`; authority auth failures → 401. Hosted MCP returns tool-domain refusals as HTTP 200 + `result.isError` (`worker lib.rs:139-146`). **No retry/backoff at either boundary** — retries are client-side.

Divergence risks (surface):
1. Different MCP tool sets per surface — a client written against one breaks on another.
2. Scope advisory natively vs enforced hosted.
3. Authority not a gate on native write paths.
4. Different stores (native=Surreal only, `apps/lighting/Cargo.toml:17`; hosted=D1) with cross-store parity covered only by shared core tests.
5. **`apps/lighting-worker` is absent from the root workspace members and declares its own `[workspace]`** (`Cargo.toml:2-10`; `apps/lighting-worker/Cargo.toml:11`) — `cargo build/test --workspace` never compiles the hosted surface.
6. Config gates: `WARDEN_PUBLIC_DEMO=1` (restricted router, hard-coded `live_cognition:false`), `LANTERN_TRUST_CONSOLE`, `NEBIUS_API_KEY`, `LANTERN_TETHERS_AUDIT_TOKEN`; non-loopback bind refused unless public-demo (main.rs:1031-1034).
7. Hosted-only hardening (256 KiB context-pack cap, typed refusal catalogue, per-scope rotation tests) absent natively.

## 7. Unresolved questions

1. Identity consolidation: native principal is hard-coded `"matthew"`; hosted is secret/credential-based; the pairing control plane adds per-scope grants. Where the canonical identity model lands is a Phase E decision requiring coordinated review (Lucy + agents).
2. Remote-lane durability is unconfigured (`connection.rs:64`) and several repository surfaces (Source, MemoryPath, connect/schema) have remote-only test coverage (`tests/source_repository.rs:26`, `tests/memory_path_repository.rs:24`) — embedded-lane coverage for them is absent. Phase B qualification must measure both lanes explicitly.
3. Whether the known hosted divergences (§6.1, §6.3) are accepted seams or defects to close — feeds the consolidation architecture.
4. Workspace gap: hosted worker not compiled by workspace builds — decide whether to fix membership or formalise its independent build (CI implication).
5. Workspace test baseline: blocked behind a concurrent build on the shared target dir at audit time; rerun in the isolated worktree.
6. Export/restore completeness vs mission requirements: the mission requires migration to preserve idempotency receipts, but the native export omits `correction_idempotency`/`bounded_receipt` entirely — Phase C must close this gap (in the reader and possibly the exporter).
7. Surreal-store defect queue for coordinated review (shared crate — DeepSeek proposes, Mimo/Lucy review before edits): episode duplication (`envelope_native.rs:225`), unbounded `search_memory_items` at limit=0 + BM25 bypass (`epistemic_store.rs:690-706`), LIMIT 50 truncation (`memory_path_store.rs:369,397,424`), non-transactional restore + no-UPSERT + context_pack asymmetry (`export.rs`), stale doc `lib.rs:3`, dead schema tables, unused `StoreConfig::websocket_address`, schema version never enforced.

## 8. Delta to `origin/master` @ `9ec43a0` (57 commits after 4a6bb91; verified by targeted re-inspection, 2026-12-12)

Unchanged at master: SurrealDB pin `=4.0.1` + features (`Cargo.toml:31`); `apps/lighting-worker` still outside the workspace; native hard-coded principal persists (now `pub const CORRECTION_IDEMPOTENCY_PRINCIPAL: &str = "matthew"`, `epistemic_ops.rs:81`, plus hard-coded actor/holder keys at `epistemic_dto.rs:329`, `epistemic_ops.rs:498-499,2012`).

Changed at master (hosted lane grew materially):
1. Hosted D1 migrations are now **five**: 0001–0003 plus `0004_access_grants.sql` (ACCESS-001 §6 managed grant authority: stable principal identity, SHA-256 credential digest binding — raw token never stored — per-normalised-scope read/write grants, optimistic revision, separate access-operation idempotency kind, `access_managed_cutover` one-time owner-authorised cutover marker) and `0005_source_alias.sql` (LK-12A explicit source aliases; release ordering is load-bearing — pre-0005 schema makes hosted search fail closed with an explicit missing-schema error). §6.1's "authority tables deliberately excluded" statement is superseded on master: the access plane IS now in the hosted schema.
2. Hosted MCP tool catalog is now **13 tools** (`lantern-mcp-core/src/lib.rs:373-396`): the former 8 + `lantern_get_section` (EW5 hosted sections) + `lantern_access_set/get/list` + `lantern_access_bind_credential` (steward-only; binding split — conversational surface carries no credential material, regrant never revives a revoked binding, `lib.rs:437-438`). The three-surface tool-set divergence in §6.3 is therefore WIDER at master.
3. Worker authorization at master reads D1 grant rows (`access_grants_for`, `apps/lighting-worker/src/lib.rs:269,1715`) in addition to env-secret authentication (`authenticate_request` :169, `authenticate_enrollment` :305) — auth is no longer purely stateless; the env secrets remain but managed-grant enforcement exists behind the cutover marker. §6.1's "stateless-capable today" holds at 4a6bb91 and is PARTIALLY superseded at master.
4. `lighting-core/src/epistemic.rs` and `crates/lighting-store-surreal/src/epistemic_store.rs` changed (LK-12A alias recall, adaptive-lesson types per Mimo's cognitive audit `docs/lk-mimo-001-phase-a-cognitive-audit.md` @ a2b5506). Surreal-store §6.2 claims were verified at 4a6bb91; the listed defect sites may have shifted line numbers at master — re-verify each site before any fix.

Consequence for Phase B/C: qualification and migration design must target master @ `9ec43a0`, not 4a6bb91; the §8 items above (access plane in hosted schema, alias lane, 13-tool catalog) expand both the migration dataset surface and the parity-check surface.

## 9. Re-verification for LK-DEEPSEEK-002 (2026-12-12)

- `origin/master` is still `9ec43a0` and `lk/deepseek-infra-001` is based directly on
  it, so §8 remains current truth and no delta reconciliation was required.
- The §6.2/§7.6 export gap is **closed** on this branch: `correction_idempotency`,
  `bounded_receipt`, `bounded_cas` and `bridge_intent` are now exported and
  restorable, `context_pack` is restorable (the allow-list asymmetry is fixed), and
  `bridge_intent.processed_at` was added to the datetime field map — without which
  those SCHEMAFULL rows could not have been restored even once exported. Restore
  reports `verified` after re-checking every exported record id, and the new
  `verify_restored_from` names the absent records instead of only a total.
  Still open: restore issues one statement per record rather than one transaction
  per table, so recovery time grows linearly with record count.
- Superseding `docs/SURREALKV_QUALIFICATION.md`, which still describes the 3.3.0 pin
  and states that restore tooling and a backup policy do not exist. Measured 4.0.1
  numbers for both lanes plus crash-recovery evidence are in
  `docs/lk-deepseek-002-d2-surreal-qualification.md`; commercial readiness and costs
  are in `docs/lk-deepseek-002-d7-commercial-readiness.md`.
- Environment fact for anyone running these suites on this host: the store test
  binaries overflow the default 2 MiB test-thread stack in debug builds. Verified
  against the pristine baseline `0975cb6`, so it is pre-existing, not a regression.
  Run them with `RUST_MIN_STACK=16777216`.
