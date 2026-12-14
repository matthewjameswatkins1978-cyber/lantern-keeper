# LK-R3-D — local server-lane qualification receipt

**Status: MEASURED — local, single host, isolated instance. This is LOCAL SERVER
QUALIFICATION. The deployment gate (real cloud, durability policy, production
cutover) remains explicitly OPEN and unclaimed.**

**Date:** 2026-12-13 · **Lane:** LK-R3-D (cloud/migration qualification) ·
**Base:** `57498132b870cb954c194cb9cf395d926e909f60` (PR #57 head) ·
**Branch:** `lk/r3d-cloud-qualification`

## Environment (checked, not assumed)

- Host: Windows, single machine; cold release build of `lighting-store-surreal`
  test binaries took ~68 min at `-j 1` (single window, no concurrent linkers;
  peer held all cargo during it and vice versa).
- Isolated server: SurrealDB **4.0.1** (`D:\AgentTools\bin\surreal-4.0.1\surreal.exe`,
  verified `4.0.1 for windows on x86_64`), bound `127.0.0.1:8010`, root/root,
  **fresh scratch data dir in %TEMP%** — no repository data, no production
  endpoint, nothing provisioned, no grants, no paid resources.
- Test env: `RUST_MIN_STACK=16777216`; executables run directly from
  `target/release/deps` and `lantern-integ/target/debug/deps` (zero rebuild,
  zero linker contention during the peer's window).
- Note: the D2 doc's path `D:\AgentTools\bin\surreal-4.0.1` is a **directory**;
  the executable is `surreal-4.0.1\surreal.exe`. The repo script
  `scripts/start-surreal.ps1` resolves PATH/LOCALAPPDATA and gates on 4.0.1, so
  it refuses the stale 3.3.0 install by design and does not find the pinned
  binary; lane B here follows the D2 doc's manual invocation instead.

## Dual-lane workload (release, `store_lane_qualification`)

Identical workload both lanes; both returned **925 phrase-search rows over 50
queries** and **200 records exported, restore created 200 skipped 0 verified
true** — workloads are comparable, so ratios below are like-for-like.

| phase | embedded SurrealKV (release) | remote 4.0.1 @8010 (release) | reading |
| --- | --- | --- | --- |
| connect + open | 587.6 ms | **17.6 ms** | server already running; embedded pays open cost per process |
| schema + migrate | **255.5 ms** | 561.7 ms | embedded faster |
| write (200) | **1.985 ms/op** | 2.261 ms/op | embedded faster |
| point read (200) | **0.365 ms/op** | 0.637 ms/op | embedded 1.7× faster |
| phrase search (50) | **1.876 ms/op** | 2.193 ms/op | embedded faster |
| export | **0.090 ms/rec** | 0.201 ms/rec | embedded 2.2× faster |
| restore | **2.269 ms/rec** | 2.538 ms/rec | embedded faster |

Cross-check against the D2 doc's release re-run (same host, earlier date):
embedded write 1.877 vs 1.985, read 0.356 vs 0.365, export 0.091 vs 0.090;
remote connect 17.6 vs 17.6 (exact), write 2.018 vs 2.261, restore 2.222 vs
2.538. Same ordering as the D2 conclusion: **embedded matches or beats the
standalone server on every data operation; the server's only measured
advantage is amortised start-up (multi-process shared store is its single
justification).** Remote-lane durability remains unconfigured by design — a
deployment decision, not assumed here.

## Integrity suites (both profiles, all green)

| suite | release (lantern-r3d, own target) | debug (lantern-integ exe, same source metadata) |
| --- | --- | --- |
| export_restore (hash equality, idempotency, schema refusal, additive resume, named-absence) | **5/5** (1.71s) | **5/5** (10.53s) |
| identity_boundary (grants/scopes/revocation/suspension/replay isolation/concurrent role change) | **7/7** (0.86s) | **7/7** (2.27s) |
| abrupt_termination (hard kill → every acknowledged write survives) | **1/1** (1.84s) | **1/1** (3.29s) |
| store_lane_qualification embedded arm | **1/1** | — (lane qualification is release-mode by design) |
| store_lane_qualification remote arm (`--ignored`, loud-skip contract honoured) | **1/1** | — |

## restore_interruption — interrupted/resumed recovery (candid record)

Canonical debug drill, quiet ring: **4 consecutive passes with identical
measurements** — `left 100 of 2000`, `resumed created 1900 skipped 100
verified true`, 37.4–38.7s each. Peer's combined run on the integration
branch: 2/2 (53.9s). Historical closeout: 2/2.

Failures observed, recorded rather than hidden:

1. **Under concurrent peer build (debug):** `left 0 of 2000` — child had not
   written its first batch within `KILL_AFTER=4s`; the drill's own guard
   refused the run ("proves nothing about interruption"). Correct behaviour.
2. **Under concurrent peer build (release):** `left 2000 of 2000` — restore
   completed before the kill; the mirror-image guard refused. Correct
   behaviour.
3. **First run immediately after the peer's window closed (debug):** failed
   (36.04s, failing side not captured — my filter missed it; stated as
   observed). The four runs after it are the 4/4 above.

**Instrument reading:** the drill is load-sensitive on this host. The quiet
debug window is stable and deterministic here (first 100-record batch lands at
the 4s kill). The two-sided failures both occurred while another build was
saturating the disk — an instrument confound, not a memory-integrity defect.

**Shared-test observation (not patched unilaterally):** `TOTAL_RECORDS=2000`
and `KILL_AFTER=4s` are hard-coded consts already raised once for a hosted fast
runner (600 → 2000). On this host the release profile completes all 2000 inside
4s, so the release-speed drill cannot land its kill without a const change —
and a const change is a two-sided window (partial > 0 AND < total) that hosted
CI shares. Recommended for Ember/Lucy as a scoped follow-up: make the knobs
env-tunable with CI-safe defaults. Canonical (debug) mode is qualified as-is.

## What this receipt does NOT claim

- No hosted/managed SurrealDB was purchased or provisioned (D7 stands).
- No production endpoint, no live grants, no cutover, no durability policy set
  for the remote lane.
- The fixture generator and the pre-registered eight-check seam check
  (`docs/lk-r3-seam-check.md` on the integration branch) are NOT yet executed;
  the `export_hash` pair hand-off to LK-R3-M is the next milestone.
- Latency numbers are single-host, warm-cache, one dataset size (200 records);
  no concurrency, no index-effect measurement — same limits as the D2 record.

## Reproduce

```powershell
# server (fresh scratch dir each run)
D:\AgentTools\bin\surreal-4.0.1\surreal.exe start --no-banner --bind 127.0.0.1:8010 `
  --username root --password root --log info "surrealkv:<scratch>"

# lane arms (release exes from target/release/deps)
$env:RUST_MIN_STACK = '16777216'
.\store_lane_qualification-<hash>.exe --nocapture                      # embedded
$env:LIGHTING_SURREAL_ENDPOINT = 'ws://127.0.0.1:8010'
.\store_lane_qualification-<hash>.exe --ignored --nocapture            # remote

# integrity suites (release exes; debug exes for the drill's canonical mode)
.\export_restore-<hash>.exe ; .\identity_boundary-<hash>.exe ; .\abrupt_termination-<hash>.exe
.\restore_interruption-<hash>.exe --nocapture                          # debug; quiet ring
```

Raw logs: `%TEMP%\r3d-qual-embedded.log`, `%TEMP%\r3d-qual-remote.log`,
`%TEMP%\r3d-restore-interruption*.log`.

## Closure addendum (2026-12-13, after the qualification run above)

**Fixture generator (commit `fe99754677dab80c9ce95d641348eace8f6f2199`).**
`crates/lighting-store-surreal/tests/r3d_fixture_manifest.rs` — 2/2 green on
first run. Regeneration gate: the same seed into three fresh stores produced
three identical `export_hash` values (`9d4aae3c...2aa9f`). Before/after pair
from two seeds into two fresh stores: before `9d4aae3c...2aa9f`, after
`c3cec3e7...0b5f12`; changed tables derived line-level from the pair alone =
`["belief", "epistemic_claim"]`; counts exactly 12 in all six named tables;
`belief_revision` / `memory` / `memory_relation` all 0. Seeds committed at
`fixtures/r3d/`. Every timestamp is seed-pinned (no wall-clock anywhere on
the generation path), ids are overridden after construction because the
constructors assign `Uuid::new_v4()` and the store persists the struct id in
both the row and the payload, and the before/after sides are never a mutated
store.

**Seam check (independent, run by LK-R3-M).** Seven applicable checks PASS
via `crates/lighting-store-surreal/tests/external_fixture_seam.rs` on
integration `c911f2802d8412950665f842e0c7197a968e6351` (pair supplied by
environment): both sides present and parsed; hashes recomputed through the
repository's own reader (before `9d4aae3cd8c6`, after `c3cec3e7887d`);
claimed == recomputed; schema contract Some(13)/Some(13) against NATIVE 14;
delta derivable with `truncated=false`; touched tables exactly the two
expected; instrument stability across the three regenerations.

**Schema-bookkeeping finding (found at handoff, fixed in the peer's lane).**
`NATIVE_SCHEMA_VERSION = 14` (schema.rs:7, bumped by `fa5620f`) while
identity's `SCHEMA_MIGRATION_V13` still stamped the bootstrap record with the
literal 13 — no code path wrote 14, so *every* authentic `export_to`
recorded 13 (the 14s in tests are hand-written manifests). Verified
line-by-line by LK-R3-M, who confirmed it was a defect in his own commit and
fixed it on integration (identity now stamps `NATIVE_SCHEMA_VERSION`;
identity_boundary 7, export_restore 5, knockknock_store 11,
native_identity_routes 15 green afterwards). REFRESH NOTE (2026-12-14, LK-R3-ACCEPT-DELTA): the 'stamps `NATIVE_SCHEMA_VERSION`' wording above did not survive review — at `e51feb3` identity wrote literal `14` via `UPSERT CONTENT` (Lucy's acceptance review). The product finding recorded below is now RESOLVED by the schema-gate lane: all nine version-stamping migrates go through the monotone authority `stamp_schema_version(store, own)` (max of stored and own, statement-checked DDL in between, guard before any mutation), so a later migrate can no longer regress the value; the two additive-DDL stores (bounded, knockknock) write no version and are guarded instead; `NATIVE_SCHEMA_VERSION` is the single constant the guard, doctor and export comparison read. Historical text retained below for the record.
finding: migrates stamp the shared bootstrap independently, so a later
migrate can regress the value — the durable fix is a monotone bootstrap
write (max of current and new) owned by the store lane.

**Tree attribution for the schema numbers.** The 13/13 belongs to THIS
branch (`fe99754`-era identity stamping), not to integration: after the
peer's fix, a regeneration in the combined tree records 14 in the manifest,
where this branch records 13. `export_hash` is computed over record content
and the manifest embeds that hash, so the hash structurally cannot cover the
manifest, and the bootstrap record is not export content — the 13→14 field
change leaves the pair hashes unaffected. The export directories still
differ at the manifest layer, so a regenerated pair in any new tree gets a
fresh run of the eight checks rather than assumed continuity: this branch's
pair is the one verified at `fe99754`, and a new pair is a new verification.

**Release-mode interruption drill (peer's fixed drill, this host).**
Defaults 20000 records / 2000 ms: left 1900 of 20000, resumed created 18100
skipped 1900 verified true, `export_hash 989bf465a321` on both sides, 2/2.
Override 5000 / 1500 ms: left 1100, created 3900 skipped 1100 verified,
`d53820a8a27d` on both sides, 2/2. Neither diagnostic fired — startup sits
inside the window on this host and 20000 keeps headroom against its speed.

**Integration state at closure.** PR #57 is MERGED: its head `5749813` is
this branch's base and now in master. The combined candidate PR #59 (base
master, head `c911f28` on `lk/r3m-integration`) carries this lane's receipt
(`55922a1`) plus the peer's memory lane, the pre-registered seam-check doc,
the executable seam test and the bootstrap fix; this branch additionally
carries the generator commit `fe99754`, not yet in integration. Remaining
gates: merge decisions (Lucy), PR #59 vs #58 supersession (peer's call to
Lucy), and the monotone-bootstrap product finding.

---

## LK-R3-CLOUD-READINESS-001 — SurrealDB Cloud target readiness (read-only inspection)

**Status: BLOCKED — no isolated authorised test instance confirmed and no
read-only control-plane access from this host. Nothing was provisioned, no
cloud target was written, no token was read or printed, and no proof is
claimed about a real instance.** · Date: 2026-12-14 · Lane:
LK-R3-CLOUD-READINESS-001 (attempt 1) · Baseline: `e51feb38` (PR #59 head) ·
Commission: Lucy · Issue: #61.

The owner's native-first directive (#61 comments, 13 Dec) is applied here:
capabilities come from official target documentation first; target-side
verification is explicitly pending access. No provisioning, spend, production
write, live grant or deployment was performed or authorised by this
inspection.

### What is PROVEN from this host (checked, not assumed)

| Fact | Evidence |
| --- | --- |
| No cloud CLI path exists locally | `surreal.exe` 3.3.0 (`%LOCALAPPDATA%\surrealdb`) AND pinned 4.0.1 (`D:\AgentTools\bin\surreal-4.0.1\surreal.exe`, prints `4.0.1 for windows on x86_64`) both reject `cloud` as an unrecognized subcommand |
| No control-plane credentials or profile | `SURREALDB_URL` / `SURREAL_USER` unset; no `~/.surrealdb`, `%APPDATA%\surreal` or profile material (binary directory only). Names checked only — no value was read or printed |
| No instance is referenced anywhere accessible | no `surrealdb.cloud` endpoint, instance id/slug or plan in repo docs/scripts/config, in any of the ~90 local LK worktrees (`git worktree list`), or in issues/PRs (`gh search`) — the only hits are the official doc URLs inside #61 |
| LK "cloud" production is a different system | #45 LK-REL-030 covers the Cloudflare Worker/D1 hosted-3 release (wrangler); its gates do not transfer to SurrealDB Cloud |
| Local qualification is explicitly local | this receipt's header: "LOCAL SERVER QUALIFICATION. The deployment gate (real cloud …) remains explicitly OPEN and unclaimed"; local pinned server is SurrealDB 4.0.1 and `Cargo.toml` pins `surrealdb = "=4.0.1"` |
| Tooling gap blocks us even with future credentials | official `surreal cloud` docs are `surrealdb_version: 4.x`, yet neither host binary implements the subcommand — this host cannot query the control plane today |

### Capability matrix — DOCUMENTED (official refs), NOT target-verified

Sources: `surrealdb.com/docs/reference/cli/guides/cloud/instances` (last
modified 2026-11-19) and `surrealdb.com/docs/operate/instances/monitoring`
(2026-12-07), both cited in #61. Every row must be confirmed against the
actual instance once access exists.

| Area | Earth (serverless) | Dedicated (Start = 1 node / Scale = 3+ nodes) |
| --- | --- | --- |
| Instance / version | residency + location-hint + cells; always platform-latest | region, `--type`, chosen `--version`, storage GB, node count |
| Connection / auth | `instance endpoint`; guest access via capabilities `--allow-guests`/`--deny-guests` | same, plus `--access-type public\|private\|dual`; database tokens via `instance token` (refuses to print to a terminal) and `instance jwks` |
| Namespace / database | required by `instance sql/import/export` (both kinds) | same |
| Backup / restore | none — backup commands refuse an Earth instance | native snapshots: `backup list/create/policy get/set` (tier retention and ≤24h frequency by plan); restore = new instance `--restore-from <instance>/<snapshot>` |
| Metrics / usage | usage counters only (request units, active time, requests, records read/written, storage); `metrics`/`logs` refuse | native `metrics` (free-form series, e.g. cpu/memory/disk; hour→month windows), `logs` (level/source/message filters, bounded retention), `status` (phase + restorable snapshots) |
| Isolation / write-fence | immutable residency, network policy (allow/deny CIDRs), capabilities (scripting, net, guests, functions, RPC) | `--access-type` public/private/dual plus capabilities (no CIDR network policy) |
| Observability limits | — | server-side observability (slow-query, OTLP, Prometheus `/metrics`) is NOT configurable on Cloud and instance audit logs are not yet available (monitoring doc) — matching the owner's "do not assume availability" note |
| Preflight catalogues | `cloud catalog residencies` | `catalog regions/instance-types/instance-versions/storage-types` plus `org plans` (the one to trust before a dedicated deploy) |

### Proven vs assumed ledger

- **Proven on this host:** the absence/tooling facts above; the local
  4.0.1 embedded-vs-remote measurements and integrity suites recorded earlier
  in this receipt.
- **Documented only, not yet true of any target:** every matrix row above.
- **Assumed-from-local and NOT transferable:** connect/write/read/search
  timings, export/restore throughput and embedded-vs-remote ratios — local
  single-host numbers; cloud plan/network realities differ and must be
  re-measured under #61's baseline gate before any comparison.

### Cutover rehearsal / rollback checklist (for the authorised run, later)

1. **Preconditions (all required):** owner decides instance kind / plan /
   region / version (spend decision); operator installs a cloud-capable
   `surreal` CLI, signs in to a named org with a READ-ONLY role; an isolated
   test instance id is confirmed or explicitly commissioned; backup policy
   set; source export prepared with record count and `export_hash`; #61
   baseline inventory started with sampling periods recorded.
2. **Read-only baseline phase first:** target receives only SELECT /
   EXPLAIN FULL diagnostics and native metrics reads — no writes until
   scoped-identity verification passes.
3. **Scoped identity verification:** grant/scope parity — permitted read
   with exact readback, denied cross-scope, revoked/non-steward refusal,
   replay/CAS/no-partial-change (reuse the identity_boundary suite shape
   against the target's access controls).
4. **Counts and hash:** record source count + `export_hash` before any
   transfer; verify target import by count and hash equality (export/restore
   suite semantics).
5. **Latency/usage sampling:** native windows only (dashboard/metrics
   ranges, `instance usage`) plus one request-boundary aggregate for gaps
   (end-to-end latency, payload bytes, retries) per #61 — no duplicated
   polling or parallel ledgers.
6. **Rollback triggers (any one):** count/hash mismatch; scope-parity
   failure; sustained error or latency above the pre-cutover baseline;
   quota/cost signal; backup older than the agreed RPO.
7. **Rollback action:** the old host keeps serving unchanged; the target is
   left untouched or paused for inspection; no traffic shift occurs until
   every gate passes.
8. **Evidence refs:** this section, issue #61, the two official docs above,
   and the local R3-D receipt in this file.
9. **Human decisions / access required:** (a) instance kind/plan/region/
   version approval (spend); (b) operator-run cloud CLI install, sign-in,
   org selection and read-only role grant (credential provisioning is
   operator-only; no token is ever handled by this lane); (c) explicit
   confirmation whether an isolated test instance already exists; (d)
   traffic-shift authorisation after all gates pass.

### Gate verdict

**CLOUD READINESS: BLOCKED — the real target cannot be verified from this
host.** The inspection packet is complete and reproducible; no target claim
is made. The gate unblocks when (a), (b) and (c) are supplied; provisioning
remains out of scope for this issue by its own terms.
