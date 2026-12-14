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
