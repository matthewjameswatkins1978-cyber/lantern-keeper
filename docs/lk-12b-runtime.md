# LK-12B — native ranked recall runtime (30 November 2026)

Status: runtime slice on `lk/12b-runtime`, based on master `928e022` with three
reviewed chains merged (EW1/EW2/EW5/EW4 `4f29f35`, EW3 evidence `1396f96`, DDL
statement guards `f7e27d1`). Native SurrealDB/KV only. No hosted D1 change, no
deploy, no schema migration of production data, no alias or graph runtime.

## What this slice adds

One bounded ranked read on the native store, built so that the release's claims
are structural rather than asserted:

1. **Bootstrap owns the index.** The analyzer (`lantern_ws`: blank,class +
   lowercase), the `searchable` projection field, the `memory_fts` FULLTEXT BM25
   index and a backfill for pre-existing rows all live in the same migration
   block, every statement `IF NOT EXISTS`. A restore replays bootstrap, so the
   lane comes back from DDL; a definition in a query path would lose it silently.
2. **Rejections surface.** `migrate()` now runs the same `take_errors()` guard
   the receipt and authority stores use, so a rejected `DEFINE` fails loudly. A
   silently rejected index is indistinguishable from an empty corpus, which is
   exactly how EW3's first attempt looked healthy while answering nothing.
3. **Writes carry the projection.** `store()` writes `searchable` on every
   write, because `SCHEMAFULL` rejects unknown fields and an index over an
   unwritten projection indexes nothing.
4. **One predicate block.** `scoped_predicates()` builds the status / `as_of` /
   `project_id` filters for both the existing `search()` and both ranked lanes,
   so a ranking change cannot drift from scope. The EW4 invariant is a shared
   function here, not a promise.
5. **Exact-first, three lanes.** `search_ranked()` returns, in order: exact
   content equality (`Exact`), case-insensitive literal substring
   (`Identifier`), then BM25 for the remaining budget (`Bm25`). Duplicates are
   suppressed, the cap is `MAX_RANKED_ROWS = 64`, `truncated` is observed by
   fetching one row past each budget, and every hit discloses its lane.
   Enumeration stays `search()`'s job: this is a bounded read and must not be
   mistaken for the export contract.

## Combined acceptance on the blind fixture pack

`crates/lighting-store-surreal/tests/deep_recall_runtime.rs`, embedded
SurrealKV, the committed `bench/deep-recall` pack, comparator = the shipped
whole-phrase substring lane bounded to the same top-5:

```text
case    cues                           bN bHit   rN rHit  lanes
dc-01   copper heron shelf nine         0    0    1    1  [Bm25]
dc-02   chisels north drawer            0    0    1    1  [Bm25]
dc-03   pochade                         0    0    1    1  [Identifier]
dc-04   pochad                          0    0    1    1  [Identifier]
dc-05   pochaed                         0    0    0    0  []
dc-06   garreg goch silff               0    0    1    1  [Bm25]
dc-07   crimson boulder                 0    0    0    0  []
dc-08   2026-11-23                      1    1    1    1  [Identifier]
dc-09   around the 23rd                 0    0    0    0  []
dc-10   zebra giraffe                   0    0    0    0  []
dc-11   heron shelf                     0    0    1    1  [Bm25]
dc-12   long workshop ledger notes      0    0    1    1  [Bm25]

summary: recall_cases=8 baseline_hit@5=1 baseline_top1=1 ranked_hit@5=8
         ranked_top1=8 abstentions=4/4 baseline_rows=1 ranked_rows=8
```

Reading it honestly:

- The baseline recalls **1 of 8** cases because it matches one whole phrase as a
  contiguous substring. The ranked lane recalls **8 of 8 with gold at rank 1**.
- All **4 negative cues abstain on both lanes**. `pochaed` staying a miss is the
  point: the identifier lane is literal, so a transposition does not become a
  guess. Spelling tolerance is EW4's bounded fuzzy pass on the hosted surface;
  it is not smuggled into the native lane.
- Cost: 8 returned rows for 12 queries, capped at 5 per query. This is a
  fixture-scale measurement. It is a **local fixture gain** under the agreed
  vocabulary, not a system claim: the combined post-merge acceptance run on one
  fixture set is still the only thing that may be called a system gain.

## Scope and liveness, proven rather than assumed

The same test seeds a decoy holding identical words in **another project** and
asserts the scoped read cannot see it while an unscoped read can — otherwise the
fixture would prove nothing about the filter. It then supersedes that row and
asserts it leaves the active lane. A second test wipes the table, re-runs
bootstrap and re-seeds, proving the index is rebuilt from DDL rather than
surviving by accident.

## Limits stated, not implied

- **Fixture scale.** 12 documents. Latency and index size at production volume
  are unmeasured here and must not be inferred.
- **Whole-phrase exactness.** `Exact` requires the phrase to equal the stored
  content; a longer document never matches that lane, which is why BM25 and the
  identifier lane exist.
- **No hosted parity.** Hosted D1 keeps its own FTS5 shape untouched; no isolated
  recovery proof exists for changing it, so this slice does not touch it. Native
  features are not forced onto D1.
- **One engine version.** FULLTEXT takes a single column on SurrealDB 4.0.1,
  hence the concatenated `searchable` projection. A future engine with
  multi-column FULLTEXT would let this be simpler, not different.
- **`searchable` is not schema-versioned.** The bootstrap record's
  `schema_version` is written by several stores and last-writer-wins, so this
  slice deliberately does not bump it; the new statements are additive and
  idempotent instead. Worth fixing as its own ticket rather than pretending a
  shared counter is per-store.
