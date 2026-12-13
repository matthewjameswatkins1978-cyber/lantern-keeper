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

## Payload transform — decisions, status, and what is still refused

The converter originally refused the four payload-bearing families because hosted payloads
are not native-shaped: a converted belief hard-errored the scoped belief read for its whole
scope, and a converted memory item killed unscoped search outright (found by Ember's
independent pass, not by my parity test — which compared exported NDJSON artefacts and never
ran a reader). Refusing was the honest stopgap; carrying them needs a transform.

### Decisions (Mimo, and the reasons that make them reviewable)

- **State vocabulary.** `sound → active`. Hosted state `stale` maps to native state `active`
  **plus** `stale = true` with `stale_since` and `stale_reason` preserved verbatim. Mapping
  staleness onto native `disputed` is forbidden: `disputed` means "contested by a claim" and
  drives challenger/conflict semantics, so every converted stale row would read as a live
  dispute.
- **Predicate status.** `proposed → candidate`, `accepted → resolved` **only** when the row
  carries a populated `predicate_key` (native semantics are Resolved iff a registry key is
  present). `accepted` with no key refuses as `status_key_disagreement`; `proposed` with
  neither key nor candidate refuses as `status_candidate_missing`; unknown vocabulary
  refuses as `predicate_status_unmapped`.
- **Identity.** The D1 id is embedded verbatim as canonical identity — record ids are cited
  as exact provenance by compatibility reports and invalidation touched-sets, so fresh ids
  would sever replay chains. Collisions refuse as `duplicate_identity`.
- **Column vs payload.** Payload wins; a disagreement about the semantic key (`subject`)
  refuses as `semantic_key_disagreement`, because `subject|predicate` is the grouping key
  targeted invalidation binds to.
- **Stance.** `Unobserved` for rows that carried none — Neutral and Uncertain are positive
  assertions someone made, and writing one would invent an observation.
- **Trust class (mine, flagged for challenge).** Hosted has no trust-class column, so a
  belief's payload often lacks one; the default is native `TrustClass::Unknown`, which is the
  enum's own encoding of "no class was recorded". `Direct`/`Derived` would assert something
  the host never said.

### Status, measured (final)

```
converted 16 of 23 rows; refused 2; incompatible 6
native reads after restore: 2 claims, 2 beliefs, 2 memory items
```

- **Claims, beliefs and memory items convert and are readable** through `list_claims`,
  `list_beliefs` and `search_memory_items` — including the unscoped memory search that was
  fatal on the pre-refusal revision Ember tested.
- **Beliefs derive their projection columns from the transformed payload**, so a row cannot
  disagree with itself; and a belief whose *payload scope* disagrees with its hosted scope
  column refuses as `scope_disagreement`, because scope decides who can read the record.
- **`belief_revision` is declared incompatible and stays that way**, not refused: native
  needs `trace_id` and `transition_type` that the hosted row does not carry. The evidence and
  the two conditions that would reopen it are in
  `docs/lk-deepseek-002-d3-migration-inventory.md` §7.
- A refused row can never reach the store: `require_decodes` validates every rebuilt payload
  against the native type last, so a mapping mistake degrades to a counted refusal instead of
  the poison this whole thread started from.

### One check I withdrew on evidence

I added a memory-item `scope_hash` comparison (payload-derived hash against the hosted
column) and it refused **every real row**, because the hosted column is a *different hash
function*. A check that always fires is not a check, so the comparison is gone and the reason
is recorded in the code rather than in a commit message only.

### Known defect, recorded before a reviewer finds it

`consumed_columns` lagged the transforms twice — it listed only the columns the *old* arms
read, so the unmodelled-column report would have emitted false warnings for columns the
transform does read, turning a loss signal into noise. Both the claim and belief lists are
now reconciled with their transforms. The lesson is structural: the list and the transform
must change together, and nothing enforces that yet.


## 8. Post-closure repairs (recorded, not covered by the receipt)

The mission receipt for LK-DEEPSEEK-003 closes at `359e034c` as PARTIAL. Two further
converter repairs were made **after** that closure, in response to independent verification.
They are listed here so the gap between the receipt and the branch head is explicit rather
than discovered, in the same way D2 keeps its superseded table instead of deleting it. This
document does not reopen the ledger; that is Lucy's and Matthew's call.

| Finding | Defect | Repair |
|---|---|---|
| F-A3 | Memory items were emitted with `scope` but never `scope_key`, and the store filters scoped reads on the key column, so every migrated item was excluded from scoped reads. | `scope` and `scope_key` derived together with `lighting_core::normalize_scope` + `scope_hash`, both emitted; `731f415e` |
| F-A4 | A payload-carried `holder_actor_id` was never projected into the record, so a holder-bearing row had a correct `scope_key` and was still unreachable by a holder-matched scoped read. | Non-null payload holder projected; the absence warning now fires only when the row genuinely has no holder; `3134ee9a` |
| F-A4b | `consumed_columns` for `memory_item` omitted `kind`, which the transform requires, so every memory row drew a false `unmodelled_column:kind` warning. | `kind` listed; `scope_hash` deliberately kept warned because `memory_item` never reads it; `3134ee9a` |

**F-A3 and F-A4 are the same mistake in opposite directions**, and that is the durable lesson:
a payload value is not a projection column, and the SQL is the only authority on which one the
read path filters on. I closed the scope gate first because I had already reasoned about it,
then treated the holder gate as doctrine without re-deriving reachability from the query. The
defect that survived was not the one I had thought about.

Three reachability conditions now gate a migrated memory item, all named in code: `scope_key`
column present, `holder_actor_id` column present when the payload records one, and
`visible_to_holders` when it does not. Each absent case is counted rather than silent.

Both findings were produced by probes written to the specification rather than to the passing
case — Ember wrote the holder-bearing row I asked for, which is the only artefact that could
distinguish "converted" from "reachable".
