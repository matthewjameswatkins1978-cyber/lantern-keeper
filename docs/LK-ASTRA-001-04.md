# LK-ASTRA-001 • Checkpoint 4

Parent 4677506cb7ad23b98d38ba8333ca2daf51099d68. Reproduce at 0b9f63cd1a18821cecc668a0379cfbab57f5adc2 with Node 24.

    node bench/astra-wake.mjs
    node bench/astra-budget.mjs
    node bench/astra-shield.mjs
    node bench/astra-lag.mjs
    node bench/astra-delay.mjs

## The missing variable is how soon ordinary work will teach the same thing

Count d decisions sharing an unknown condition **before** fresh feedback arrives. In astra-delay two equally likely transformations copy or invert the same six observations. An earlier labeled trial identifies the previous transformation. The current one persists with probability p. Both possibilities have identical current prefixes. A correct hint saves 5.4 probe equivalents and a wrong one loses 2.6. The best immediate local policy earns 1.4 per decision in expectation. Randomizing cannot improve this linear payoff. One fresh result identifies the transformation for subsequent jobs.

For a fixed policy trusting the previous polarity, savings over this optimal local baseline are d(4p − 2.7) − 2. A perfect test saves 1.3d − 3. Sending one ordinary job and waiting saves 1.3(d − 1) minus delay cost. Formulae are specific to these prices, full feedback and symmetric worlds. The executable enumerates all 64 prefixes, both old polarities and both transitions. Fees bundle acquisition and validation. Comparison computation is unpriced here.

* At p=.98 the old rule loses .78 for d=1, gains 1.66 for d=3 and 5.32 for d=6. At six, free waiting gains 6.50. Waiting costs above 1.18 favor the rule.
* At p=.8 and d=6 the test wins among immediate choices. A conservative lower bound of .95 also favors testing over trusting a .98 point estimate.
* Predicting .98 when persistence is .5 loses 6.20 at six. Predicting .98 under total reversal loses 18.20. Known reversal instead gains 5.80 by inverting. Reliability belongs to the relation between environments.

This establishes an advantage within the paired model. It does not establish the prevalence of these regimes. Ordinary observations must be authorized and informative. Never schedule an unsafe action to manufacture feedback.

## When old knowledge obstructs discovery

astra-shield holds current suffix, initial activation and budget fixed. Compare a four-bit context learner to the same learner with previous counts. Across all 225 ordered pairs of six-step patterns with two hits, raw carryover lost 32.972 on average even with free comparison. Capping prior weight at two examples and charging comparisons lost 1.101. A ten-unit relative loss budget raised that mean to +1.101 but lost 3.803 on noisy controls. A post-hoc rule querying the prior after one local hit improved the periodic mean to +3.116. Relaxing the local threshold alone gained **8.320**. On noise both lost. Prior training is sunk. The local-only comparison has no prior lookup fee.

astra-lag compresses six adjacent-hit sources into a delay selected from 1–12. Both six and twelve fit. Choosing six scored 127.16 on nine other spacing patterns vs 125.333 for local inference requiring two cycles. Early local induction scored 130.356. Period-nine drift yielded −2.498 for retirement alone and 120.147 with a local fallback. Local induction is deliberately given free search. The experimental signal is too weak to recommend carrying a period rule. No far-transfer claim.

## Paying for mistakes and recovery

astra-wake uses a clipped cumulative gain statistic related to [CUSUM](https://www.itl.nist.gov/div898/handbook/pmc/section3/pmc323.htm). The offline two-state recurrence with opening cost h reduces to score = clamp(score + gain, 0, h), accumulating overflow above h as profit. Verified against all schedules for 2,187 length-seven ternary streams. The online use of those thresholds is heuristic. With a 12-event burst the monitor gained 40.08 vs −12.40 for cooldown. A repeating two-hit trap lost 184.92. Restart charges were omitted in the first draft cf64dca and corrected in f6d57e0. Use the latter or newer.

Two different guarantees matter. astra-budget reserves rent, opening and worst loss before spending against no consultation. A 20-unit floor stopped the trap but missed a later recovery. Checked 40,960 short stream/budget/policy combinations. astra-shield instead tracks marginal income against a clean learner. Reserve comparison cost, maximum disagreement loss and one restart to return to the clean policy. When agreeing, any previous difference in activation costs at most that restart. By induction every prefix stays within the relative budget. The clean learner itself can lose. This relies on bounded costs, settled gains, identical exogenous feedback and feasible resynchronization. It does not cover unobserved counterfactuals or irreversible state changes.

## Handoff and continuation

Before a pilot, record the decision, the shared premise, the next authorized feedback event, how many choices precede it, and whether they can wait. Compare fresh learning, retained experience, verification and waiting under identical evidence access. Charge stale advice, monitoring and return costs separately. Reject any recommendation whose advantage disappears against the stronger local arm. Preserve policy revision, price assumptions and negative controls. Do not infer token or wall-time savings from probe units.

Next research target: partial feedback. Construct indistinguishable logs under selective observation, bound the unidentified gain, and test whether small independent audit samples change decisions. Keep this offline until the observation and authority boundaries are specified.
