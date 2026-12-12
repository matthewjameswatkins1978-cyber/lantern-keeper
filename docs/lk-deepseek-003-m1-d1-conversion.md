# LK-DEEPSEEK-003 Mission 1 — D1 → native logical export converter

Status: **IMPLEMENTED AND VERIFIED.** Branch `lk/deepseek-infra-001`.

The gap named in the D3 report is closed: the repository can now read a D1 export
and write the native logical format that `restore_from` already accepts.

## Shape

- `crates/lighting-migrate` (new library crate). Migration is neither a store
  adapter nor a client, so it is neither: it reads one representation and writes
  the logical format.
- `d1_sql.rs` — bounded reader for SQLite/D1 dump syntax. `INSERT INTO t (cols)
  VALUES (...),(...);` only. Anything else (positional INSERT, blob literal,
  unmodelled statement) is a typed refusal with a line number.
- `convert.rs` — explicit per-family mapping plus a machine-readable report.
- `logical.rs` in `lighting-store-surreal` — the export writer extracted from
  `export_to`, so store export and conversion share one definition of file
  grouping and hash order. `export_to` now calls it; existing tests prove the
  bytes are unchanged.

## What converts, and what does not

Converted (8 families): `source`, `episode`, `epistemic_claim`, `belief`,
`belief_revision`, `trace`, `memory_item`, `correction_idempotency`.

Declared incompatible (7 families, counted and named, never invented):
`remember_idempotency` (no remember-kind native family), `mutation_receipt`
(native receipts are hash-chained; synthesising hashes would fabricate tamper
evidence), the four `access_*` families (no native identity model — that is the
Phase E decision), `source_alias` (no native family). `schema_meta` is reported as
informational.

Stated fidelity limits, reported as warnings on records that *were* converted:
derived record ids, synthesised `memory_item.dedupe_key`, dropped
`belief_revision.from_updated_at`, unresolved `episode.project_id` (no hosted
project family exists to point at), dangling `belief_id`/`source_id` references,
and `scope` absent from a payload from which the native schema derives tenancy.

Two normalisations are explicit rather than hidden: timestamps are normalised to
RFC 3339 UTC (SQLite's `2026-12-10 09:00:00` form would otherwise land in a
`datetime` field as text), and record ids are quoted exactly as the store quotes
them.

## Evidence

`cargo test -p lighting-migrate` — 7/7, on a committed synthetic fixture
(`crates/lighting-migrate/tests/fixtures/d1-export-synthetic.sql`, 23 rows across
all 16 hosted families, no production data):

1. every family is converted or named, with accounting that adds up (23 = 15
   converted + 7 incompatible + 1 informational);
2. converted records survive a restore with semantic parity — 75 converted fields
   compared field by field, not by count;
3. a second conversion of the same input produces the same export hash, and
   replaying the import creates zero records;
4. invalid input is refused with a line number;
5. a missing required column refuses that record by name and marks the conversion
   incomplete;
6. an interrupted write (truncated ndjson) is refused on hash mismatch, then
   recovered by re-running the conversion;
7. end-to-end file conversion writes a restorable manifest.

The round-trip test caught a real interoperability defect during development: an
unquoted `table:key` id restores correctly but then diffs as *changed* against a
native re-export of the same data, which would have poisoned every later D5 change
comparison. Converted ids are now serialised the way the store serialises them.

## Remaining limits

- No real production export was available, so the converter is proven against a
  synthetic corpus only. Row-shape surprises in real data will surface as named
  refusals, which is the intended failure mode.
- Not wired to a CLI subcommand yet; it is a library API with tests.
- `episode.project_id` relationships are reported, not recreated.
- The four `access_*` families cannot be carried until native identity exists.

## CLI wiring and the two defects it exposed

`lighting d1-convert <input.sql> <output-dir> [--fence-id ID] [--report PATH]
[--require-complete]` now runs the conversion and prints the report plus
`complete` / `has_warnings`. `--require-complete` fails the command instead of
leaving a partial conversion behind; the report is written before that decision so
the refusal is still explained.

Running the shipping path end to end (`d1-convert` then `lighting restore` into a
scratch store) exposed two defects that the crate's own tests had missed, because
those tests opened a store with a partial migration set:

1. **`memory_item` needs `visible_to_holders`.** The native row declares
   `visible_to_holders TYPE array<string>` (not optional), so a converted
   `memory_item` failed to restore with `Expected array but found NONE`. It is now
   written as `[]` — the value the rest of the codebase uses for "grants nobody
   extra visibility" — and reported as `scope_binding_absent_fail_closed`.
   `scope_key` and `holder_actor_id` stay deliberately absent: the native schema
   documents that an unbound record is *excluded from every scoped read rather than
   defaulting to visible*, which is the fail-closed direction. Deriving a native
   scope key here would duplicate `lighting-core`'s normalisation, so migrated soft
   memory is conservatively invisible to scoped reads until it is re-bound, and the
   report says so.
2. **`belief` materialises a derived `scope` field.** Without the projection a
   converted snapshot and a native re-export of the same data differ by that one
   field, so every scope-bearing belief would diff as *changed*. The converter now
   writes the same `payload.scope` projection the store does. `epistemic_claim` has
   no such field natively, so it is not projected there.

The crate tests now migrate the same repository set the shipping restore path does
(source, memory-path, memory, ledger, epistemic, authority, receipt), which is what
makes them able to catch this class of failure at all.

Verified end to end on the synthetic fixture: 15 records created, 0 skipped,
`verified: true`, run through the real `lighting` binary rather than only the library.

boundary) which is also what unblocks the access-plane families.
