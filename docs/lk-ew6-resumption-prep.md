# LK-EW6 — compact project resumption: client-only fixture preparation (Lane A)

Date: 2026-11-29. Status: **preparation slice** on `ew6/resumption-fixture`
(base `master @ 91596b8`). Candidate evidence only — not productised, nothing
deployed, production code untouched.

## What this is

A whitelist-closed **resume envelope** built client-side from the existing
native Context Compiler output (`EpistemicService::compile_context`) over the
synthetic scenario `fixtures/ew6-resume/corpus.json`. The transform lives
entirely inside the test harness
`crates/lighting-service/tests/ew6_resumption_fixture.rs`, so no service,
core or store file changes — the later productisation decision is separate.

Envelope contract (exactly these five top-level fields, closed key set):

| field | source of truth |
| --- | --- |
| `goal` | the current belief whose predicate is `goal` |
| `verified_state` | ranked top-6 current (non-stale) beliefs as predicate/value **plus an honest `suppressed` count** — the cap keeps envelope size bounded while the corpus grows |
| `next_actions` | soft memories of kind `open_loop`, verbatim |
| `provenance` | distinct source handles from soft memories + `source_refs`, plus outline `sections` with byte spans |
| `stale` | `omitted_stale_ids` ∪ `retrieval_trace.excluded_stale_ids` |

Because the key set is closed at compile time and the corpus contains no
availability language (both asserted), the envelope **cannot** infer live
agent availability — the contract's "never infer live agent availability" is
proven structurally, not promised.

## Token measurement — same unit as the service

Baseline uses the service's own count: `retrieval_trace.estimated_token_usage`
(the compiler's count of the *rendered* pack, header included — benches assert
against this field; they define no estimator of their own). The envelope is
measured with the identical formula from
`crates/lighting-service/src/epistemic_ops.rs`:

```rust
fn estimate_tokens(value: &str) -> usize {
    value.chars().count().div_ceil(4).max(1)   // chars/4, rounded up, floor 1
}
```

Both sides are therefore **the same unit as the service** (characters/4 of the
relevant serialized text). Distinct and deliberately NOT mixed: the hosted
recall surface estimates per item as `content.len()/4 + 24` — bytes plus
per-item overhead; any cross-quoting between the two must say which unit it is.

## Gates

- Structural (fail the run): closed whitelist equals the contract field set;
  corpus and envelope contain none of the fixture's availability terms; goal /
  verified / stale separation (superseded belief reported under `stale`, never
  as verified state); next action verbatim; provenance resolves the labelled
  source handle; envelope tokens strictly < baseline tokens; compiler count
  within the request's 4 000-token budget; non-empty pack (no empty-pass).

## Measured (this run, 2026-11-29)

The scenario carries a labelled core (goal / verified / next / stale) plus a
deliberate bulk layer (40 filler beliefs, 8 filler items) whose text holds ONE
query cue so the labelled two-cue beliefs rank above it under `compile_select`
ordering — the fixture therefore measures a non-micro corpus, and the bulk
items avoid `open_loop` so `next_actions` stays the labelled action.

```text
baseline_tokens=1875 envelope_tokens=252 saved=1623 (86%)
verified_items=6 suppressed=36 next=1 sections=2 stale_ids=1
```

Structural gates all green: closed whitelist; corpus and envelope free of
every availability term; goal surfaced; superseded predicate absent from
verified state AND reported under `stale` (the fixture writes state AND the
stale flag, mirroring a real supersession — the compiler's omission reporting
keys on `stale`); provenance resolves the labelled source handle; compiler
count within the 4 000-token budget; envelope at most 60% of baseline on the
bulk fixture (observed 13.4%).
- Measurement prints with `--nocapture` (`baseline_tokens`, `envelope_tokens`,
  saved amount and percent).

## Reuse map (no new machinery)

- seeding and harness shape: `section_ranking_bench.rs` / `scoped_context_m1.rs`
- compile path: native `compile_context` (the scoped path's single typed-belief
  lane cannot carry soft memories, so the client-side fixture uses native on a
  disposable embedded store — documented here rather than hidden)
- token authority: `epistemic_ops::estimate_tokens` + `retrieval_trace.estimated_token_usage`
- no new dependencies, no new service/schema, no production file edits.

## Limits (stated, not papered over)

- Lexical compiler output only; no semantic résumé generation.
- `stale` mirrors the compiler's exclusions — it does not re-derive staleness.
- Sections only appear when outline extraction matches the query tokens.
- One scenario, one query shape; multi-project and cross-model resume remain
  unproven (the contract's fresh-session cross-model test is a later step and
  must never infer live agent availability).
- Envelope JSON is a candidate shape, not an accepted API.

## Held-out comparison after live change (second slice)

Added `crates/lighting-service/tests/ew6_heldout_resumption.rs` with
`fixtures/ew6-resume/heldout-changed-state.json`. Two states of the same project
are seeded in isolated stores: the state a handover document would have been
written from, and live state after a tool upgrade and an endpoint change, with
retired claims retained as superseded history and one belief belonging to a
different project.

Three arms are compiled through existing code, then reported:

| arm | what it is | recorded defect |
| --- | --- | --- |
| A | frozen handover text from snapshot state (`compile_context`) | still asserts the two retired values as current |
| B | `compile_context_scoped` over live state | correct scope and stale reporting, but `soft_memories = 0`: the scoped entry point passes `memories: Vec::new()`, so no lessons, prerequisites or next action |
| C | `compile_context` over live state | carries the soft-memory lane, but scope only boosts a match, so the other project's belief entered the pack |

Recorded run (`--nocapture`):

```
armA_frozen_handover tokens=1896 asserts_retired_values=2
armB_scoped current_beliefs=6 soft_memories=0 open_loops=0
armC_unscoped current_beliefs=7 soft_memories=2 out_of_scope_leaked=["does not belong to this project"]
composed_envelope tokens=357 ratio=5.31 verified_items=4 stale_reported=2 prerequisites=1 next_actions=1
```

The bounded envelope is therefore **composed** in the harness: beliefs and stale
reporting from B, the soft-memory lane from C. Gated: corrected values present,
retired values absent, one value per predicate, retired records reported as
stale, prerequisites and next action present, provenance resolving to seeded
sources, no out-of-scope belief, and at least a 2x token reduction (observed
5.31x). The two arm defects above are printed, never required, so a future
improvement cannot fail this run.

Productisation finding: **neither existing entry point is sufficient on its own**
for compact resumption. A scoped compile that also carries the soft-memory lane
is the missing capability; it is a production change and needs its own reviewed
slice.
