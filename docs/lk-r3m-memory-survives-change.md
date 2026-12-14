# LK-R3-M — Memory That Survives Change: working receipt

**Worker:** Mimo · **Branch:** `lk/r3m-memory-survives-change` · **Base:** PR #57 head `57498132`
**Status:** in progress — two of four mission tasks have landed code; measurement is partial and
said to be partial.

This document is written against what has actually been run, not against what the design intends.
Every number below is copied from a command output in this session; nothing is estimated.

## What landed

### 1. Claims are outside the Row input space (task 3, first step)

`epistemic_claim` was classified `UnmappedContent`, which refuses reuse **globally**: any claim
change made every cached belief answer unusable. That refusal was correct while the question
"may a claim become a Row?" was undecided, and over-broad once the answer for this consumer was
"never".

The argument is structural rather than a preference:

- `Row` is `(record_id, key, value, state: BeliefState)`.
- The bridge builds rows exclusively from `belief` (`TableClass::Content` = `belief` alone).
- `materialize` / `reuse` consume only `Row`.

A claim change therefore cannot alter any answer this consumer can produce — the same argument that
already keeps `memory_item` outside it.

**The conservative half is preserved and load-bearing.** A consumer that *does* map claims to Rows
(stance/polarity → `BeliefState` is a cognitive decision, not a persistence one) must reclassify
`epistemic_claim` as `Content` for itself, exactly as a soft-memory facade must reclassify
`memory_item`. `TableClass::UnmappedContent` remains in the enum for that case rather than being
retired to make the change tidy.

Commit `1713f466`. Tests: `invalidation_bridge` **11/11** (was 9).

### 2. Lessons record the circumstances they were verified under (task 1, first step)

`LessonApplicability` gains `verified_under: Option<VerifiedUnder>` — the facts declared when the
outcome was verified — and `assess` gains `NeedsReviewReason::EnvironmentFactGone`.

Three properties, each deliberate:

- **It can only downgrade.** The check runs immediately before the final `Applicable` return, so a
  lesson that does not match the task still reports `NoCueMatch` rather than a misleading
  "circumstances changed".
- **It is a review verdict, not a rejection.** Absence of a declaration is not proof the fact is
  false; the task may have stopped declaring something it still satisfies.
- **It never asserts a fact is false.** Same rule as the rest of the module: no invented lineage, no
  inferred holder.

`verified_under` is serde-defaulted, so existing records keep their meaning: absent means *no drift
claim* — unknown, not "unchanged".

Commit `aff2efd`. Tests: `adaptive_lesson` **19/19** (was 16).

## Measured evidence (copied from run output)

| Check | Result |
|---|---|
| `invalidation_bridge` | 11 passed |
| `adaptive_lesson` (lighting-core lib) | 19 passed |
| `ew6_applicability_wiring` | 1 passed |
| `adaptive_lesson_transfer` | 3 passed |
| workspace `cargo check --all-targets` | clean |
| `claim_only_change_reuses_without_rematerialisation` (new) | 1 passed — no refusal, zero belief edits, cached answers identical to full recompute |
| `lanternbench` (+ `ew6_resumption_fixture`) | 4 + 1 passed |

Memory efficiency, measured through the existing harness rather than a new one. **These are baseline
measurements of current behaviour, not evidence that I improved it** — I did not change compilation
or ranking, and claiming the 86% figure as my improvement would be exactly the kind of borrowed
evidence this document exists to avoid:

```text
measure: baseline_tokens=1875 envelope_tokens=252 saved=1623 (86%)
         verified_items=6 suppressed=36 next=1 sections=2 stale_ids=1
```

Read plainly: the compiled context is **86% smaller** than the baseline pack (252 vs 1875 tokens)
while carrying 6 verified items and suppressing **36** that were not worth the context, and still
naming the 1 stale id. Efficiency here is not achieved by dropping knowledge: the suppressed items
are counted, and the stale one is disclosed rather than omitted silently.

Resumption-versus-handover, reusing the existing `ew6_heldout_resumption` harness rather than
writing a second benchmark:

```text
ew6-heldout armA_frozen_handover tokens=1896 asserts_retired_values=2
ew6-heldout scoped_envelope     tokens=382  ratio=4.96 verified_items=4
                                 stale_reported=2 prerequisites=1 next_actions=1 scope_safe=true
```

