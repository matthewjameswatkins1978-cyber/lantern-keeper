# LK-ASTRA-001 • Checkpoint 10 — What two readers must share

Executable revision 17aae0bd5393e0a77d5ef89c9204483abc233bc2. Run from repository root on Node 24.

    node bench/astra-diagram.mjs
    node bench/astra-separator.mjs
    node bench/astra-join.mjs

## Minimal future-sensitive message

Assume m possible shared states. Each module may also have private uncertainty. Every combination of their private possibilities must be feasible conditional on the shared state. This is a structural condition, with no probabilities. For each state, a module's Boolean output is impossible, mixed or certain. The receiving module must classify their conjunction exactly. Consider deterministic one-way communication to any compatible receiver with a shared interpretation of state IDs.

Send the set P where success is possible and one flag for universal certainty. Conjunction intersects P and ANDs the flags. Empty intersection is impossible, universal certainty means certain, otherwise mixed. Only full P permits a true flag. Exactly 2^m + 1 different messages are necessary and sufficient. A receiver permitting only one state distinguishes any two different P sets. A universally true receiver distinguishes the remaining two cases.

If a reader may later narrow to any declared group of states, keep P and a certainty flag per group, including the whole domain. Different flags are distinguishable by a true receiver and that group query. Only realizable signatures count. For four states the executable finds 17 messages today, 25 with two disjoint halves, 27 with overlapping pairs, and 81 if arbitrary singleton questions are allowed. Singleton queries reveal all three outcomes per state, requiring 3^m messages. These are alphabet sizes, not bytes. Arbitrary negation or new interactions can invalidate this compression. Exhaustive checks cover m=1 through 5 and four families of future questions.

## Provenance and cost

Two unknown branches (p OR x) and (NOT p OR y) cannot jointly succeed when x and y are false. Separate status summaries lose that fact. Merging unrelated versions of p invents certainty instead. Check conflict and provenance before simplification. Exhaustion returns unknown. The [ordered decision diagram](https://aima.eecs.berkeley.edu/~russell/classes/cs289/f04/readings/Bryant%3A1986.pdf) experiment compares all 27 partial assignments with an enumeration oracle. Twelve pairs of alternatives require 4,096 explicit minimal proofs but only 24 reachable decision nodes with interleaving. Grouping variables by source expands that to 8,190 nodes. The original twelve-clause formula is already compact and preferable for simple evaluation.

## EW6 replay

Mix branch, gate, version and endpoint values from the two supplied snapshots. Independent existential checks accept 16 combinations, a common snapshot supports two and the live snapshot supports one. These are constructed challenges. Absence from those snapshots says nothing about intervening states. The fixture does not establish a service defect.

Four verbose synthetic JSON responses used 1,196 bytes versus 422 for a local matrix of the eight values. Bare masks used nine bytes but depend on a shared 156-byte domain, ordered request, provenance and separately trusted producer. The join refuses mismatched domains and incomplete reports. A forged mask with matching metadata passes, intentionally demonstrating the trust boundary. No security or transport guarantee.

**Handoff.** On authorized inputs, test intersecting evidence at the same explicit source revision before merging continuation decisions. Preserve contradiction and missing evidence separately. Prefer local evaluation for small shared inputs. Never send existence bits for unauthorized records. Future work should price discovery of the shared variables and test incomplete linkage before considering deployment.