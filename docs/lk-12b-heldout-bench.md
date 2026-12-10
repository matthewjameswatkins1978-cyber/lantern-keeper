# LK-12B — held-out fetch+rank benchmark (measure first)

Status: candidate benchmark on `lk/lk12b-heldout-bench`, reconciled onto
current `master` (incl. merged #44). No schema change, no deploy, no
provider, no spend, and **no production selection change**: the worker's
ordinary-note fetch remains the single combined bounded fetch (the
default). A per-pattern quota method is retained only as an experimental
comparison inside this bench (QUAL-002 separation). The native scoped
soft-memory lane (`compile_context_scoped`) is deliberately untouched —
that asymmetry is EW6's, not this slice's.

## Why this exists

`bench/deep-recall` (LK-12B fixture harness) measures the selection
layer over an already-fetched pool. It cannot see fetch misses: a gold
document excluded by the bounded LIKE fetch never reaches ranking, so
rank metrics stay silent about the largest failure class. This bench
measures ONE lane instead — the ordinary-note lexical lane — end to
end: shared pattern construction (`recall_query_patterns`, the worker's
own helper) → production bounded scoped fetch (one combined statement,
cap 128) → rank/pack — over a deterministically generated held-out
corpus (fixed-seed filler disjoint from every query vocabulary). A
per-pattern quota variant is measured alongside as an experiment
(`quota-exp:` rows: union rows, statement count, overlap-dropped
duplicates, gold rescue). The named
title lane (#37/#38), explicit alias lane (LK-12A) and fuzzy fallback
are absent here; hb-02's gold would be rescued by the title lane in
the full worker, which is why hb-07 (a non-title cue for the same gold)
exists.

## Measured results (introducing revision)

`cargo test -p lighting-store-d1 --test heldout_recall_bench -- --nocapture`

Ranks are 1-based. `fetched` is the raw production-fetch row count
captured before ranking (1 statement); scope is asserted on those raw
rows. Quota-exp columns are the bench-only comparison's raw union rows,
statement count (= pattern count), overlap-dropped duplicates
(per-pattern rows read minus union rows — high overlap means
common-token patterns re-reading the same newer rows), and whether it
rescues gold to rank 1.

| case | class | prod fetched (1 stmt) | gold | rank | quota-exp rows/stmts/overlap | quota gold rank 1? | reading |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hb-01 | distractor-rank | 42 | yes | 1 | 42 / 4 / 3 | yes | rich older target outranks 40 newer single-token distractors; quota identical outcome at 4× statements |
| hb-02 | distractor-fetch-cap | 128 (cap) | **no** | — | 42 / 3 / 84 | **no** | **reported miss, both paths:** 140 carriers share every pattern (common-token case); quota re-reads 84 duplicates and still misses (title lane would rescue this exact title in the full worker) |
| hb-03 | paraphrase | 0 | no | — | 0 / 6 / 0 | no | **reported miss:** no shared substantive token; both abstain |
| hb-04 | multilingual-hit | 1 | yes | 1 | 1 / 3 / 2 | yes | Welsh→Welsh recalls at rank 1 on both paths |
| hb-05 | multilingual-miss | 3 | fetched, unranked | — | 3 / 3 / 0 | no | **reported miss:** `%wal%` fetches the English "wall" doc but the 3-char token scores nothing (prefix floor) — fetch hits, ranking abstains, on both paths |
| hb-07 | distractor-fetch-cap-nontitle | 128 (cap) | **no** | — | 33 / 4 / 64 | **yes — the one rescue** | non-title cue with one unique token: production cap misses, quota's unique-token lane rescues gold at rank 1, at 4 statements and 64 overlap-dropped rows |
| hb-08 | misleading-distractor | 2 | yes | 1 | 2 / 3 / 4 | yes | newer token-repetition spam does **not** outrank the genuine holder under the current scorer, on either path |
| hb-06 | abstention | 0 | — | — | 0 / 3 / 0 | no | absent terms abstain; no false positives (gated) |

Wrong-scope twin (newest row overall, other scope) never appears in the
raw fetched rows of any case, asserted per case before ranking.

## What the misses imply (production default unchanged)

1. **Quota fetch is measured evidence, not adopted selection.**
   It rescues exactly one class — a target with a unique token crowded
   out by newer common-token carriers (hb-07: 33 union rows via its
   unique-token lane, rank 1) — at the cost of up to 8 statements
   instead of 1 and overlap-duplicate reads (hb-02: 84 dropped of 126
   read; hb-07: 64 of 97). It does not rescue the common-token case
   (hb-02), does not change hb-01/hb-04/hb-08 outcomes, and does not
   create false positives on abstention cases. Whether that trade is
   worth production adoption is a qualification decision for the
   reviewer; this PR does not ship it.
2. **The all-patterns-shared cap remains in both paths** (hb-02,
   reported not required): when every distractor matches every
   pattern, any newest-first bounded fetch fills with newer rows.
   Closing that needs score-aware selection (or the named title/alias
   lanes above), not a wider cap or a quota split.
3. **Paraphrase and cross-language retrieval are absent, not weak**
   (hb-03; hb-05 fetch-hits by substring but scores nothing): with no
   shared-token score the path abstains, which is honest rather than a
   wrong answer. Closing this needs a semantic/multilingual index — a
   product and cost decision, explicitly not smuggled in here.
4. **Same-language lexical recall is strong** under distractor pressure
   (hb-01, hb-04) and token-repetition spam does not beat a genuine
   holder (hb-08): no ranking change is indicated by this data.

Gating: recalled cases on the production path (hb-01/04/08) and the
no-gold abstention (hb-06) are REQUIRED. Known positive misses on the
production path (hb-02/03/05/07) are REPORTED in the table and never
fail the bench; the bench-only quota comparison is likewise reported,
never gated. A future adoption flips hb-07's production row visibly
instead of being blocked by a stale assertion.
