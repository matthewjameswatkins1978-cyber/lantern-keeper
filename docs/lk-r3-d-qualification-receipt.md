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
