# LK-ASTRA-001 • Checkpoint 7 — What must invalidate a compiled answer?

Reproduce at 6f111fa32a8357101fd3b07c12fd5e381f00587e on Node 24.

    node bench/astra-ew6.mjs

## A reusable result needs evidence about what was absent

On fixtures/ew6-resume/heldout-changed-state.json the goal answer stayed identical while its supporting belief reference changed. Five other answers changed, including a newly available prerequisite. All six reference sets changed. Keeping text and refreshing evidence are distinct operations.

The experiment defines a limited reader over the already scoped fixture. For each subject and predicate return the unanimous active value or unknown plus sorted belief references. This does not model full Lantern reconciliation or authorization.

Across 145 batches including retirements, reactivation, conflicting and corroborating insertions, moves, deletions and paired changes, the reference reader recomputed 870 answers. Watching returned IDs alone missed 56 changes. Watching only keys after edits missed 76. Taking the union of active keys before and after edits required 194 group refreshes with zero disagreements. The invariant is that no element can enter or leave an untouched group.

A one-pass local grouping visits 1,112 input rows across the batches. Given an existing index, the incremental plan would inspect 320 delta rows and reread 230 group rows. The harness builds the index for comparison and also scans raw rows for verification. These are logical work counts, not elapsed savings. Index construction and change capture can erase the advantage.

## Ranking changes the dependency

For top k with a fixed per-row score and deterministic tie break, rebuild if a selected record was touched or a new eligible after-image can enter the previous top k. An underfilled list has no minimum threshold. For k in 1,3,6,9 using synthetic length ranking with reference tie break, 580 comparisons yielded 327 rebuilds including 62 unnecessary ones and zero stale reuse. Watching winners alone missed 25. A separate rarity tie break flips the winner after a low-scoring insertion. In that case the unchanged records have changed scores. Track the relevant corpus statistics or invalidate broadly.

## Handoff for Mimo

Shadow exact query dependencies on the changed-state fixture before considering service code. Require the same trusted scope, holder, permission revision, rule semantics, query, starting snapshot and complete ordered changes. The experiment uses simulated stamps and object identity. Recheck authorization outside the cache. Unknown state, lost history or mismatched stamps must prevent reuse. A falsely complete stream is indistinguishable from no change here. Bind a cache to an authoritative snapshot or transaction, never a model assertion. Do not extend the fixed-rank result to contextual reranking, evidence closure or budget-dependent selection without including their dependencies.

Next Astra question: can certified bounds on changes to corpus statistics retain safe ranking reuse without tracking every candidate? Compare local index rebuild and conservative invalidation first. No production code, stored project evidence or permissions changed.
