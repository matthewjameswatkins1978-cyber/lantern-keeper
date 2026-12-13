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
   manifest, and nothing failed.** Evidence: `evidence/manifest-full.json` (committed); raw `full-export.log` at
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

## Non-claims

- No fix is present in this commit; this document is the pre-fix evidence.
- Raw `*.log` files are excluded by the repository's `.gitignore` policy and
  are not force-added or renamed to evade it; committed evidence is the two
  manifests plus the decisive log lines embedded above. Raw logs remain at
  `%TEMP%\r3d-schema-repro\` until cleaned.
- Numbers come from the debug binary named above (provenance stated), not
  from a release build of `e51feb3`; the fix branch will re-run this exact
  script post-fix and publish both sides.
