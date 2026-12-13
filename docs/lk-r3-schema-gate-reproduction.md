# LK-R3-SCHEMA-GATE — PRE-FIX reproduction (published before any fix)

**Status: EVIDENCE ONLY — no fix exists yet in this branch.** Published before
the fix by agreement with the integration owner (LK-R3-M): a pre-fix
reproduction that fails for a stated reason is worth more than a post-fix
suite that passes for an anexplained one.

**Gate:** `LUCY-LK-R3-SCHEMA-GATE-20261213` (source acceptance gate on PR #59
head `e51feb381ec6d638454f78fa1a0d71e0ff44c7fd`, which is this branch's base).

## Environment and provenance (stated so the numbers are attributable)

- Binary: `D:\Projects\lantern-integ\target\debug\lighting.exe`
  (168 472 576 bytes, built 2026-12-13 04:16 from the lantern-integ worktree
  at base `5749813`).
- Provenance check: `git diff 5749813 e51feb3 -- apps/lighting/src/main.rs`
  is EMPTY — the gated CLI code (export_data/restore_data chains,
  `EXPECTED_SCHEMA_VERSION`, doctor) is byte-identical between that binary's
  tree and `e51feb3`.
- Known numeric difference: that binary's identity migration stamps the SQL
  literal **13** (pre-`fa5620f`-fix tree); `e51feb3` stamps literal **14**
  (the peer's symptom repair). The mechanism under test — per-repository
  `UPSERT ... CONTENT` last-writer-wins on `__lighting_schema:bootstrap` — is
  identical. Every number below is from the binary named above.
- Stores: fresh scratch embedded-surrealkv stores under
  `%TEMP%\r3d-schema-repro\` (`store-fresh`, `store-full`). No repository
  data, no production path, nothing outside temp.
- Harness note (recorded because it cost one rerun): piping the CLI through
  `Select-Object -First N` closes stdout mid-run and kills the process; the
  first attempt's logs end mid-startup for that reason. All evidence below
  uses full redirection (`*> file`), exit codes captured.

## Commands run

```powershell
$bin = 'D:\Projects\lantern-integ\target\debug\lighting.exe'
$env:LIGHTING_STORAGE = 'embedded-surrealkv'
$env:LIGHTING_SURREAL_PATH = "$work\store-fresh"
& $bin export "$work\export-fresh"            # fresh store, subset path only
& $bin doctor --json                          # on the fresh store

$env:LIGHTING_SURREAL_PATH = "$work\store-full"
Start-Process $bin serve                      # full app init (chain incl. identity), then stopped
& $bin doctor --json                          # on the full store
& $bin export "$work\export-full"             # full store, same subset path
```

The CLI export/restore init chain, pinned from `e51feb3` source
(`apps/lighting/src/main.rs:863` `export_data`, `:908` `restore_data`,
identical in both):

```
initialise_schema → source(1) → memory_path(2,3) → memory(5) → ledger(6)
→ epistemic(9..12) → authority(10) → receipt(10)   [NO bridge_intent(11), NO identity(14)]
```

`serve()` (`main.rs:666-862`) runs the full chain including identity at `:773`.

## Results (verbatim from the captured evidence)

1. **Fresh store + ordinary `lighting export`** — exit 0, silent:
   `manifest-fresh.json` → `"schema_version": 10`
   (the subset path's last writer is receipt=10; note epistemic's 12 DDL DID
   run, so even the fresh path under-declares its own highest applied label).
   Evidence: `evidence/manifest-fresh.json` (committed); raw `fresh-export.log`
lies at `%TEMP%\r3d-schema-repro\` — excluded by the repository's `.gitignore`
(`*.log`), with the decisive lines embedded above.

2. **Full store (serve-initialized) + `doctor --json`** — the healthy modern
   store reports a warning because the CLI's own expectation is stale:
   ```json
   "schema_version": 13,
   "schema_version_expected": 11,
   "status": "WARNING"
   ```
   (`main.rs:35 EXPECTED_SCHEMA_VERSION: i64 = 11`, `:32` comment "currently
   bridge_intent_store = 11" — both predate identity.) This is the
   operator-visible mismatch class the integration owner flagged as part of
   this gate. Evidence: raw `doctor-full.log` at `%TEMP%\r3d-schema-repro\` (excluded by `.gitignore` `*.log`); the JSON above is its decisive content.

3. **FULL store (schema_version 13) + ordinary `lighting export`** — exit 0,
   silent: `manifest-full.json` → `"schema_version": 10`.
   **This is the gate's regression: an ordinary operator export of a fully
   migrated store declares 10 — the store's real version was never in the
   manifest, and nothing failed.**

   Two strengthenings, since a reviewer could ask about record counts:
   (i) the store was schema-initialised but carried NO records
   (`record_count: 0` in both committed manifests), and (ii) that does not
   weaken the claim — the stamp executes inside the migrate chain BEFORE
   any data read (instrumented re-run, `surrealdb=trace` at 23:30:12.083Z:
   `UPSERT __lighting_schema:bootstrap CONTENT { ... schema_version: 10 ... }`,
   immediately followed by the SELECT pass at .089–.253), so the version
   field is structurally independent of record count. The on-store proof
   does not involve records at all: `doctor --json` on store-full read
   **13** before the exports (result 2) and reads **10** after them
   (`evidence/doctor-after-exports.json`, committed) — the ordinary export
   regressed the real store's own version, exit 0, nothing failed. Evidence: `evidence/manifest-full.json` (committed); raw `full-export.log` at
   `%TEMP%\r3d-schema-repro\` (excluded by `.gitignore`), decisive lines above.

4. Doctor on a schemaless store reports `schema_version: null` with a
   correct hint to initialise first (not a defect; recorded for completeness).
   Evidence: raw `doctor-fresh.log` at `%TEMP%\r3d-schema-repro\` (excluded by
   `.gitignore` `*.log`).

## Root cause (source-level, agreed with the integration owner)

Every repository's `migrate()` ends with its own
`UPSERT __lighting_schema:bootstrap CONTENT { ..., schema_version: <literal> }`.
The record is replaced wholesale, so the stored value is whichever migration
ran LAST, not the highest applied — and the literals are not the Rust
constant (`identity_store.rs` literal 14 at `e51feb3`, previously 13;
`EXPECTED_SCHEMA_VERSION = 11` in `main.rs`). The CLI export/restore paths run
a subset ending at receipt(10), so they stamp 10 onto any store they touch.

## Agreed fix shape (one writer; four refinements from the integration owner)

1. **One stamping authority** in `schema.rs`: a helper that takes the
   migration's OWN version argument (source 1 … identity 14), is monotone
   (max of stored and own), and is called by every migrate instead of the
   per-store CONTENT upserts. Per-migrate DDL stays where it is; SQL literals
   retire. Own-version argument, NOT the constant — writing NATIVE always
   would false-promote a receipt-only path to 14 (the opposite failure).
2. **Migrate-start refusal when stored > NATIVE**: a future-version store is
   never mutated (same philosophy as the restore-side refusal).
3. **`main.rs` is part of this gate**: `EXPECTED_SCHEMA_VERSION = 11` and the
   `schema_version == EXPECTED` equality check already report mismatch
   against a 13/14 store (reproduced above). It becomes a comparison with
   "at least what this path provides" semantics; the stale comment is
   deleted, not reworded.
4. **Contract: accurate-10 on a fresh store** — export/restore do NOT
   initialise the complete schema (operator-visible behaviour of a read-ish
   path must not change; that is a product decision, not a gate fix).

### The four tests (integration owner's list; three would fail silently)

- (a) full migrate chain → bootstrap == max(versions applied) — the monotone
  property itself;
- (b) partial path on a FRESH store → records the partial max (accurate, not
  a bug);
- (c) partial path on an EXISTING 14 store → must NOT regress to 10 — the
  gate's regression, and the one a naive `CONTENT`-with-max can still fail;
- (d) migrate on a store whose stored version EXCEEDS NATIVE → refused with
  NOTHING MUTATED — assert the DDL did not run, not merely that an error was
  returned.

Plus preserved behaviour: the newer-export refusal (`export.rs`, manifest >
NATIVE) must stay green.

## Observation outside this gate — reported, NOT claimed as a defect

While attempting the stronger record-carrying form of result 3, an
unresolved visibility split was observed repeatedly on `store-full`:

- a `source-add` row written through `lighting serve` (source_id
  `d76a0114-4d52-4cde-b078-5cc09e687af4`, outcome `stored`, exit 0) is read
  back by `source-show` through two independently fresh `serve` processes
  (full content returned both times);
- `lighting export` on the same store files, same binary, same
  `StoreConfig::from_env()` — connect applies `use_ns`/`use_db`
  unconditionally (connection.rs:86-89), and the service's own config log
  and the export's kvs path both name store-full / lantern_keeper /
  lighting_dev — reports `record_count: 0`; the export's
  `SELECT * FROM source` executes without error (`surrealdb=trace`,
  23:30:12.089Z) and returns empty;
- no destructive SQL exists anywhere in the store crate (search for
  `REMOVE TABLE`/`DELETE FROM`: zero hits), and a concurrent export fails
  loudly with a file lock (os error 33), so two processes were never
  reading different files at the same time.

Honest status: mechanism NOT identified after sustained investigation.
Recorded for SEPARATE TRIAGE — not claimed as a defect, not part of this
gate. It does not weaken the gate evidence: the version regression is
proven on-store by doctor (13 → 10) and by the trace, neither of which
involves record visibility. The committed manifests' `record_count: 0` is
therefore explained twice over: an empty store (results 1–2) and this
unresolved split (the attempted result 3).

Three hypotheses eliminated (the integration owner's, tested — readers
inherit what was ruled out, not just what was found):

1. **Environment/namespace mismatch**: `doctor` run in the same shell as the
   export prints `namespace=lantern_keeper`, `database=lighting_dev` —
   identical to the service's own config log; `use_ns`/`use_db` exist in
   exactly one place workspace-wide (connection.rs:86-89, unconditional).
2. **Flush/durability visibility**: a second source row (source_id
   `e4afbc0b-1f27-4459-b57e-f5f5b9b3f045`, outcome `stored`) was added
   through the service, left 15 seconds with the service alive, then shut
   down — export still reported `record_count: 0`. This hypothesis is
   refuted WITHIN HOST LIMITS, not outright: the clean-shutdown axis itself
   remains UNTESTED on this host (`taskkill` refuses non-force termination
   for this console app, so graceful shutdown was unobtainable) — a future
   reader must not infer that axis was tested and passed. Additionally both
   processes build the identical `surrealkv://...?versioned=true&sync=every`
   endpoint from the same `connect()` code, so the sync mode cannot differ
   between entry points, and fresh serve processes read BOTH rows back
   afterwards (physically present and flushed).
3. **Path/sibling-directory**: a concurrent export fails on the same lock
   file (os error 33), proving both processes resolve identical paths.

Surviving candidate space for the dispatch owner (a code-shape question,
not surreal internals): how the export's read ENUMERATES or NAMES what it
selects — table list versus actual table name, a record-key prefix filter,
or a second read handle created before `use_ns`/`use_db` is applied.

Working/failing matrix: repository-write → in-process export WORKS (3×
identical hashes); restore-subprocess → export WORKS (`ember_cli_journey`
green locally, 1/1, 5.85s); service-write → fresh-serve `source-show` WORKS
(two rows, two independent fresh processes); service-write → export-read
FAILS (repeatedly, SELECT executes clean, returns empty). Mechanism remains
unidentified after three hypotheses eliminated — hence separate triage.

## Non-claims

- No fix is present in this commit; this document is the pre-fix evidence.
- Raw `*.log` files are excluded by the repository's `.gitignore` policy and
  are not force-added or renamed to evade it; committed evidence is the two
  manifests plus the decisive log lines embedded above. Raw logs remain at
  `%TEMP%\r3d-schema-repro\` until cleaned.
- Numbers come from the debug binary named above (provenance stated), not
  from a release build of `e51feb3`; the fix branch will re-run this exact
  script post-fix and publish both sides.
