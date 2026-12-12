# LK-ASTRA-001 • Checkpoint 8 — Future ranking certificates

Parent 71a9b010ec388d901646ec67633137f6c1ef962b. Reproduce at 5cc2ef23d05e44ed1503c40692bcd1c92898e3cd using Node 24 from repository root.

    node bench/astra-rank.mjs
    node bench/astra-inherit.mjs
    node bench/astra-band.mjs

## A smallest sufficient candidate set under explicit assumptions

For a fixed authorized universe, binary features, additive scores, fixed total tie order and independently variable weights in closed intervals, evaluate each row at its own best corner. Set matched weights to their maxima and other weights to their minima. Retain the row iff its rank there is at most k+r, where up to r distinct records may disappear before a top-k query.

Proof. Against every rival the score difference has nonnegative coefficients on matched features and nonpositive coefficients elsewhere. The same corner simultaneously maximizes every pairwise difference. Hence every rival still ahead must always be ahead. If k+r rivals remain ahead, r removals cannot make room. Otherwise removing just enough predecessors makes the row necessary. This proves inclusion minimality among sets of original candidates serving all allowed futures. It is not a lower bound on bits or on compressed programs. The union across declared objectives works by the same necessity argument.

This specializes the established [k-skyband](https://onlinelibrary.wiley.com/doi/10.1155/2015/657431) idea. No novelty claim. Arbitrary counts break simultaneous maximization. Coupled weights can make a corner unreachable, retaining an unnecessary candidate. Unanticipated objectives and wider bounds require discovery outside the packet.

For 15 four-bit candidates, top two and two deletions, upper weights 2 and 8 with lower 1 required eight and eleven rows respectively. The programs performed 19,360 comparisons against full ranking, including all removal sets up to two. They also build necessity witnesses. Shards may prune locally at depth k+r then deduplicate and prune globally under the same contract. A row with enough local predecessors also has enough global ones. A discarded predecessor itself has enough retained predecessors by transitivity. Two copies of one ID do not count twice. Contradictory copies must be resolved before pruning can hide them. Rights changes are not ordinary deletions.

## Fixture evidence

The fixed baseline memory search in lighting-service/src/epistemic_ops.rs counts query-token substring hits. No corpus-weight drift there. We used the lexical stop list and five real task queries plus five unarchived records in fixtures/adaptive-lesson/lesson-corpus-v1.json. The stress score is deliberately experimental: positive integer inverse frequency in a separate authorized reference corpus. Candidate membership stays fixed. Rank checks use stable index ties. The future-union study additionally uses salience. No Rust service, downstream lesson eligibility or agent behavior is measured.

| 12,150 checks each | Changed order or membership | Simple margin reused | Union bound reused | Exact reuse |
|---|---:|---:|---:|---:|
| Fixture | 945 | 7,723 | 10,962 | 11,205 |
| Added singleton and adjacent-pair competitors | 5,408 | 4,536 | 4,536 | 6,742 |

First recompute the selected order. Bound each challenger's score by the former best outsider plus all positive weight changes, optionally restricted to tokens present outside. Require strict separation. If inconclusive, compare maximal outsider masks with the new cutoff. A strict subset loses under positive weights. Keep the earliest duplicate. This certifies ordered IDs only, never stale scores or rendered evidence.
Maximal masks reduced 187 outsider appearances to 57 under stress, four to four on the fixture, and 69 to 69 for an antichain. Independent full enumeration across future weights [1,8] required **all five** real candidates even for top one without deletions. The current top-one union needs four. Do not deploy this cache on the strength of these logical counts.

## Cost of inheritance

The compiler can attach one retained superset ID per source row. Verification costs one inclusion test per row plus membership and tie checks. It also requires the recipient to possess the complete trusted input. A valid proof may retain everyone. Missing source rows, stale local inputs or a new zero-weight tie invalidate assumptions. Example-only agreement on equal weights missed an immediate reversal.

For all 255 nonempty eight-bit masks in ascending order, construction used 2,046 inclusion tests and 246 pointer hops vs 255 verification tests with a 1,050-byte JSON proof. Reverse order needed only 254 tests. On 70 mutually incomparable masks verification used 70 vs 4,830 construction tests but saved no scoring. Hash deduplication and a local Boolean superset transform provide stronger alternatives. Counts exclude serialization, memory traffic and actual machine timings.

**Handoff.** Mimo should first measure distinct masks, full query lifetimes, eligibility changes, and total-order stability. Keep fixed-weight search local. Only shadow bounds where scores actually drift. Recheck scope and permissions before every read. Recompute on incomplete deltas, unmodeled features or a changed scoring contract. Never prune durable evidence. Next investigation: can capabilities exchange a smaller proof than a per-record witness when they share an independently verified index?
