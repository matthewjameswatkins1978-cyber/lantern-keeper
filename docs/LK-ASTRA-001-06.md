# LK-ASTRA-001 • Checkpoint 6 — Compiling experience

Accepted parent 956b6da7ec72bd80d97a4c53089878a52ceac8ad. Executables at a7f2ed7a0a04c4a8f835e095913ed8ec4d00798d. From the repository root with Node 24 run

    node bench/astra-prose.mjs
    node bench/astra-compile.mjs
    node bench/astra-proof.mjs
    node bench/astra-residual.mjs
    node bench/astra-backward.mjs
    node bench/astra-agents.mjs

## Transfer the discovery, sometimes rebuild the executable

Six controlled English rules describe a one-use entitlement with global suspension and regrant after cancellation. The grammar is explicit, with no model interpreting unrestricted prose. The compiler emits a 197-byte JSON machine. On 46,656 length-six histories its answers matched a parsed interpreter and an independently handwritten local procedure.

Warm Node 24.19.0 sample in microseconds per batch, median of seven rounds. Native code and already loaded table exclude preparation. The middle columns include one parse per batch. Common event encoding, I/O, development and trust setup excluded.

| Histories | Native | Parsed interpreter | Compile locally | Already loaded |
|---:|---:|---:|---:|---:|
| 1 | .030 | 7.113 | 9.459 | .037 |
| 32 | .952 | 14.546 | 10.941 | 1.117 |
| 256 | 8.228 | 66.400 | 17.881 | 9.216 |
| 4096 | 297.375 | 1036.275 | 177.850 | 181.725 |

Decoding a supplied packet, parsing local rules and verifying reachable behavior took 19.98 microseconds before first use. That costs more than local construction here. Prefer shipping the hard-won distinction and tests when the recipient can cheaply regenerate the table. Keep prose for provenance, exceptions and open-ended interpretation. No token or small-model benchmark.

The consumer compares all reachable local-rule and delivered-state pairs. Changing cancellation to permanent retirement disagreed on 1,109 histories. The shortest witness was grant, cancel, grant. Of 180 single-edge mutations, 167 changed decisions and 13 were equivalent. Every reported witness was replayed against the native procedure. Verification presumes trusted local semantics and event binding. A rule-equivalent packet still says nothing about authority, source authenticity or validity of an old state ID.

## Price drift and composition

In the fixed checkpoint 5 audit, the relevant price statistic is 100 × loss / (gain + loss) minus visible hits. Keep precisely the open interval (16,17) for this specialization. All 80 nonintegral cells were checked against direct tail tests, only this one reproduced the table. Reject ties and protocol changes. Provenance of random draws and an unbroken stopping trace are external requirements.

Binary-search compilation used 246 probability terms. A lazy reader repeated one query 256 times for six terms. Covering all keys took 901 terms. A local cumulative sweep took 128 terms plus Pascal setup. Terms are not uniform CPU costs. The second verifier counts crossing probabilities by sequential urn transitions. More hidden successes can only raise first-positive crossing probability and lower first-negative probability under a common permutation. Thus the two boundary populations suffice for a fixed monotone table.

Two independent worst-case uses raise any wrong direction from 1.775% to 3.519%. Repeating the same result does not. For two decisions sharing a 2.5% budget, 22/32 nearby tables satisfied a half-budget per decision and power constraints. Selected positive thresholds at 4,8,16,32 reads are 5,6,8,11. Negative only at 32 with at most two hits. Verified all 81 populations. Power at 40 hidden hits is 99.44%. An always-silent reader passes the error bound alone. Preserve useful coverage as an explicit requirement.
## Old summaries after a rule change

Checkpoint 3's old terminal state merged cancellation and consumption. Regrant after cancellation changes the required distinctions. The first transition into that terminal state can mean three things to the new reader. Later events hidden by the old summary expand it to all five new states. Four other old states map uniquely. Nine reachable pairs are pairwise distinguishable by future observations, giving a minimal joint summary. Replay only where the old state cannot initialize the new one.

Across all 46,656 six-event suffixes starting in that ambiguous state, 37,421 determined today's answer and only 3,390 fixed a reusable state. After grant then use, all candidates currently deny, but a later resume separates them. Never persist an agreed answer as if state had converged. Recorded grant, resume, use is one shortest state-synchronizing suffix. No recommendation to perform these events.

A backward reader starts with the set of accepting states. For each latest event replace the set by its preimage. Empty or universal settles the current question. Every shorter suffix was independently checked for ambiguity. Reads fell from 279,936 to 122,178, yet **all resolved answers were negative** because a spent token remains possible. Eager and lazy construction tied at 270 transition inspections over the full corpus.

With uniformly weighted starts and suffixes, testing all 15 fixed binary partitions selected current eligibility at horizon zero, open and unspent at horizons one and two, and unspent at six and twelve (ties resolved by enumeration). At six, a trusted unspent bit resolves 215,564/233,280 cases. A stale bit can invent eligibility. Scope it to the exact entity, source frontier and semantics.

## Heterogeneous readers

A peer holding the historical state can answer one of nine distinguishing questions with one bit after receiving the question ID. The five states have different answer signatures. No fixed bit suffices for every future question. Distinguish query-dependent communication from durable storage.

In the synthetic cost model after shared suffix evaluation, independent investigation costs 18, exact experimentation 8, ordinary feedback 5 and waiting for a peer costs 1+3 with 20% timeout then fallback. Already available peer results average .208 per request including misses at 90% availability. Lazy exact state costs 1.930 at one use and .157 at 1,024. At delay .1 ordinary feedback wins. Prices assume reliable answers, bounded waits and repeated independent suffixes at the same immutable frontier. No live agents participated.

**Handoff.** For Mimo's continuation work, shadow the outputs answer known, resumable state known and evidence needed separately. Keep the source pointer and reject gaps, stale witnesses and unsupported rules. Price lazy local regeneration before distributing any executable. Next research should test query-specific revalidation on changed Lantern fixtures and examine shared preparation across different readers. Research only.
