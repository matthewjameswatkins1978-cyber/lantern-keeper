# LK-DOGFOOD-020-A — hosted ranking and context packing (30 November 2026)

Status: fix on `lk/dogfood-020-rank`, worktree `D:\Projects\lantern-dogfood-020`, base
`origin/master ef6d817` (the deployed 0.2.0 base). Hosted surface only
(`lantern-mcp-core`). No schema, no deploy, no credential or config change, no
corpus mutation, no graph/alias/section work.

## What production showed

At 16:15 UTC in Personal Primary, scope `project=lantern`: the exact source
returned "The amber otter is on shelf seven." by id, but a `search` for
"amber otter" at limit 1 returned the 5682-character report that was written
*about* it. Context was worse:

| call | observed |
| --- | --- |
| `context` item_budget 1, token_budget 512 | **zero items**, `truncated=true`, `no_match=false` |
| `context` item_budget 8, token_budget 4000 | one item (the report), original absent, `truncated=true` |
| `search` limit 1 | report first; the original ranked third behind a roadmap |

## Root causes, read from the code rather than inferred

1. **Packing stopped at the first candidate that did not fit.**

   ```rust
   if estimated_tokens + item_tokens > token_budget { truncated = true; break; }
   ```

   The top candidate was the 5682-char report ≈ 1445 estimated tokens, so at a
   512-token budget it was refused *and the loop exited*: nothing else was ever
   offered. Hence zero items with `truncated=true` and `no_match=false` — the
   budget had not cut a pack, it had prevented one. At 8/4000 the report fit
   (1445), the next candidate needed more than the remaining 2555, and the loop
   stopped again: one item, original absent.

2. **Ranking could not tell a statement from commentary.** `context_score` counts
   *distinct query tokens matched*, so the original and a long report scored the
   same two points. The tie-break was "newest canonical timestamp", and the
   report was newer. Nothing preferred the document that *is* the cue.

## The delta

- **Pack (`pack_ranked`)**: an over-budget candidate is now skipped, not a stop.
  The budget stays hard, selection order is unchanged, and `truncated` is still
  set — the caller is told the selection was cut instead of quietly receiving
  nothing.
- **One budgeting authority**: `assemble_context` now delegates to `pack_ranked`,
  so the exact and typo passes cannot drift apart about what fits. They were two
  copies of the same loop before this change.
- **Rank (`compare_scored`)**: a contiguous, case-insensitive whole-query phrase
  match is checked first — literal evidence that a document states the cue rather
  than referring to it. Then the existing overlap score. Then payload length,
  reachable **only** when phrase and score both tie: between two documents that
  state the cue equally well, the shorter one is the statement and the longer one
  is commentary. Then the existing newest/kind/id tail, so the order stays total
  and deterministic.
- **Scope of that first key, stated precisely because it was reviewed and
  overstated here first**: a contiguous phrase implies every query token matched,
  and coverage is capped at the query's token count, so a phrase hit is always a
  *maximum-score* candidate. The phrase key therefore only reorders candidates
  that already tie on score; it can never lift a document above one with better
  word overlap. It is a tie-break among the best-overlapping documents, not a
  ranking signal that outranks relevance.
- **`context_score` is unchanged.** Its semantics are a public contract; the new
  signal lives in the comparator, not in the score.

Deliberately not done: no scan-limit expansion, no new response field, no
`match_kind` value added (see below), no length-based reranking as a general
rule, no hardcoded phrase or source id.

## Before and after, measured

Same fixture, same limits, baseline = `origin/master ef6d817` with only the new
test file copied in; candidate = this branch.