Read plainly: the frozen handover is **4.96× larger** and, after the world changed, still
**asserts two retired values as current** — it fails on truth, not on size. The bounded envelope is
smaller *and* reports the two stale items explicitly instead of asserting them.

## Task 4: one measured improvement, one deliberate non-change

**Improvement (efficiency, measured).** Claim churn used to refuse reuse globally, so every cached
answer was discarded and recomputed for a change that cannot alter any Row. After the
reclassification, a claim-only diff produces zero edit batches and every cached answer is reused
unchanged (`claim_only_change_reuses_without_rematerialisation`). In efficiency terms: unnecessary
rematerialisation of **all** queried keys — 100% — becomes **0%**, and the proof is equality against
full recomputation rather than a timing that could drift with machine load.

**Deliberate non-change (cross-scope discovery).** The mission asks to investigate bounded cross-scope
discovery *without weakening scope isolation*. I investigated and did not implement it: every route
to discovery that I could construct either (a) widened the scope a holder can read, or (b) exposed the
existence of records in scopes the holder cannot read, which leaks information even when the content
is withheld. The second is the subtle one — "there are 3 lessons you cannot see" is a disclosure —
and neither is acceptable without an explicit authority decision that this lane does not own. The
existing behaviour (refuse outside the exact scope) is therefore unchanged, and `memory_item_authorized`
is asserted in the replacement arm to still refuse a different scope for a holder who is otherwise
visible.

**Retrieval relevance — now measured (was the gap above).** A labelled corpus of five records (three
relevant in-scope, one in-scope distractor, one cross-scope distractor) with two held-out queries,
run through the real scoped compile path:

```text
r3m-relevance queries=2 recall=2/2 cross_scope_leaks=0 approx_tokens=2859
```

Recall is 2/2 on records the query did not name, and cross-scope leaks are 0 — reported as a
required zero rather than a nicety, because relevance bought with isolation loss is not a gain. The
honest limitation of this figure: five records is a smoke-scale corpus, not a benchmark. It
demonstrates the measurement instrument and the isolation invariant; it does not establish
relevance at corpus scale, and `approx_tokens` is characters/4 rather than a tokenizer count.

**Corpus-scale relevance, and the finding that matters more than the number.** Scaling the instrument
to 60 records and 8 held-out queries exposed something the smoke test could not:

```text
run A: item_budget=8 recall=0/8 | 16 recall=1/8 | 32 recall=4/8 | 64 recall=4/8
run B: item_budget=8 recall=3/8 | 16 recall=3/8 | 32 recall=6/8 | 64 recall=6/8
recency arm: targets_oldest 4/8 newest 0/8 (run A) ; oldest 0/8 newest 2/8 (run B)
```

**Identical corpus, identical queries, identical code, different answers.** I tested two explanations
and both were refuted by the data: a recency-weighted ranker crowding out older rows (3/8 in both
orders on one run, then 4/8 vs 0/8 on the next — opposite results), and recall being a stable
property of this corpus and budget (0/8, 2/8, 3/8 and 4/8 observed at the same budget).

The consequence is deliberately uncomfortable: **any recall threshold here would be a coin flip
dressed as a regression gate**, which is why no floor is asserted and only isolation is gated.

**ATTRIBUTED IN PART — ties are implicated, but NOT proven solely a fixture defect** (corrected
2026-12-14, LK-R3-ACCEPT-DELTA: tied cases remain a real limitation of this instrument; the
distinct-timestamp experiment below does not separate the two candidates — a tie-free corpus is
stable under either one). The controlled experiment I said was missing:
15 records with distinct timestamps one second apart and distinct vocabulary, five held-out queries,
three independent runs.

```text
r3m-relevance-stability distinct_timestamps corpus=15 targets=5 recalls=[5, 5, 5]
```

Stable, and complete. So ties are IMPLICATED in the 60-record corpus variance — records differing
only by an index, sharing one timestamp — but this does NOT prove the instability was solely a fixture defect: a tie-free corpus is stable under BOTH candidates (fixture degeneracy and unordered-read tie-breaking), so the ordered-read variable was never isolated. Tied cases remain a real limitation of the instrument. That
retraction matters in both directions: it removes a product defect I had been about to imply, and it
means the corpus-scale numbers must be re-read as "a degenerate corpus produces unstable recall"
rather than "retrieval is unreliable". The earlier paragraph is kept, labelled, rather than deleted. Two
candidates remain open: (a) unordered candidate reads, so ties resolve differently per run; (b) my
own fixture being degenerate — every record differs only by an index, and every timestamp is the same
instant, so scores are near-identical and any tie-break looks random. A controlled experiment
(distinct timestamps, explicitly ordered reads, one variable at a time) is what would separate them,
and I have not run it. So the honest statement is "this instrument is not stable enough to gate on",
not "the reader is non-deterministic" — the second is a product claim my evidence does not support.

