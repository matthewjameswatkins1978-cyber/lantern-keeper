# LK-DEEPSEEK-002 — D2 SurrealDB lane qualification

Status: **MEASURED — local, single host. The release re-run below SUPERSEDES every
ratio in the debug table; do not quote the debug numbers as engine performance.**

This record answers one deployment question: **does Lantern Keeper need a
standalone SurrealDB server, or is embedded SurrealKV enough?** It replaces the
stale `docs/SURREALKV_QUALIFICATION.md` (3.3.0 era) with numbers taken from the
pinned 4.0.1 line.

## Method

One workload, two lanes, identical record shape and access pattern. Both lanes go
through the same repository traits (`SurrealMemoryRepository`), not through raw
SQL, so the numbers describe what the product actually does.

- 200 memories written (`MemoryRepository::store`), then read back by id
  (`MemoryRepository::get`), then 50 phrase searches (`MemoryRepository::search`,
  limit 10–29) over the same data.
- One logical export of the resulting store, then a restore of that export into a
  second, empty store of the same lane (the recovery path is part of what a
  deployment has to afford).
- Lane A: embedded SurrealKV, `versioned=true&sync=every` (the shipped default,
  `connection.rs`).
- Lane B: standalone SurrealDB **4.0.1** server (`surrealkv:` backend,
  `127.0.0.1:8010`, `root`/`root`), same crate, same workload.
- SurrealDB 4.0.1 server binary obtained from the official release assets and kept
  outside the repository (`D:\AgentTools\bin\surreal-4.0.1`). The installed
  `%LOCALAPPDATA%` binary is 3.3.0, which `scripts/start-surreal.ps1` correctly
  refuses; that install and `PATH` were left untouched.

## Results

Windows host, Rust debug build for lane A, release binary for lane B.

| phase | embedded SurrealKV | standalone server | ratio |
| --- | --- | --- | --- |
| connect + open | 589 ms | 17.9 ms | 33× |
| schema + migrate | 914 ms | 298 ms | 3.1× |
| write (200) | 24.73 ms/op | 2.27 ms/op | 10.9× |
| point read (200) | 5.19 ms/op | 0.64 ms/op | 8.1× |
| phrase search (50) | 18.88 ms/op | 2.16 ms/op | 8.7× |
| export (200 rec) | 0.56 ms/rec | 0.19 ms/rec | 2.9× |
| restore (200 rec) | 23.91 ms/rec | 3.54 ms/rec | 6.8× |
| phrase search rows | 925 rows | 925 rows | identical |

Operational facts for the standalone lane:

| fact | measured |
| --- | --- |
| start → ready | 1.02 s (warm page cache) |
| resident memory, idle | 80.8 MB |
| resident memory, after 400 records | 130.6 MB |
| resident memory, after restart | 55.8 MB |
| hard kill (`Stop-Process -Force`) → restart → data | 200/200 records intact, restart 0.97 s |

## What the numbers actually mean

**The write gap is a durability policy, not an engine limit.** Embedded forces
`sync=every`, so each write pays a commit fsync: ~25 ms on this host. The
standalone lane's durability is *unconfigured* (the audit records this:
`connection.rs` sets nothing for the remote lane), so it is not paying that cost.
Lane B is faster and **less durable**; it is not a free upgrade.

That single fact drives the recommendation:

- **Keep embedded SurrealKV with `sync=every` as the default.** It is one process,
  one data directory, no service to supervise, no credentials, no network hop, and
  it survives a hard kill with all records intact.
- **A standalone server is justified only by multi-process access** — several
  service instances or several agent worktrees sharing one store — not by raw
  speed. If that need appears, the server must be given an explicit durability
  setting first; adopting it as-is would trade a measured durability guarantee for
  an unmeasured one.
- **Restore cost is the real operational number.** At 23.9 ms/record on the
  durable embedded lane, a 4 000-record recovery takes ~96 s; on the server lane
  ~14 s. Both are acceptable for a recovery drill, and the embedded path is the one
  that keeps the durability guarantee. Batching restore per table into a single
  transaction is the obvious improvement and is queued as a D6 measurement.

## Limits of this record

- Lane A ran in a **debug build**; lane B is an optimised vendor binary. That
  biases every ratio *against* the embedded lane. The ~25 ms write cost is far
  above any compute cost, so the write conclusion (fsync dominance) is safe, but
  the read and search ratios are upper bounds, not like-for-like figures. A
  release-build re-run is the required next measurement:
  `cargo test -p lighting-store-surreal --release --test store_lane_qualification -- --nocapture`.
- Single host, warm page cache, one dataset size. No index-effect measurement yet;
  the audit's index findings (no index on any sort key) are still untested here.
- The standalone lane was not tested under concurrent writers, and its durability
  setting remains unconfigured — deliberate, since changing it is a policy change
  that belongs with a deployment decision.