```text
BEFORE (ef6d817)
  1/512      → items=[]                                        truncated=true  no_match=false
  8/4000     → [report-verbatim, report-words, longer-relevant, original]  (original LAST)
  quoted     → [report-verbatim, report-words, longer-relevant, original]
  distinctive→ [report-verbatim, report-words, longer-relevant, original]
  3 of 9 tests failed

AFTER (this branch)
  1/512      → [original]  estimated_tokens=32   truncated=true  no_match=false
  8/4000     → [original, longer-relevant, report-verbatim, report-words]  estimated_tokens=2978
  quoted     → [original, longer-relevant, report-verbatim, report-words]
  distinctive→ [original, longer-relevant, report-verbatim, report-words]
  typo       → fuzzy_fallback=true, item fuzzy=true, original returned
  9 of 9 tests passed
```

Fixture: a one-sentence source, a 5.6 KB report quoting it verbatim, a 5.6 KB
report mentioning the cue words separately, a longer relevant note, and an
unrelated negative. Synthetic and sanitised: this is a **fixture reproduction of
one reported session**, not a claim about corpus quality.

## Scope, archived state and negatives

Scope and archived filtering are upstream (`scope_hash`, `archived = 0`) and are
untouched by this change; they are covered by the existing hosted recall matrix
and recorded-window tests, not by this file. This fixture must not be read as
evidence about cross-project or archived behaviour.

A negative cue still returns nothing, and an empty result still reports
`no_match=true, truncated=false`.

## The `match_kind: exact` question, investigated

The report was that a typo activated the bounded fallback yet returned
`match_kind: exact`. The finding is that the shared lexical authority matches
truncations and inflections by **prefix rule inside the exact pass**, so
`otterr` is an exact-pass hit for `otter` and never triggers the fallback at all.
A transposition such as `ottar` is the case the exact pass cannot reach, and only
then does the fallback answer — and that item is labelled `fuzzy: true`.

So the metadata is not lying: `match_kind` means *match rule*, `fuzzy_fallback`
means *which pass answered*. A client reading only `match_kind` can still mistake
a prefix hit for a literal one, so a test pins both halves and this paragraph
states the reading. Adding a third `match_kind` value would be a client-visible
widening and belongs in its own ticket with agreement, not in a dogfood repair.

## Limits stated, not implied

- **Fixture scale.** One reported session, five synthetic candidates. Real-corpus
  ranking quality is Lucy's post-release check, not this fixture's claim.
- **The length tie-break is a tie-break, and it is form-only.** It cannot promote
  a document with weaker phrase or score evidence. Two documents stating the cue
  equally well are ordered short-first, which is a deliberate reading of
  "statement vs commentary" and worth a reviewer's objection if someone disagrees.
- **Ordering cannot judge truth, and that is a boundary of this design, not a
  bug to fix here.** Review instantiated it twice on this fixture: a note whose
  entire content is the cue (`amber otter`, 11 bytes) ranks above the 34-byte
  source sentence, and — the harder case — a well-formed *false* sentence that
  quotes the cue (`Amber otter was sold yesterday.`, 31 bytes) also ranks above
  the truth. A guard that demotes a cue-only label fixes the first and does
  nothing for the second, and an attempt to add it here regressed the quoted-
  sentence case (a verbose copy then outranked the source), so it was withdrawn
  rather than shipped half-working. No form-only ordering can separate a true
  statement from a false one: retrieval returns candidates, and verification is
  downstream. Clients must not read ranking as certification.
- **Phrase detection is whitespace-normalised, not punctuation-normalised.** A
  quoted sentence split by a full stop inside the payload will not be seen as a
  contiguous phrase.
- **Skipping, not previewing.** An over-budget candidate is excluded rather than
  represented by a bounded preview. Previews belong to discovery results; a
  context pack that included excerpted bodies would blur provenance.
- **Unindexed scans.** The identifier/`CONTAINS` shapes remain unindexed within
  scope — the fixture-scale limit from the LK-12B review attaches here too.

## Gates

- `cargo test -p lantern-mcp-core` — 36 unit + 9 new regression tests green.
- `cargo fmt --all -- --check` — 0.
- `cargo clippy -p lantern-mcp-core --all-targets -- -D warnings` — 0.
- worker `cargo check --tests` — 0.
- Baseline comparison run in a throwaway worktree at `ef6d817`, removed after use.
