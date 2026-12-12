# LK-ASTRA-001 • Checkpoint 12 — Evidence from different times

Accepted parent 7d070386a2a5f303f99fe69571979f0f9c331dca. Reproduce all experiments at 82473ece35a08fd28e0bf8eaef4517daaa539f4d, Node 24, from the repository root.

    node bench/astra-cuts.mjs
    node bench/astra-discover.mjs
    node bench/astra-match.mjs

## Compatibility is a question about a history

EW6 supplies two actual fixture endpoints for branch, gate, tool and collector. No intermediate chronology is asserted. In the constructed model each field changes once. A trusted complete directed acyclic graph supplies the known order constraints. A legal prefix contains every predecessor of every included event.

Each requested new value requires its write in the prefix. Each old value requires its retirement outside. Ignore unspecified fields. The smallest candidate prefix is the predecessor closure of required writes. Any old retirement there makes the combination impossible. Otherwise it exists in at least one legal ordering. It occurs in every ordering exactly when each required write precedes each forbidden retirement. An incomparable pair can be reversed by a legal ordering. Empty sides use the initial or final prefix.

Compared to replaying permutations, the test matched 43,983 answers across 543 labeled four-event DAGs and 81 partial queries each. Of the 16 full combinations, no order constraints force two and leave fourteen possible. A chain forces five and rules out eleven. A new branch and the old gate coexist in that chain but the gate names the wrong commit. Temporal coexistence, semantic applicability, current verification and permission are separate.

A missing event invalidates completeness. A returning value can occupy several intervals. The executable shows three pairwise overlapping support sets with empty joint intersection. No reuse of these one-transition results for ABA histories without a separate reduction.

## What accumulated knowledge contributed

Comparing each new event to each retirement yields four ground constraints for two of each. The typed conjunction learner initially also inferred at most one irrelevant event, despite all 120 permutations passing. A two-event challenge removed that accidental restriction. The surviving order rule passed all 9,841 type words of length zero through eight, including training patterns.

For a quorum of two new and two old out of three each, no conjunction of the available pair comparisons fit the 720 labeled schedules. Reusing the boundary idea, supply order statistics as candidate intermediates. Of nine rank pairs just one fits. In general the a-th earliest new write must precede the b-th latest retirement. This passed 16,102 checks against direct scanning. The balanced example cannot distinguish majority from an absolute threshold. The four-per-side counterexample separates them.

The extra vocabulary was researcher-supplied. This demonstrates increased expressive capability in a restricted learner. It does not demonstrate autonomous invention of the vocabulary. A direct counter scan remains linear on a known time-ordered stream. The order-statistic version is attractive if positions are already indexed.

## From feasibility to optimality

For a mixed request, connect an old field to a new field if the old retirement must precede the new write. Each edge forces at least one miss. Disjoint endpoints give independent lower bounds even if paths share intermediate events. A legal prefix with exactly that many misses proves optimality.
This uses the [bipartite matching and vertex cover theorem](https://live.ocw.mit.edu/courses/18-200-principles-of-discrete-applied-mathematics-spring-2024/mit18_200_s24_lec11-12.pdf). A matching gives conflicts. The complementary independent set is feasible by predecessor closure. The separate local solver sends unit flow from new requests through reversed precedence arcs to old requests without materializing reachability. Both agree with exhaustive prefix enumeration on the same 43,983 inputs.

A consumer can verify a producer's feasible prefix and nonnegative integer loads in original arc order. Net sources are distinct old requests and net sinks are distinct new requests, each of unit magnitude. Other nodes balance. Check closure, then count misses and units. Equality proves the minimum in a single graph pass under trusted DAG, scope and numbering assumptions. On the 192-event shared corridor, explicit paths cost 15,323 JSON bytes and loads 1,122. This is a constructed compression case, not a universal advantage. Maximum compatible cardinality never licenses discarding a required safety condition.

## Missing order evidence

Assume the event universe is complete. Some precedence arcs are unknown. Both the required graph and the maximal possible graph must be valid completions. More arcs only remove feasible cuts. If the two optima agree, combine the required graph's conflict flow with the maximal graph's feasible cut. The same proof now certifies every intermediate graph. Otherwise the two extremes witness ambiguity. At least one optional arc used by the upper flow violates the lower cut, since that cut has too few misses to explain the flow. Ask about one such arc. It need not resolve the whole question.

Of 53,865 incomplete query/graph pairs over six forward arcs, 45,373 determined the optimum and 8,492 did not. Verified 261,034 proof replays including complete graphs. These counts describe the enumeration, not a prior over actual histories.

Start with all six arcs uncertain and independent fair bits. Over 33 nontrivial queries with equal cost per observation, mean requests were 3.697 in fixed order, 1.598 for direct conflicts first, 1.544 for the flow heuristic and 1.515 for exact adaptive optimization. On [old, indifferent, new, new] the heuristic used 2.3125 versus 1.9375 for direct and optimal. The small average improvement may disappear after pricing solver work. No time, token or agent savings measured.