- No hosted/managed SurrealDB option has been purchased or provisioned. Pricing
  belongs to D7.

## Reproduce

```powershell
# lane A, always available
$env:RUST_MIN_STACK=16777216
cargo test -p lighting-store-surreal --test store_lane_qualification -- --nocapture

# lane B, with a pinned 4.0.1 server listening on 8010
$env:LIGHTING_SURREAL_ENDPOINT="ws://127.0.0.1:8010"
cargo test -p lighting-store-surreal --test store_lane_qualification -- --nocapture --ignored
```

`RUST_MIN_STACK` is required on this Windows host: the store test binaries overflow
the default 2 MiB test-thread stack in debug builds. This is pre-existing at
`0975cb6` and is recorded in `docs/lk-ew6-scoped-soft-memory-implementation.md`.

## Correction (LK-DEEPSEEK-003 Mission 4): the fsync attribution above is wrong

This record originally stated that the embedded write cost (~24 ms/write) is
dominated by a commit fsync per write, and therefore that reducing commits was the
performance lever. Mission 4 measured that directly by batching restore into 2
transactions instead of 200:

| phase | one commit per record | 2 commits for 200 records |
| --- | --- | --- |
| restore (200 records) | 23.91 ms/record | 20.44 ms/record |

If commit fsync dominated, that change should have collapsed the cost. It moved it
by ~15%. **The per-record cost is dominated by per-statement work — statement
parsing, index maintenance and value-log writes — not by commit count.**

Two consequences, stated plainly:

- the "server lane is faster because it does not fsync" reading of §"What the
  numbers actually mean" is not supported by measurement. The server lane is faster
  for its own reasons and its durability is still unconfigured; that part stands.
  What does not stand is the fsync explanation I attached to it.
- "batch more commits" is not a lever on this lane. Further throughput work has to
  look at statement and index cost, which is where the time actually goes.

The original text is left above rather than rewritten, because a record of a wrong
claim plus its correction is more useful to the next engineer than a quiet edit.

## Release re-run (LK-DEEPSEEK-003 Mission 5) — this supersedes the ratios above

The table in §Results measured the embedded lane in a **debug** build against an
optimised vendor binary. That was flagged here as a bias, and it was worse than a
bias: it inverted the conclusion. Both lanes have now been re-measured in a release
build (`cargo test -p lighting-store-surreal --release --test
store_lane_qualification`, 39 min cold build, `-j 2`), same host, same workload,
against SurrealDB 4.0.1 on `127.0.0.1:8010`.

| phase | embedded (release) | server (release) | reading |
| --- | --- | --- | --- |
| connect + open | 596.8 ms | 17.6 ms | server wins: it was already running. Cold server start was 1.02 s, so embedded is cheaper cold. |
| schema + migrate | 230.2 ms | 421.8 ms | embedded 1.8× faster |
| write | 1.877 ms/op | 2.018 ms/op | embedded faster |
| point read | 0.356 ms/op | 0.483 ms/op | embedded 1.36× faster |
| phrase search | 1.794 ms/op | 1.792 ms/op | identical |
| export | 0.091 ms/rec | 0.136 ms/rec | embedded faster |
| restore | 2.194 ms/rec | 2.222 ms/rec | identical |

Search returned 925 rows on both lanes again, so the workloads are comparable.

### What this overturns

The debug table said the standalone server was **~11× faster on writes** and ~8× on
reads and search. Those numbers were a build-optimisation artifact, not an engine
property. Measured fairly, **embedded matches or beats the standalone server on every
data operation on this host**, and its only real disadvantage is that a long-lived
server amortises start-up across many clients while an embedded store pays open cost
per process.

Three consequences, one of them uncomfortable:

1. **The provisional default is now the measured choice.** Embedded SurrealKV is kept
   not because it is simpler but because it is at least as fast, carries the durability
   guarantee (`sync=every`), needs no service, credentials or network hop, and survives
   a hard kill with every acknowledged record intact.
2. **A standalone server still has exactly one justification**: several processes or
   hosts sharing one store. It is not a performance upgrade.
3. **Debug-build numbers must never be quoted as engine performance.** The same
   workload moved 13× on writes between debug and release (24.7 → 1.88 ms/op). Every
   earlier ratio in this record was therefore measuring the compiler, not the engine.
   The lesson is recorded rather than deleted: the debug table stays above, marked
   superseded, because a record of a wrong measurement plus its correction is more
   useful than a quiet edit.

### Updated tooling facts

- Cold release build of this workspace with `surrealdb` in the dependency graph: **39
  min** at `-j 2` on this host. Plan a window for it; it is not an incremental cost.
- Standalone server resident memory with the qualification corpus loaded: **128.5 MB**
  (80.8 MB fresh). Embedded adds no second process.
- Restore at the current ~4 100-record corpus, release build: ~9 s embedded, ~9 s
  server. The earlier 96 s planning figure came from debug numbers and should not be
  used for RTO.
