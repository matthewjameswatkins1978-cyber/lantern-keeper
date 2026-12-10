# LK-EW6 — scoped soft memory: proposal v2 (after review hold)

Status: **proposal only, no code, nothing productised, no migration, no deploy.**
Branch `lk/ew6-scoped-soft-memory-proposal`, based on `master @ 92b023f`
(EW6 comparison merged). Supersedes v1 of this document, which proposed inferring
scope from `Episode → Project` links. Review halted that: **an association link
is not an authorization and a project name is not a scope.** This revision
records what the code actually does, then proposes the smallest binding that is
explicit and trusted instead of inferred.

## What v1 got wrong, and why

v1 assumed `EpisodeProjectLink` implied project ownership. It does not. What the
repository actually models is *association strength*:

| finding | exact reference |
| --- | --- |
| Link kind is association strength, not authority: `Primary`, `Secondary`, `Possible` | `crates/lighting-core/src/memory_path.rs:357-361` |
| A caller chooses the kind freely, from a plain string | `crates/lighting-service/src/episode_association_ops.rs:65` (`link_project`), kind parsed from `"primary" \| "secondary" \| "possible"` |
| That path verifies only that the Episode and the Project exist — it checks **no** authority, principal or scope | same function; a `rg` for `authority\|principal\|scope_hash` in `episode_association_ops.rs` and `project_ops.rs` returns nothing |
| Links are created from three ordinary service paths, not a trusted capture gate | `project_ops.rs:202` and `:275` (`add_file`, `record_result`, both `Primary`), `episode_association_ops.rs:104` (arbitrary kind) |
| An Episode may hold several links, so ownership is not exclusive | `memory_path.rs:465` `list_episode_project_links` returns `Vec<EpisodeProjectLink>`; `:485` `list_project_episode_links` traverses per project |
| Nothing enforces that `MemoryItem.source_id` agrees with the Episode's `SourceRange` | `MemoryItem` at `crates/lighting-core/src/epistemic.rs:391-407`; `Episode` holds `source_range` (`memory_path.rs:250`), no consistency check exists between them |
| Holder is recorded but **not** used by selection, so "private" is not enforced today | `MemoryItem.holder_actor_id` (`epistemic.rs:396`); selection uses content only: `epistemic_ops.rs:2249` `memory_relevance_details` |
| Scope is an open key/value map with canonical forms, not a fixed `project` key | `normalize_scope` `epistemic.rs:885`, `scope_hash` `:862`, `scopes_overlap` `:907` — and an absent dimension is *generic* and overlaps anything |

Conclusion: inferring scope from a link or a project name would grant access from
data an untrusted caller can mint. **Not proven, therefore rejected.**

## Proposed binding v2 — explicit scope on the soft-memory record

Mirror the semantics `Belief` and `Claim` already use, rather than inventing a
second notion of scope:

1. **Store scope on the item.** `MemoryItem` gains `scope: Scope` plus the
   canonical `scope_hash` derived through the existing `scope_hash` /
   `normalize_scope` functions (`epistemic.rs:862`, `:885`). This is a small
   additive field, written by the trusted capture path, not inferred.
2. **Bound the read.** Replace the unbounded scan with a scoped query:
   `search_memory_items_scoped(&MemoryItemSearch, &Scope, limit)` — a bounded
   query shape beside the existing `MemoryItemSearch` (`epistemic.rs:633-637`,
   which today has no scope input and treats `limit: 0` as unbounded).
3. **Match full scope, not one key.** Selection compares the whole normalised
   scope using `scopes_overlap` semantics, or exact `scope_hash` equality when
   the caller requires an exact match. A `{"project": "x"}`-only comparison is
   explicitly not sufficient: other keys (`workspace`, `os`, `actor`, …) are
   valid dimensions and an absent dimension is generic.
4. **Fail closed for the unlinked legacy corpus.** Items without a recorded
   scope are excluded from scoped envelopes. They remain visible to unscoped
   reads. No migration, no backfill, no deploy — the consequence is stated, not
   hidden: legacy soft memory simply cannot appear in a scoped resumption
   envelope until it is re-captured with scope.
5. **Honest bound, no invented count.** The scoped query returns an explicit
   `capped: bool` (and the requested limit) when more rows exist than the bound.
   v1's `suppressed` figure was wrong: the 50-link traversal bound is a property
   of the *episode* graph, not a count of suppressed memories, so deriving a
   count from it would have been fabricated.

No new store, no new provider, no background agent, no new record type. One
field, one bounded query, existing scope helpers.

## Why not the safer-looking alternatives

| alternative | why rejected |
| --- | --- |
| Infer from `Episode → Project` links | measured above: association, caller-chosen, multi-valued, unauthorised, no source/episode consistency |
| Infer from the `{"project": …}` scope key alone | other scope dimensions are valid and absent ones are generic (`scopes_overlap`, `epistemic.rs:907`) |
| Infer from `holder_actor_id` | holder is recorded but not enforced by selection, and `shared:matthew-lucy` names people, not projects |
| Carry `Source` scope instead | `Source` has no scope (`crates/lighting-core/src/source.rs:164-172`) |
| Keep the client composition | PR #42 measured `composed_envelope_scope_safe=false` with foreign open loop, source handle and provenance section |

## Adversarial fixture plan (before any implementation)

Extends `fixtures/ew6-resume/heldout-changed-state.json` and
`crates/lighting-service/tests/ew6_heldout_resumption.rs`; no new harness.

1. **Two projects, one episode.** Episode `P` linked `Primary` to project A and
   `Possible` to project B. A resume in A must not see B's items and vice versa.
2. **Unauthorised link.** An episode linked by a caller with no authority claim
   (the `link_project` path today) must not confer scoped visibility at all.
3. **Source/episode disagreement.** A `MemoryItem` whose `source_id` differs from
   its episode's `SourceRange` source must be excluded or refused at capture.
4. **Holder split.** `private:matthew` versus `shared:matthew-lucy` items with
   identical content: the envelope must state which holder it serves and must not
   silently merge them.
5. **Full scope keys.** Identical `project` with differing `workspace`: exact
   matching must separate them; generic-absent scope must overlap per
   `scopes_overlap`, and the test must assert which rule applies.
6. **Legacy unlinked item.** Present in an unscoped read, absent from a scoped
   envelope, with the absence explained rather than counted as suppression.
7. **Cap honesty.** More items than the query bound: the envelope reports
   `capped: true` and never a fabricated `suppressed` number.
8. **Foreign evidence.** The existing foreign source, lesson and open loop must
   stay out of the scoped envelope while remaining visible unscoped.
9. **Unchanged neighbours.** `ew6_resumption_fixture` and the PR #42 comparison
   stay green, with `composed_envelope_scope_safe=false` until the binding lands.

## Non-goals

No change to `compile_context` / `compile_context_scoped` beyond the bounded
soft-memory read, no hosted-worker change (it enforces scope in SQL), no
retrieval-ranking change, no MCP surface change, no migration of existing
records, no deployment.

## Questions for review

1. Is an explicit `scope` field on `MemoryItem` acceptable, or should scope live
   in a separate trusted binding record written only by a specific capture path?
2. Should a scoped resume serve one holder only, or may it merge `shared:` items
   across holders when the scope matches?
3. Exact `scope_hash` equality or `scopes_overlap` semantics for resumption —
   and if overlap, how is "generic" scope prevented from widening a private one?
4. Is `capped: bool` sufficient disclosure, or must the bounded query also report
   the true total (a second count query) so truncation is visible as a number?