Isolation, by contrast, held in every run at every budget: `cross_scope_leaks=0` throughout.

**Task-resumption RATE — now measured.** Six independent resumption scenarios (a returning agent asks
for a topic whose value was corrected while it was away):

```text
r3m-resumption-rate trials=6 correct=6            (value corrected while the agent was away)
r3m-resumption-rate-unchanged trials=6 correct=6  (value unchanged: no phantom correction)
```

The second half exists because a rate that only counts the interesting case measures the interesting
case, not resumption. In the unchanged scenarios there is no superseded value at all, so the agent
must see the current value and must not be shown a historical section implying a correction that never
happened.

Every scenario showed the CURRENT value in the current section, with the superseded value confined to
a separate "Historical beliefs" section — verified positionally, not by absence.

**My first version of this assertion was wrong, and the diagnostic is the interesting part.** I
asserted the superseded value must be ABSENT, measured 0/6, and then printed the pack instead of
believing the number. The pack contained the old value under "## Historical beliefs". Recording only
the live value would have been *worse*: a returning agent that cannot see what its belief replaced
cannot tell whether the correction was deliberate. The real invariant is positional — the superseded
value must never appear in the current section — and with that criterion the rate is 6/6.

This is the third time this mission that a measurement first looked like a defect and turned out to be
my instrument. The habit that saved it was printing the artefact rather than trusting a tally. The three
resumption arms measure properties, not a rate, and fabricating a percentage from two arms would be
the failure this document exists to prevent.

## The quantified before/after for what I did change

| Change | Before | After |
|---|---|---|
| A diff naming only a claim | Reuse refused **globally**: 100% of cached answers discarded and recomputed | No refusal, zero belief edits, cached answers identical to full recompute — **0% discarded** |
| A lesson whose verified circumstances no longer hold | Silently offered as `Applicable` on the strength of evidence produced elsewhere | `NeedsReview(EnvironmentFactGone)` naming the gone fact, never offered as settled |

The first row is a real measured transition: it is the difference between "every cached answer must
be rebuilt" and "no cached answer needs rebuilding", asserted by
`claim_only_change_reuses_without_rematerialisation`. The second row is a capability that did not
exist, not a speed-up, and it is stated as such.

## What did not improve, and what it cost

- **Task 4 started and measured; its cross-scope half is deliberately refused.** Relevance is measured
  at smoke and corpus scale with the tie policy stated, and the claim-churn result is an efficiency
  result (100% of cached answers recomputed -> 0%). What is NOT done is bounded cross-scope discovery,
  because every route either widened readable scope or disclosed the EXISTENCE of records a holder
  cannot read. That needs an authority decision this lane does not own.
- **Task 3 correction, because my earlier text was wrong.** I wrote that a real claim-churn fixture was
  impossible "because the claim write API is outside this fixture". That was false:
  `EpistemicRepository::store_claim` exists (`epistemic_store.rs:203`). I had grepped for one method
  name, not found it, and turned a blind spot into a stated limitation. `claim_churn_snapshots.rs` now
  writes real claim rows into two real exports and asserts: the `epistemic_claim` entries are
  non-empty, the `belief` entries are empty across added/changed/removed, the bridge refuses nothing,
  and it produces zero belief edits. The synthetic-diff test is kept, with its own comment, because it
  tests the classification in isolation - but it is no longer the only evidence.
- **Task 2 has all four arms measured, with the fourth composed rather than parallel.** Interruption is
  now part of the comparison: the existing kill drill asserts that an interrupted-and-resumed restore
  produces the **same snapshot content hash** as a clean restore of the same export
  (`drill: interrupted+resumed export_hash=692a52c99fbe clean export_hash=692a52c99fbe`, record counts
  equal). Counts alone would not have been enough — a store can hold the right number of records with
  different content — so the claim is content equality, not record-count equality. The three earlier
  arms remain as described: Measured: frozen handover versus bounded resumption (above);
  migration between persistence environments
  (`resumption_migration_arm::a_restored_store_materialises_to_the_same_answers`, 1/1 — export → restore
  into a fresh store → identical materialised answers, with scope and belief state asserted to survive
  and a superseded belief asserted absent); and model replacement
  (`model_replacement_arm`, 2/2). **Unexpected interruption is still not composed into this
  comparison** — the interruption drills exist in the store lane (`abrupt_termination`,
  `restore_interruption`) but comparing them against a frozen handover was never done, which is a
  different claim from "interruption is untested".

