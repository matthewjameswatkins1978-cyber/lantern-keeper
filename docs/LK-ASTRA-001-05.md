# LK-ASTRA-001 • Checkpoint 5 — Selective evidence

Reproduce at 1765233e7126fb33946681e8e8276d1fff7c1974 on Node 24 from repository root.

    node bench/astra-partial.mjs

## A profitable log can hide an unprofitable hint

Following [Manski's partial identification treatment](https://www.sciencedirect.com/science/article/pii/S0888613X04001124), keep every completion consistent with observed outcomes. In 100 fixed cases, 16 of 20 visible cases benefit. A hit pays 5.4 and a miss costs 2.6. Visible mean +3.8, full mean anywhere from −1.32 to +5.08. No recalibration on that selected log resolves the sign. Even eight further successes prove little if someone picked those successes. This is a retrospective audit of an exogenous binary outcome, not causal evaluation.

## Compile a stopping rule offline

Assume the 80 hidden outcomes can be recovered independently from already authorized evidence. Draw one uniformly random ordering without replacement, inspect cumulative counts only at 4, 8, 16 and 32, stop at the first signed conclusion. Invert exact hypergeometric tails. Count all compatible continuations of each stopped prefix with integer arithmetic, across every possible hidden hit count from 0 through 80. Wrong direction means issuing a positive verdict for a negative cohort or vice versa. Unresolved outcomes do not count as correct or incorrect.

| Rule | Worst probability of wrong direction | Expected reads at 40 hidden hits | At 64 |
|---|---:|---:|---:|
| Reuse single-look 2.5% tails | 4.385% | 14.10 | 5.00 |
| Split across four looks | 0.610% | 20.67 | 7.86 |
| Design-specific 1.25% tails | 1.775% | 18.51 | 6.77 |

The last cutoff was explored after seeing the conservative result, then exhaustively checked for this exact population design. It is not a general sequential confidence rule. The runtime reader needs four rows, checked against all 64 valid sample/count combinations.

| Read so far | Positive at or above | Negative at or below |
|---:|---:|---:|
| 4 | 4 | — |
| 8 | 5 | — |
| 16 | 8 | — |
| 32 | 11 | 2 |

Otherwise continue, then abstain at the cap. A caller must preserve sampling provenance and prior stopping state. A count alone cannot establish either. No positive verdict grants authority. At 16 hidden hits the calibrated rule still spends 31.79 reads on average. If another cohort is identical and each read costs two units, expected net gain there is −63.65 relative to ignoring the hint. Statistical confidence and economic value are separate questions. Compiler and compute costs are outside this price.

## Handoff

For any future replay, preserve the complete eligible denominator, feedback visibility and reason for missingness. Never silently replace a sampled inaccessible outcome with an easier one. Without independent recoverability or justified randomization keep the deterministic interval. A census of the past still cannot identify future drift. Recompute the design when prices, cohort, look schedule or observation semantics change.

Continuation for Astra: test whether a decision-specific bound can retire a costly audit before sign identification when no remaining outcome can justify its price. Include the effect of correlated errors across many hints. No live sampling, storage or contract change in this work.
