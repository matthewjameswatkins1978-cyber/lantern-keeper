# LK-R3-D — shared fixture manifest (DRAFT v0, for consumption review)

**Status: DRAFT v1 — consumer-reviewed by LK-R3-M on 2026-12-13, answers integrated;
not implemented.** Originally sent to the LK-R3-M worker (identity of record:
pi-lantern-keeper-31e8c9c0) for *consumption* review before any generator code is
written. Owner: LK-R3-D lane (pi-lantern-keeper-0cd98beb), base `5749813`.

## Purpose

One fixture, two consumers, one paired equivalence proof:

1. **LK-R3-M cognitive tests** (memory behaviour: resumption, relevance, recall).
2. **LK-R3-D cloud-lane qualification** (export/restore integrity, interrupted
   recovery, scope/identity on the remote SurrealDB lane).

A paired proof over two different fixtures compares nothing.

## Producer anchor (existing, not invented)

The fixture's produced form is an export directory from
`crates/lighting-store-surreal/src/export.rs` — the same producer both lanes
already trust:

- `manifest.json`: `record_counts` (a `BTreeMap` — sorted by construction),
  `export_hash`, `schema_version`, and `fenced`/`fence_id`. Per the producer's
  contract, an unfenced export records **no** `fenced` key at all; the fixture
  does not invent a second encoding.
- per-table logical files, each with a content hash recorded in the manifest.
- `diff_snapshots(from, to)`: added / removed / changed ids per table.

No second hash scheme, no parallel schema: if a field is not in the producer's
manifest, it is not in this fixture's manifest.

## Determinism rules (measured constraints, not preferences)

Sourced from the LK-R3-M stability experiment (corpus-scale recall varied 0–6/8
across repeated identical runs until ties were removed; distinct timestamps +
distinct vocabulary → stable 5/5/5):

1. **No ties.** Every record carries a distinct timestamp, strictly increasing,
   minimum stride 1 second. Microsecond precision is not required; *absence of
   ties* is.
2. **Distinct vocabulary and unique ids.** Records differ by content, not only
   by index. Ids must be unique within a table (the consumer's materialiser
   sorts refs by `record_id`) and must not all share one generated shape;
   vocabularies are drawn from per-record-distinct predicate and value sets.
   (A corpus differing only by an index makes any tie-break look random and
   impersonates a product defect.)
3. **Explicit tie-break key.** Every record carries a stable ordinal
   (`seq`), used by readers as the final sort tie-break after
   (timestamp, id). Belt-and-braces: it must exist even though rule 1
   removes ties.
4. **Byte-identical regeneration — this is the assertion, not a nicety.**
   Generating the same fixture state twice must produce byte-identical export
   directories, hence an equal `export_hash` (the consumer compares hashes
   between clean and interrupted-and-resumed restores). This binds the writer:
   sorted keys, fixed field order, per-table logical files in deterministic
   order, LF line endings, UTF-8, canonical integer formatting, no floats
   (belief `confidence` is f32 in the model and must format canonically if it
   reaches the export), and no wall-clock anywhere in serialized output —
   `created_at` / `known_from` / `updated_at` are pinned by the seed, never
   `Utc::now()`, including in derived fields.
5. **Instrument stability is a gate, not an assumption.** Before any paired
   equivalence result is published, the instrument itself is run ≥3 times on
   the fixture and must produce identical measurements. Agreement between two
   unstable instruments reads as success and is worse than disagreement.

## Schema (v0)

The fixture has two parts:

```
fixture-seed.json          # descriptive, hand-reviewable (before state)
fixture-seed-after.json    # modified seed that produces the after state
export-before/             # produced from fixture-seed.json by export_to
export-after/              # produced from fixture-seed-after.json by export_to
  manifest.json            #   both directories carry their own manifest
  <table files + content hashes as the producer emits them>
```

Both exports are required: the consumer's `ChangeSet` is derived from the pair
with no hidden state — a single export is not consumable by his bridge. The
after side is regenerated from its seed, never exported from a mutated store,
or byte-identity across lanes breaks.

`fixture-seed.json` (v0 fields):

| field | meaning |
| --- | --- |
| `format` | `lantern-fixture-seed/v0` |
| `record_count` | records per table |
| `timestamp_base` | ISO-8601 UTC, second precision |
| `timestamp_stride_s` | ≥ 1; guarantees no ties |
| `vocabulary` | per-record distinct term sets (never index-only variation) |
| `id_shapes` | ≥2 distinct id shapes per table |
| `seq` | implicit0..n ordinal = the explicit tie-break key |
| `tables` | table names, sorted |

Regeneration invariant: `seed → generator → export_to` executed twice yields
byte-identical `export/` and equal `export_hash`. This is the acceptance test.

## Consumer review — answered (LK-R3-M, 2026-12-13; folded into v1)

He read the draft through the schema table (82 lines) and answered the
questions below from the message summary; the file tail contained only these
questions and the out-of-scope list, so nothing was missed.

1. **Distinguishability: yes.** His reader keys on predicate/value *vocabulary*
   tokens, not id semantics — ids need only be unique and stable. Load-bearing
   fields: strictly increasing timestamps with stride >= 1s, per-record
   distinct predicate and value vocabulary, `seq` present. His compile path
   sorts by timestamp and his materialiser sorts refs by `record_id`, so the
   hard requirement is **ids unique within a table**; the `>=2 id shapes` rule
   is the anti-pattern guard serving that requirement.
2. **Byte-identical regeneration: yes — and in his lane it *is* the assertion.**
   His strongest invariants compare `export_hash` between clean and
   interrupted-and-resumed restores and require equality, so a hash mismatch
   for an unrelated reason (a stamped wall-clock field, an `f32` printing
   differently) would fail his proof with no memory defect anywhere. No
   additional ordering field beyond `seq` is needed on his side.
3. **Tables — named, not defaulted.**
   - **In:** `belief` (the Row source for materialise/reuse; all arms read it),
     `epistemic_claim` (claim-churn classification), `memory_item` (scope and
     holder visibility; model-replacement arm), `access_principal`,
     `access_credential`, `access_grant` (authorization-DECISION-survives-
     restore; schema-14 refusal of a role-less principal by name with zero
     rows written).
   - **Out:** `belief_revision` (permanently incompatible, D3 section 7 —
     including it invites someone to synthesise lineage) and the churn-heavy
     non-epistemic tables `receipt`, `bounded_receipt`, `bounded_cas`, `trace`,
     `bridge_intent` (diff noise; classified provably outside the Row space).
4. **`diff_snapshots` is not shipped**; the fixture must provide both exports
   (before/after) so the ChangeSet is derivable with no hidden state.

### Consumption risks pinned (from his review)

1. **Schema version must equal the tests' `NATIVE_SCHEMA_VERSION` (currently
   14).** A fixture generated at an older schema is refused by name — correct
   behaviour, misread as a fixture bug otherwise.
2. **The after export is regenerated from its seed**, never exported from a
   mutated store (see layout note above).

### Cross-lane seam check (required before either lane publishes)

On implementation, the produced before/after `export_hash` pair goes to
LK-R3-M. If his reader computes a different hash from the same pair, that is a
seam defect to catch before any paired result exists.

## Explicitly out of scope (v0)

- Any hosted/managed provisioning (D7: nothing purchased; deployment gate stays
  with Lucy).
- Durability policy for the remote lane (explicit deployment decision, never
  assumed by this fixture).
- Merging or modifying the LK-R3-M lane's fixtures.