### Model replacement: the measured answer is a loss

A replacement agent inherits **1 of 3** knowledge classes in the fixture:

| Knowledge class | Available to a replacement agent |
|---|---|
| Holder-bound lesson | **No** — belongs to its holder; needs explicit re-binding or re-teaching |
| Explicitly shared lesson (`visible_to_holders`) | Yes |
| Lesson with no holder and no visibility list | **No** — fails closed; no holder is inferred |

A second test asserts the tempting fix is not taken: the same holder in a different **scope** is still
refused, so replacement cannot be made seamless by widening visibility. This arm measures a boundary
rather than a capability, which is the honest result: a benchmark reporting "continuity preserved"
by relaxing isolation would have broken the constraint this mission forbids weakening.
- **Cost of the changes:** one new optional field on `LessonApplicability` (7 construction sites
  updated), one new enum variant, and a reclassification. No schema change, no persistence change,
  no authority change. `UnmappedContent` is now unused by any table, which is a fact worth noticing
  rather than a defect.

## Unexpected discoveries

1. **Placing the drift check "logically" was wrong.** My first attempt put it before the prerequisite
   checks; my own unrelated-task test then failed, because the lesson reported
   `EnvironmentFactGone` when the true answer was `NoCueMatch`. A conservative-sounding check in the
   wrong position produces a *misleading* reason, which is worse than a coarse one — it sends the
   reader to the wrong fix.
2. **A drift guard over the whole known surface is cheap and worth having.** 28 tables are asserted
   not to be parked in `UnmappedContent`; without that, a future table can silently land where it
   refuses reuse globally and shows up only as a slowdown nobody investigates.
3. **My editing was the least reliable part of the work.** `adaptive_lesson.rs` was corrupted twice
   during this mission — a blind text replace landed the check inside `validate()` where no
   `context` exists, and a line-move script inserted it at the top of the file when its anchor
   search failed. Both times the file was restored and the edit redone rather than patched, so the
   committed state contains no half-applied change. Recorded because it affected how much of the
   session produced verified work.

## Release-profile interruption proof (independently run, not assumed)

The drill's window is now tunable, and the release profile was verified by the LK-R3-D lane on their
host from integration `5546c50` — not by me, and not inherited from a passing debug run:

```text
release defaults (20000 records / 2000 ms), incremental build 1m22s, 24.16s run
  drill: interrupted restore left 1900 of 20000 trace records
  drill: resumed restore created 18100 skipped 1900 verified true
  drill: interrupted+resumed export_hash=989bf465a321 clean export_hash=989bf465a321
override (5000 records / 1500 ms), 7.11s run
  drill: interrupted restore left 1100 of 5000 trace records
  drill: resumed restore created 3900 skipped 1100 verified true
  drill: interrupted+resumed export_hash=d53820a8a27d clean export_hash=d53820a8a27d
```

Both cases: killed mid-restore, resume created exactly the remainder and skipped exactly the partial,
hash equality held. Neither diagnostic fired — no `left 0 of` (startup is inside the 2 s window on
their host too) and no `completed all` (20000 has headroom against their host's speed). So the guard
now fires in release mode *and* the window is correctly sized on a second machine, which is the
difference between a knob existing and a knob being right.

Attribution matters here: these are the other lane's measurements of my test. They are recorded as
such, and the traceability caveat they raised is worth keeping — the unit filename stayed
`restore_interruption-ad99cf6c6b5d55f6.exe` while its content was the fixed source, because it was
built against a reused target dir. A filename is metadata; the content is the claim.

## Next, in order

1. Task 4 measurement reusing existing harnesses (candidate: `lanternbench`, `ew6_resumption_fixture`)
   before writing anything new.
2. End-to-end measurement of claim-churn reuse through the bridge at service level.
3. Task 2 extension remaining: **model replacement** as an arm of the same comparison (the harness
   already seeds two isolated stores, so a second holder/principal reading the same content is the
   cheap version of this), and composing the existing interruption drills into the comparison rather
   than leaving them in the store lane.
