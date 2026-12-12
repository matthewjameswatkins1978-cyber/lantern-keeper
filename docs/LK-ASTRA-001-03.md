# LK-ASTRA-001 • Checkpoint 3

Parent c87103296b61b250cf6288bab27d2f7c7ae54943. Executables at d84aac158ebb51c29c3f82943cdb8ca2f212ab91. From the repository root with Node 24 run each independently.

    node bench/astra-refine.mjs
    node bench/astra-replay.mjs
    node bench/astra-questions.mjs
    node bench/astra-history.mjs
    node bench/astra-lesson.mjs

## Preserve the distinction required by the downstream decision

The best immediate Lantern opportunity is deciding **whether to seek evidence** separately from explaining a verdict. In fixtures/adaptive-lesson/lesson-applicability-v1.json all 11 cases fit every priority order of version, facts, observed failure and cues. A cheap lookup learned from these alone gave a wrong reason on 68/72 compound cases while making zero false offers. For the offer bit, failure → cues → facts → version costs 52 vs 116 units on the fixture and 100 vs 620 on the compound set, using assumed acquisition costs 1,1,2,8. Preserving reasons requires more information. Only 1/27 generated unknown-version combinations could become offerable by learning a matching version alone. These are counts over combinations, not workload frequencies.

We modeled the priority in lighting-core/src/adaptive_lesson.rs assess for this valid, fresh, fixed-name, verified lesson. Compound cases are a cross product of observed field categories, labeled by that model. Rust was not executed. No product bug inferred. Four balanced pair queries identify the modeled priority among 24 candidates, worst five over all orders. A competing simulator agrees on every pair and changes 48 higher-order answers. Keep higher-order challenge cases. Where the actual predicate is available, use it directly.

**Handoff to Mimo.** In a scratch harness call assess on compound contexts, preserve reason and review status, and price only genuinely external observations. Shadow a probe suggestion when changing that observation can affect the requested output. A withheld offer cannot stand in for NeedsReview, an explanation, or authorization. Never drop validation, scope, source or freshness checks. Include missing failure plus unknown version and exception plus partial cues. Compare against always asking for the first reported missing field.

## Refining locally

Inspired by [CEGAR](https://web.stanford.edu/class/cs357/cegar.pdf) and [predicate invention](https://rohanchitnis.com/papers/2023-AAAI-predicators.pdf), refine only a colliding pending-count bucket. This is finite supervised separation, not formal CEGAR. Enumerate 16 equality predicates and three event tests, then subsets up to size two. No raw-ID memorization. The object-membership oracle is hidden. Clock alone failed 9/28 reset challenges. Clock plus region (3), receipt comparison (5) and grant since issue (7) each classified 111/111 new histories. Trace-ID lookup covered none. Missing snapshot left history usable. With no distinguishing channels all 111 defer. An extra wrap stress produced six false accepts for the cheap conjunction and none for the others. History assumes a trustworthy index from the presented ticket to its issuance and a complete suffix. That index can itself be expensive or unavailable.

Use only validated distinctions in the relevant environment. On the retired stress set, with compilation 12, deferral 8 and hard exclusion of observed errors, one use favors deferral, 100 favor receipt. For advisory predictions alone, charging 1 vs 100 per error reverses the cheap conjunction's ranking. These are illustrative prices. No statistical safety guarantee follows.

## Compressing experience into questions and state

[Active feature acquisition](https://proceedings.neurips.cc/paper/2018/hash/e5841df2166dd424a57127423d276bbe-Abstract.html) and [stochastic Boolean evaluation](https://arxiv.org/abs/1303.0726) motivate minimizing paid observations. Require unanimity of compatible simulated states. Missingness influences prices and ordering only. Dynamic programming explored 32 nonterminal states and compiled seven reachable records. Mean acquisition 6.184 tied the best of 24 fixed orders. A deliberately correlated outage stress after that tie favored adaptation (7.025 vs 7.570, ten records). Traffic shifts can reverse the advantage. Compiling is worthwhile only if repeated savings cover preparation. On 1,248 current-job publication checks with missing fields, 186 deferred and the rest agreed. This transfers the same event algebra. Reusing a build artifact by content has a different objective. Testimony that contradicts the modeled channels is outside the support. Do not trust early exits without validated input contracts.

[McCallum's history-sensitive identification](https://proceedings.neurips.cc/paper_files/paper/1994/file/d2ed45a52bc0edfa11c2064e9edee8bf-Paper.pdf) and [Angluin's L*](https://people.eecs.berkeley.edu/~dawnsong/teaching/s10/papers/angluin87.pdf) suggest a stronger key for resumption. Histories agree when their possible **future** decisions agree. A suspended token and a cancelled one both fail now. After any number of unrelated events, resume separates them. No fixed recent window suffices. With a simulator, 151 cached membership questions and two counterexamples (SG, GCGR) identified a minimal five-state monitor. Reachable product search checked equivalence against a separate finite transition table. Learned suffixes distinguish all state pairs. One known-length gap propagates possibilities, an unfamiliar event abstains. Grant replay differs from a fresh attempt. Store a derived state only with entity binding, event frontier and rule revision. Preserve source events for correction. The teacher and finite alphabet are supplied, not discovered from logs.

## Pricing the decision to consult

Replay uses 16 seeded synthetic streams, 32 warmup events and 352 scored decisions each. Estimate frequencies from previous outcomes with half-count smoothing. Full feedback, one target and unit failed probes. No real agent traces. Only past labels enter decisions. Opening, reads, verification, directory preparation, tracking, estimation and scoring have explicit assumed prices. The meter models operations, not wall time, token use or model effort. Baseline never consults and saves zero.

| Realized mean net saving | Stable | First 32 after drift | Settled | New opportunity |
|---|---:|---:|---:|---:|
| Threshold | 2.702 | −0.745 | −0.097 | −0.095 |
| One step | −0.210 | −0.199 | −0.139 | −0.173 |
| Two steps | 3.176 | −1.718 | −0.235 | 0.079 |
| All 25 plans | 2.744 | −2.150 | −0.667 | −0.357 |
| Adaptive depth | 2.696 | −1.983 | −0.259 | −0.227 |
| Two steps, skip 15 after nonpositive forecast | 3.176 | −1.591 | −0.018 | 0.102 |

Two steps forecast +0.670 immediately after drift. A 128-event window predicted +2.284 and realized −2.931. Even choosing no hint repeatedly costs money. Skipping evaluations helps here but can hide a return to usefulness. Prices, distributions, window and cooldown are experimental. Exhaustive means both prefix orders within this menu only.

**Continuation.** Test an inexpensive change detector against cooldown, including short opportunities hidden entirely in a sleep interval. Learn whether it is worth waking from passive authorized outcomes. Preserve a no-consult arm and measure the price of passive feedback. Keep the offline compiler separate from the runtime reader. These experiments support a decision-specific value of information hypothesis under explicit costs and a bounded world model. They do not establish agent gains or a production schema.
