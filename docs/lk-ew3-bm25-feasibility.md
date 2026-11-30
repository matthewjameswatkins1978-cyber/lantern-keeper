# LK-EW3 — BM25 / analyzer / exact-identifier feasibility (29 November 2026)

Status: **feasibility and labelled measurement only** — the independent half of
EW3. No product code changed, no schema shipped, no dependency added, nothing
deployed. Branch `lk/ew3-bm25-feasibility`, base `master` @ `91596b8`
(SurrealDB 4.0.1 / SurrealKV 1.4.0).

Files are new only; `crates/lighting-store-surreal/src/memory_store.rs` is
EW1's path and was **not** touched. The baseline is *replicated* from the
shipped query so the comparison is against what exists:

```sql
SELECT * FROM memory ... content CONTAINS $phrase
ORDER BY importance DESC, confidence DESC, known_at DESC, id ASC   -- no LIMIT
```

## Measured (isolated embedded store, synthetic labelled set)

`cargo test -p lighting-store-surreal --test bm25_retrieval_feasibility -- --nocapture`

```text
case      bN  bHit  bT1 |   mN  mHit  mT1 |   eN  eHit  cue
dc-01      0 false false |    1  true true |    0 false  copper heron shelf nine
dc-02      0 false false |    1  true true |    0 false  chisels north drawer
dc-03      1  true true |    1  true true |    1  true  Pochade
dc-04      0 false false |    1  true true |    0 false  garreg goch silff
dc-05      1  true true |    1  true true |    0 false  2026-11-23
dc-06      2  true false |    2  true false |    0 false  heron
dc-07      0 false false |    0 false false |    0 false  crimson boulder
dc-08      0 false false |    0 false false |    0 false  zebra giraffe
dc-09      0 false false |    0 false false |    0 false  around the 23rd

summary: cases=9 positives=6 negatives=3 baseline_hits=3 bm25_hits=6
         baseline_rows=4 bm25_rows=7 exact_false_positives=0
```

- **Baseline 3/6 hits; BM25 6/6.** The three baseline misses are the
  whole-phrase substring cases (`copper heron shelf nine` is not a substring of
  `The copper heron is on shelf nine.`).
- **All three negative cases abstain in every lane** — no lane invents a hit.
- **Exact title/ID lane: 0 false positives** and resolves a real title.
- BM25 rows stay bounded (`LIMIT $k`, 7 rows across 9 cases).

Scope composition is proved separately (`bm25_lane_respects_exact_scope_filter`):
the same text in two scopes returns exactly one document per scope, because the
FTS match and the indexed scope filter compose in one statement.

## Engine facts found by running 4.0.1, not by reading about it

1. **A FULLTEXT index takes one column.** `DEFINE INDEX ... FIELDS title, body
   FULLTEXT ANALYZER x BM25` fails with
   `Parse error: Expected one column, found 2`. A BM25 lane therefore needs
   either a single indexed projection column (title + body concatenated at write
   time, what this harness does) or one index per field with per-clause scoring.
2. **Statement-level errors are silent through `.await?`.** A failed `CREATE`
   looked exactly like an empty corpus until `.check()?` was added. Any future
   DDL or write through the raw query API must check, or a broken write reads as
   "no data".
3. Analyzers are **defined**, not built in: `DEFINE ANALYZER name TOKENIZERS
   blank,class FILTERS lowercase;` then `FULLTEXT ANALYZER name BM25`, with
   `field @1@ $q` and `search::score(1)`.

## Recommendation: KEEP as a candidate lane, with wiring conditions

The labelled evidence supports continuing — the gain is exactly where the
shipped baseline is weakest (multi-word, non-contiguous cues) and it costs no
false positives on negatives. Conditions before this becomes product behaviour:

1. **Index DDL belongs to store bootstrap**, so a logical export/restore rebuilds
   it. Export is logical records and `schema.rs` is deliberately minimal today;
   an index that exists only on the live instance is a silent restore regression.
2. **Production wiring touches `memory_store.rs`**, which is EW1's file. Sequence
   it after EW1 merges, with one writer: add the `searchable` projection, the
   analyzer/index DDL, and the BM25 candidate lane behind the existing trait.
3. **Keep the exact lanes exact.** Substring/identifier preference must survive:
   BM25 alone reorders single-token cues (`dc-06` has no top-1 agreement in
   either lane), so a future `BM25 ∨ exact` blend is a design decision that needs
   its own measurement — not something to inherit from this harness.
4. **Hosted D1 FTS5 stays untouched** until an isolated recovery proof exists, per
   the EW3 contract. This measurement is native-only.

## What this does **not** prove

- Scale: 7 documents, not production-sized corpora. No latency, scan or memory
  numbers at volume.
- No export/restore round-trip *with* the index (condition 1 above is unproven,
  and is the first thing to test when wiring lands).
- No analyzer quality beyond one Welsh case; no stemming/snowball evaluation.
- No fusion design with the lexical lane, and no claim that BM25 replaces it.

## Evidence

- `crates/lighting-store-surreal/tests/bm25_retrieval_feasibility.rs` — two tests
  (labelled comparison, scope composition), `.check()?` on every DDL/write.
- `crates/lighting-store-surreal/tests/fixtures/ew3-labels.json` — 7 synthetic
  documents, 9 cases; independent of the LK-12B pack so the two jobs share no
  files.
- `cargo fmt --all -- --check` clean; `cargo clippy -p lighting-store-surreal
  --all-targets -- -D warnings` clean.
