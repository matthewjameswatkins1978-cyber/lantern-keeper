# LK-12B — held-out fetch+rank benchmark (measure first)

Status: candidate measurement on `lk/lk12b-heldout-bench`, based on
`master` @ `e167b9e` (#39 + #40 merged). No schema change, no deploy, no
new retrieval machinery, no spend. The native scoped soft-memory lane
(`compile_context_scoped`) is deliberately untouched — that asymmetry is
EW6's, not this slice's.

## Why this exists

`bench/deep-recall` (LK-12B fixture harness) measures the selection
layer over an already-fetched pool. It cannot see fetch misses: a gold
document excluded by the bounded LIKE fetch never reaches ranking, so
rank metrics stay silent about the largest failure class. This bench
measures the whole hosted path instead — worker-style pattern
construction → bounded scoped fetch (cap 128) → rank/pack — over a
deterministically generated held-out corpus (fixed-seed filler disjoint
from every query vocabulary).

## Measured results (introducing revision)

`cargo test -p lighting-store-d1 --test heldout_recall_bench -- --nocapture`

| case | class | fetched | gold fetched | gold rank | top-1 | reading |
| --- | --- | --- | --- | --- | --- | --- |
| hb-01 | distractor-rank | 42 | yes | 0 | target | rich older target outranks 40 newer single-token distractors |
| hb-02 | distractor-fetch-cap | 128 (cap) | **no** | — | distractor | **identified miss:** 140 newer phrase-carriers fill the cap; the older gold never reaches ranking |
| hb-03 | paraphrase | 0 | no | — | — (abstain) | **identified miss:** query shares no substantive token with the gold; lexical path abstains honestly |
| hb-04 | multilingual-hit | 1 | yes | 0 | target | Welsh query vs Welsh doc recalls at rank 1 |
| hb-05 | multilingual-miss | 0 | no | — | — (abstain) | **identified miss:** Welsh query vs English-only doc shares no token |
| hb-06 | abstention | 0 | — | — | — (abstain) | absent terms abstain; no false positives |

Wrong-scope twin (newest row overall, other scope) never appears in any
fetched/ranked set, asserted per case.

## What the misses imply (before any machinery)

1. **Fetch cap is the binding constraint for broad queries** (hb-02).
   The named-document lanes (exact title #37/#38, explicit alias LK-12A)
   already rescue *named* targets from this class; unnamed broad queries
   remain exposed. Any fix must widen candidate *selection* (e.g.
   per-token quota lanes), not the raw cap, and needs its own measured
   proof — not in this slice.
2. **Paraphrase and cross-language retrieval are absent, not weak**
   (hb-03/hb-05): with zero shared tokens the lexical path returns
   nothing, which is at least honest abstention rather than a wrong
   answer. Closing this needs a semantic/multilingual index — a product
   and cost decision, explicitly not smuggled in here.
3. **Same-language lexical recall is strong** under distractor pressure
   (hb-01, hb-04): no ranking change is indicated by this data.

Expectations in the test are pinned to these measured outcomes, so a
future change that flips a miss (or regresses a hit) fails loudly and
names the case.
