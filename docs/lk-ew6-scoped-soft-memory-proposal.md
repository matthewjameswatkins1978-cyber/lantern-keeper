# LK-EW6 — smallest scoped soft-memory solution (proposal only)

Status: **proposal, no code, nothing productised.** Branch
`lk/ew6-scoped-soft-memory-proposal` from `master @ e167b9e`. This document
exists so the scope gap measured on `ew6/resumption-fixture` (PR #42) can be
reviewed before anyone writes production behaviour.

## The gap, with measured evidence

`ew6/resumption-fixture @ dd81fc1` seeded a foreign source note, a foreign open
loop and a foreign lesson alongside a foreign belief and measured what the
current code does:

```
armB_scoped   current_beliefs=6 soft_memories=0 open_loops=0
armC_unscoped current_beliefs=7 soft_memories=4
composed_envelope_scope_safe=false
  leaked_foreign_terms=["another project entirely"]
  foreign_handles_in_provenance=1
```

Two facts, both from code rather than inference:

1. `EpistemicService::compile_context_scoped` passes `memories: Vec::new()` into
   `compile_select`, so the scope-aware pack has **no soft-memory lane**.
2. `compile_context` does load soft memories, but `belief_relevance_details`
   only **boosts** a matching scope (`+3` per matching key); a non-matching
   scope is never excluded, and soft memories are not scoped at all
   (`memory_relevance_details` has no scope input).

So a client that composes the two lanes — the only way to get a bounded envelope
today — inherits unscoped lessons, open loops, source handles and provenance
sections. PR #42 reports that as a defect instead of presenting it as an answer.

## Why no safe mapping exists today

| record | scope carried | evidence pointing at a project |
| --- | --- | --- |
| `Belief` / `Claim` | `Scope` map + `scope_hash` | direct |
| `Source` | **none** (`id, kind, title, content, fingerprint, created_at, previous_version_id`) | none |
| `Episode` | **none** (`id, title, source_range`) | `EpisodeProjectLink { episode_id, project_id, kind }` via `list_project_episode_links` |
| `MemoryItem` | **none** (`episode_id, source_id, kind, content, originator/transmitter/holder actor, salience, pinned, archived, ...`) | only indirectly, through `episode_id` |

Kind is not a proxy: a foreign lesson and a foreign open loop are
indistinguishable from ours by `kind` alone. Holder actor is not a proxy: the
fixture uses `shared:matthew-lucy`, which names people, not a project.

## Proposed smallest solution

**Scope soft memory by the project ownership of its evidence episode, using the
existing `MemoryPathRepository` graph. No new store, no new record type, no
schema change.**

### Mechanics

1. Resolve the requested scope to a `ProjectId`. The `Scope` map already carries
   `{"project": "<name>"}`; resolve the name to an existing `Project` through the
   project service that already exists (`list_projects` / `get_project`). If the
   name does not resolve to exactly one project, **fail closed**: the scoped
   envelope carries no soft memories and reports why.
2. Enumerate the project's episodes with the existing bounded traversal
   `list_project_episode_links(project_id)` (hard limit 50, documented order).
3. Include a `MemoryItem` only when `item.episode_id` resolves to one of those
   episodes **and** `item.archived == false`. Memory items whose `episode_id` is
   `None`, unknown, or outside the project are **excluded**, never included by
   default.
4. Disclose the bound: if the project has episodes beyond the 50-link limit, the
   envelope reports `suppressed` (same honesty rule the existing envelope already
   uses for `verified_state`), rather than silently truncating.

### Cost

One bounded graph traversal (≤50 links) plus the memory-item scan that already
happens in `compile_context`. No new index, no new query shape, no new
dependency.

### Why this shape

- It uses the ownership semantics the repository already models (`Project`,
  `Episode`, `EpisodeProjectLink`) instead of inventing a scope column.
- It is deterministic and model-free, so a held-out fixture can gate it.
- It fails closed: unlinked or unknown-evidence memories disappear from a scoped
  envelope rather than defaulting to visible.

## Rejected alternatives

| alternative | why rejected |
| --- | --- |
| Scope by `holder_actor_id` / `originator_actor_id` | actor strings name people or shared identities, not projects; two projects share the same holder |
| Scope by `source_id` | `Source` carries no scope, so this only moves the gap |
| Add a `scope` field to `MemoryItem` | schema expansion; the mission asks for the smallest solution first |
| Client-side filtering by content/path heuristics | not trust-bearing; a foreign lesson could pass by wording |
| Keep composing unscoped memories | measured as unsafe; leaks foreign open loops and provenance handles |

## Prerequisite this exposes

Soft memories only become scopeable if capture records `episode_id`. Today
`remember_soft` accepts `episode_id` and `source_id`, but a capture path that
leaves `episode_id` empty produces memories that can never be scoped and would
simply vanish from scoped envelopes. That is the honest consequence of failing
closed, and it needs an explicit decision: either capture starts linking the
episode, or unlinked soft memory is declared native-only.

## Test plan (extends the existing fixture, no new harness)

On `ew6/resumption-fixture`, once the scoped path carries soft memories:

1. arm B must report `soft_memories >= 2` and at least one open loop;
2. `composed_envelope_scope_safe` must become `true` with an empty
   `leaked_foreign_terms` and `foreign_handles_in_provenance == 0`;
3. a project-scoped envelope must still not carry the foreign note, lesson or
   open loop, while an unscoped read still can (the difference is the point);
4. an unlinked memory item must be absent from the scoped envelope and present
   in an unscoped one;
5. `suppressed` must be non-zero when the episode-link bound is exceeded.

Because the current fixture reports the leak rather than requiring it, all five
steps are compatible with today's green run: they become gates only when the
production change lands in its own reviewed PR.

## Non-goals

No change to `compile_context`, `compile_context_scoped`, the hosted worker
(which enforces scope in SQL and never calls either), retrieval ranking, or the
MCP surface. No deployment. No migration. No new store or provider.

## Questions for review

1. Is `Episode → Project` ownership the intended authority for soft memory, or
   should a `MemoryItem` require its own explicit link?
2. Should the scoped compile return an explicit
   `reason`/`suppressed_soft_memories` count, or fail closed with an empty lane
   and no explanation?
3. Is the 50-link traversal bound acceptable for a resumption envelope, or does
   this need a project-scoped memory query instead (larger change)?
