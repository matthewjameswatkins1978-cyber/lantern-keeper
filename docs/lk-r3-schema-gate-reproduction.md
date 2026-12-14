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

RESOLVED 2026-12-14 (root cause found during the CLI evidence runs; the
"unidentified" status above is retained as the honest record of where the
investigation stood). The split was never a SurrealDB read defect — it was
TWO DIFFERENT STORES addressed by TWO DIFFERENT MECHANISMS:

- The CLI's HTTP commands (`health`, `source-add`, `source-show`) call
  `default_service_url()`, which is HARDCODED to `http://127.0.0.1:4317`
  (crates/lighting-cli/src/lib.rs:4265, with a unit test asserting exactly
  that port at :4406) and does not read `LIGHTING_PORT`. Proof by probe:
  `health` with `LIGHTING_PORT=9999` and nothing listening there returned
  exit 0 / `ready: true`. A foreign `lighting` service (pid 22524, started
  2026-12-12) has held 4317 continuously, with its own store.
- So `source-add` wrote rows into the FOREIGN service's store, `source-show`
  read them back from that same store (the "fresh serve reads it back"
  hits were the foreign service answering — my own serves were irrelevant
  to source-show), while `export`/`doctor` use `StoreConfig::from_env`
  (LIGHTING_SURREAL_PATH/NAMESPACE/DATABASE) and read MY stores, which never
  held those rows — the consistent misses. The alternating pattern was a
  misattribution of cause; the lock evidence (os error 33) stays valid
  because both of those processes were env'd to the same store.

Consequences: the observation is not a defect claim against SurrealDB or the
export path; the product-side question (should `default_service_url` honour
`LIGHTING_PORT`, or fail loudly when the default is used against an env that
says otherwise) belongs to the visibility lane and was reported there with
the probe evidence; this gate's tests use only store-path commands
(restore/export/doctor) and are unaffected. The gate evidence — doctor
13 → 10, the trace timestamp, the matrix — never depended on record
visibility and stands unchanged.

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

## Post-fix verification (2026-12-14) — the acceptance evidence

Gates: `cargo fmt --all -- --check` exit 0; `cargo clippy --locked --workspace
--all-targets --all-features -- -D warnings` clean (11m19s); store-crate
suites green under `LIGHTING_SKIP_INTEGRATION_TESTS=1` (integration_surreal
needs the docker remote lane and was not run — documented skip, not a pass);
lighting crate 40 unit + ember_cli_journey 1/1 + r3d_restore_roundtrip 1/1;
the seven native gate tests green.

CLI evidence (all against scratch stores, exact commands in the receipts
below; binary = target/release/lighting.exe from this branch):

1. **Fresh store**: `lighting export` → manifest `schema_version: 12`
   (post-fix partial maximum; the pre-fix run above recorded 10 on the same
   path), then `lighting doctor` → `schema=12 state=partial status=PARTIAL`,
   exit 0 — a partial store is reported distinctly and exits successfully.
2. **Full store, marker preserved**: serve full chain (readiness taken from
   the serve log's "Starting Lighting" marker — see the 4317 trap below),
   doctor BEFORE export → `14/full/OK`; `lighting export` → manifest
   `schema_version: 14`; doctor AFTER → `14/full/OK`. The ordinary export no
   longer regresses a healthy store's marker (result 3 above, now closed).
3. **Future store**: doctor on the planted-99 store → `99/future/WARNING`,
   exit 1 — future-version state is distinguished and fails closed.
4. **Newer manifest refused before mutation**: manifest edited to
   `schema_version: 99`, `lighting restore` → exit 1 with the named
   "newer than this build" refusal, and a subsequent doctor on the target
   reports UNINITIALISED — no schema was written. (The refused CLI still
   creates the kvs directory at connect — pre-existing connect behaviour;
   no schema or data is touched, which is what the contract claims.)
5. **Real CLI roundtrip** (`apps/lighting/tests/r3d_restore_roundtrip.rs`,
   green 1/1): fenced export carrying 3 principals/3 credentials/3 grants/2
   bridge intents → `lighting restore` → constraints and the credential
   token UNIQUE index present IMMEDIATELY after restore, every authorization
   decision byte-identical to the pre-export baseline (role/expiry/revocation
   states included), bridge claim returns `Existing`, and the replay obeys
   `created == 0 AND skipped == 11 AND verified == true`.

Reviewer-accepted fixture deviation (recorded at his request): the roundtrip
uses an inline in-process builder with `Utc::now()` timestamps rather than
the committed deterministic generator. Correct here — this test asserts state
fidelity, not cross-run byte-identity, and no assertion depends on
determinism (no `export_hash` equality across runs). The doctrine boundary
stays clean: the committed generator (the r3d paired fixture) is where
byte-reproducibility is load-bearing; an inline builder is fine where it is
not asserted. Any future roundtrip that asserts regeneration reproducibility
MUST use the committed generator.

Also landed and verified by the tests above: the restore path now runs the
FULL canonical chain (bridge_intent + identity — identity V13 is the sole
access-plane DDL owner, confirmed against authority V10), the input is
verified by `verify_export_directory` (format + version + content hash +
every record) BEFORE any target DDL, absent `schema_version` is refused
fail-closed, and four `FIELDS id UNIQUE` indexes on SCHEMAFULL tables —
statements that had failed silently in EVERY prior migration, exposed by the
new statement-level checks — were removed with documentation (no store ever
had those indexes; the primary key is already unique).

The 4317 trap, recorded for future test authors (RESOLVED by the scoped CLI
port fix in `LK-RC-FINAL-001`): previously `health`-based readiness and any CLI
HTTP command without `--service-url` talked to whichever service held port 4317
because `default_service_url()` ignored `LIGHTING_PORT`. `default_service_url()`
now honours `LIGHTING_PORT` (falling back to 4317 when unset, zero, or invalid),
verified by pure port-resolution unit tests and the end-to-end subprocess
roundtrip `populated_service_export_restore_roundtrip_via_lighting_port`.

Canonical completeness vs. highest applied label (added in `LK-R3-ACCEPT-DELTA`):
recording `NATIVE_SCHEMA_VERSION` (14) on `__lighting_schema:bootstrap` proves
only that the highest-numbered migration ran — NOT that earlier canonical
migrations ran. `SurrealStore::missing_canonical_tables()` /
`canonical_schema_complete()` now inspect `INFO FOR DB` against
`schema::CANONICAL_TABLES` (no second ledger), and `lighting doctor` requires
both `schema_version == NATIVE_SCHEMA_VERSION` and `canonical_schema_complete`
before reporting `schema_state: "full"` / `status: "OK"`. Direct identity-only
migration now reports `schema_state: "partial"` / `status: "PARTIAL"`, verified
by `reordered_and_repeated_migration_converge_without_downgrade` and
`doctor_distinguishes_direct_high_version_partial_from_full_schema`.

## Non-claims and scope boundaries

- Raw `*.log` files are excluded by the repository's `.gitignore` policy and
  are not force-added or renamed to evade it; committed evidence is the two
  manifests plus the decisive log lines embedded above.
- Historical pre-fix reproduction sections above are retained for auditability;
  the post-fix verification and `LK-R3-ACCEPT-DELTA` / `LK-RC-FINAL-001`
  additions reflect the current integrated branch state.
- Tied retrieval cases remain an explicit limitation of the R3M relevance
  instrument; scope isolation is unchanged; optional cross-scope discovery and
  broader relevance benchmarking remain deferred.
