# LK-ASTRA-001 • Checkpoint 9 — When independently tested mechanisms disagree

Parent fa3359031dddfb010e14a333d8275244436648d8. Reproduce at d188ee5f1cb568c5e2da61965cd50fef7d8a019d with Node 24.

    node bench/astra-votes.mjs
    node bench/astra-review.mjs

## Identical diagnostics, opposite decisions

Following the probability-bounds approach of [Hailperin](https://fitelson.org/topics/hailperin.pdf), construct the complete joint error table. For each of two equally frequent truths and 1,000 cases, put t errors in the triple intersection, 10−t in each pair-only cell, t in each singleton and 970−t in the all-correct cell. Vary t from 0 to 10. All three mechanisms retain 98% accuracy, every pair is wrong together 1% of the time, and all eight visible vote counts remain identical.

There are always 60 disagreements. At t=0 majority is wrong on all 60. At t=10 it is right on all 60 but wrong on 20 unanimous cases. No amount of re-counting these observable votes resolves the ambiguity. Even a separate reviewer with 98% overall accuracy can leave 20 or 60 system errors depending on where its 40 errors occur.

For wrong answers priced at 100 and perfect verification at 5, enumerating 6,561 policies gives worst loss 4,000 without review and 2,200 with review. Reviewing two thirds of disagreements at random and taking majority otherwise also achieves 2,200 in expectation. The mixture at t=9.5 gives a matching lower bound over randomized vote-only policies. Requiring at most 2% conditional error for every automatically decided pattern instead forces review of every split, costing at worst 2,300 including consensus mistakes. These results assume the stated symmetric family and a perfect review channel.

## How much can targeted labels buy?

For the disagreement set alone, choose between reviewing another uniformly drawn unresolved case at cost 5 and deciding the remaining suffix by majority or minority. Each wrong case costs 100. Bellman recursion uses a uniform prior over possible total majority errors T. Forward enumeration independently confirms mean cost. The hard cap is the maximum remaining error fraction over all feasible T at each stop.

* T in multiples of six with a 2% cap costs 284.60 on average vs 300 for full review. Allowing every integer T restores full review. Dropping the cap in the dense model costs 296.02 on average and up to 332.42.
* Just one true error outside the coarse support can cost 741.67 in expectation. An observed exception can falsely imply five more. Abstaining on unseen input keys cannot catch this.
* If each of six groups of ten has exactly the same quota, fully review one group then stop each other group when either quota is reached. Mean 39.80 reviews over eleven equally weighted quotas. Checked all 1,024 within-group binary orders. Six errors concentrated in another group violate this assumption despite a permitted aggregate count.

These are synthetic loss units. Label acquisition, compiler runtime and human costs are distinct. No inference about real reviewers.

**Handoff.** Track the exact decision and disagreement pattern, shared source IDs and label visibility. Compare against the best single mechanism and full independent review. Measure review quality on the routed subset. Never infer independence, equal quotas or authority from identical success rates. Next test deterministic provenance sharing and contradiction propagation without relying on empirical error independence.