# LK-12B — held-out fetch+rank benchmark (measure first)

Status: candidate measurement + one measured fetch-selection change on
`lk/lk12b-heldout-bench`, reconciled onto `master` @ `92b023f`. No schema
change, no deploy, no provider, no spend. The native scoped soft-memory
lane (`compile_context_scoped`) is deliberately untouched — that
asymmetry is EW6's, not this slice's.

## Why this exists

`bench/deep-recall` (LK-12B fixture harness) measures the selection
layer over an already-fetched pool. It cannot see fetch misses: a gold
document excluded by the bounded LIKE fetch never reaches ranking, so
rank metrics stay silent about the largest failure class. This bench
measures ONE lane instead — the ordinary-note lexical lane — end to
end: shared pattern construction (`recall_query_patterns`, the worker's
own helper) → bounded scoped fetch (per-pattern quota shares of the
128 budget, unioned by id — the fetch the worker now ships, see below)
→ rank/pack — over a deterministically generated held-out corpus
(fixed-seed filler disjoint from every query vocabulary). The named
title lane (#37/#38), explicit alias lane (LK-12A) and fuzzy fallback
are absent here; hb-02's gold would be rescued by the title lane in
the full worker, which is why hb-07 (a non-title cue for the same gold)
exists.

## Measured results (introducing revision)

`cargo test -p lighting-store-d1 --test heldout_recall_bench -- --nocapture`

Ranks are 1-based. `fetched` is the raw quota-union row count captured
before ranking; scope is asserted on those raw rows.

| case | class | fetched | gold fetched | gold rank | top-1 | reading |
| --- | --- | --- | --- | --- | --- | --- |
| hb-01 | distractor-rank | 42 | yes | 1 | target | rich older target outranks 40 newer single-token distractors |
| hb-02 | distractor-fetch-cap | 42 | **no** | — | distractor | **reported miss:** all 140 carriers share every pattern, so each quota lane is filled by newer rows; gold never reaches ranking (title lane would rescue this exact title in the full worker) |
| hb-03 | paraphrase | 0 | no | — | — (abstain) | **reported miss:** query shares no substantive token with the gold; lexical path abstains honestly |
| hb-04 | multilingual-hit | 1 | yes | 1 | target | Welsh query vs Welsh doc recalls at rank 1 |
| hb-05 | multilingual-miss | 3 | yes (substring) | — | — (abstain) | **reported miss:** `%wal%` fetches the English "wall" doc, but the 3-char token scores nothing (prefix floor), so it is rank-dropped — fetch hits, ranking abstains |
| hb-07 | distractor-fetch-cap-nontitle | 33 | yes | 1 | target | non-title cue with one unique token: quota lane rescues gold at rank 1 (combined newest-first fetch missed it) |
| hb-08 | misleading-distractor | 2 | yes | 1 | target | newer token-repetition spam does **not** outrank the genuine holder under the current scorer |
| hb-06 | abstention | 0 | — | — | — (abstain) | absent terms abstain; no false positives (gated) |

Wrong-scope twin (newest row overall, other scope) never appears in the
raw fetched rows of any case, asserted per case before ranking.

## What the misses imply, and the one change adopted

1. **Per-pattern quota fetch adopted for the ordinary-note lane**
   (hb-07 rescued at rank 1; hb-01/hb-04 unchanged). The worker now
   fetches each pattern with an equal share of the same 128 budget
   (`recall_pattern_quota`, shared with this bench) and unions by id;
   saturation is disclosed via `lanes_capped` (`notes_capped`) exactly
   like a saturated combined fetch. No new index, no provider; at most
   eight bounded statements instead of one.
2. **The all-patterns-shared cap remains** (hb-02, reported not
   required): when every distractor matches every pattern, quota lanes
   fill with the same newer rows. Closing that needs score-aware
   selection (or the named title/alias lanes above), not a wider cap.
3. **Paraphrase and cross-language retrieval are absent, not weak**
   (hb-03; hb-05 fetch-hits by substring but scores nothing): with no
   shared-token score the path abstains, which is honest rather than a
   wrong answer. Closing this needs a semantic/multilingual index — a
   product and cost decision, explicitly not smuggled in here.
4. **Same-language lexical recall is strong** under distractor pressure
   (hb-01, hb-04) and token-repetition spam does not beat a genuine
   holder (hb-08): no ranking change is indicated by this data.

Gating: recalled cases (hb-01/04/07/08) and the no-gold abstention
(hb-06) are REQUIRED. Known positive misses (hb-02/03/05) are REPORTED
in the table and never fail the bench, so a future improvement flips
them visibly instead of being blocked by a stale assertion.
