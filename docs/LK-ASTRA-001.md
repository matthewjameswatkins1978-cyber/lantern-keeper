# LK-ASTRA-001 • Research checkpoint 1

Reproduce at 55db7a2e57f80051720fcb54c710a5894835078b with Node 24, from repository root.

    node bench/astra.mjs
    node bench/astra-controls.mjs

Read against master 9ec43a0, DeepSeek 0975cb6 and Mimo c9bd810. PR #51 open at inspection. Deterministic synthetic controls only. No database, agent or production retrieval measurements.

## What makes memory pay?

A verified hint can reorder expensive probes. For a hidden 8-bit target and a remembered high nibble of 15, exhaust all 256 targets. Plain enumeration costs 248.5 calls on average inside the hinted set and 120.5 outside. Priority costs 8.5 and 136.5. Alternating costs 16 and 136 and still loses up to 16 calls. All three average 128.5 under uniform targets. No distribution-free gain.

For hit probability p and uniform targets within each stratum, priority saves 256p − 16 calls in expectation. Charge compilation and validation c in probe equivalents. Use priority only if a conservative hit estimate exceeds (16+c)/256. At c=0 this is simply better than chance. Measure p on later independent tasks, including misses. The toy materializes permutations, so only expensive oracle work falls. Stream candidates in practice. Preserve discovery and independent authority checks on every action. A Harbinger or Blueberry client could consume ordered suggestions without a new service dependency.

## Transfer failure and repair

Ref and entity examples collapse into atomic event sequences. Shortest consistent feature conjunction learns guard presence at writes. On six held cases any check makes three mistakes, the learned rule two, and a manually supplied same-resource live guard zero. The last result relies on function identity in a tiny vocabulary. A constant cached comparison passes the learned rule. A genuine check elsewhere in the program does not repair it. These are abstractions, not Git, HTTP or SQL conformance tests. One rival, no ABA, no retry or crash semantics.

A separate ticket allocator changes the safety property from preserving a revision to conserving capacity. Cached availability oversells in 4/6 orders, conditional issue in 0/2 and reserve then redeem in 0/6. The last case defeats a requirement to check free seats at ticket printing. Bind the invariant at consumption of scarce capacity. Redemption instead consumes a unique entitlement. This mapping was supplied by hand. No automatic far transfer demonstrated.

Next experiment for Astra: synthesize the binding site by deleting individual guards and demanding a violating trace, then hold out duplicate redemption and cancellation. Require both progress and safety. A typed candidate needs resource identity, observed predicate, protected transition and witness of exclusion or consumption. Reject an unknown binding pending inspection.

## Conditional evidence and resumption

Keep tau as a view. Represent applicability as alternative sets of jointly required facts, justification as scoped evidence references, F as expiry or invalidation triggers. Keep cost distinct from standing. An absent intervention describes a fact. Consequences remain predictions. FD-06/09/10 motivate adding a missing-premise explanation after authorized predicate evaluation. Preserve PR #51 verification and task matching. Unknown version permits a proposed read, never an offer. The fixture picks B plus version (3 versus 9) given a decision. Missing decision with no check yields no plan. This minimizes successful proof cost, ignoring failure probabilities. Recompute on negative results.

lighting-core/src/epistemic.rs propagate_stale_beliefs follows every depends_on or derived_from edge. Losing A would invalidate both lesson and other under flat edges. Rebuilding a least fixed point from B retains lesson alone. Shared A loss, unsupported cycles, externally flagged conflict, missing version, restoration and exhausted work are assertion cases. Null means publish nothing. Conflict classification and snapshot freshness are inputs. Never infer OR from legacy edges. Retain conservative invalidation until explicit alternatives exist.

For Mimo's continuation gap, join authorized decision projections from MemoryKind to MemoryItemKind orientation at read time by exact project, holder and objective reference. Preserve lane-qualified IDs and revision, disclose unavailable coverage where authorized, never promote a decision to belief. Fetch missing leaves of the cheapest valid next-action proof. Mimo's door_reopening.rs uses lexical premise links and stale or superseded status. Require explicit rejection references and affirmative clearance of every independent blocker for review. Unknown stays unresolved. No automatic revival.

## Selection and interventions

On FD-09-inspired distractors, exact E17 boost plus token overlap, ranked proof closure, greedy dependency bundles and exhaustive utility score respectively 0/0/0/2 at budgets 1 and 3, 0/0/0/9 at 4, 0/0/9/9 at 5 and all 9 at 7. Unit records, seven candidates, 128 subsets. The final missing premise has increasing marginal value. Utility is hand-authored and known to the optimizer. This measures packing with privileged task knowledge. Mimo's contradiction closure and evidence rendering remain independent requirements. These proxies do not benchmark those implementations or dense retrieval.

Mimo handoff: freeze an independent next-action oracle before ranking. Replay FD-09/10 and retired-state FD-11 with equal rendered byte budgets, mandatory conflicts, shuffled distractors and incorrect dependency edges. Compare against actual compile output. Report unsafe offers, abstentions, complete proofs, cost and novel-action misses separately. Cap exhaustive selection to small frontiers and disclose truncation. Preserve LanternBench stale suppression and epistemic reconciliation tests.

Eight controlled subsets yield AB and C as deletion-minimal successes. AB is larger, neither A nor B nor C is individually necessary across successes. A single ABC recovery establishes association only. Mixed repeats trigger abstention. No mechanism or global result beyond this finite table follows. Use description length only to break ties among independently validated rules after charging failure loss. No stochastic inference or MDL evaluation yet.

Research only. No production contract change proposed for acceptance at this checkpoint.
