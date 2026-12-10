# LK-13 — Adaptive lesson / muscle-memory pilot

Status: **candidate slice, unmerged**. Branch `lk/lk13-adaptive-memory-pilot`,
worktree `D:\Projects\lantern-lk13`, based on `origin/master` @ `1794465`.

## Objective

Test whether a *structured lesson* — an ordinary `MemoryItem` of kind `Lesson`
(or `NegativeConstraint`) whose content states a trigger cue and a preventive
rule — prevents repeated agent errors better than an ordinary note, using only
mechanisms that already exist in this repository.

Nothing here adds a record type, a database, a background agent, an inference
provider, or a schema field.

## Method

`fixtures/adaptive-lesson/lesson-corpus-v1.json` +
`crates/lighting-service/tests/adaptive_lesson_transfer.rs`.

1. Six synthetic records are seeded into an isolated embedded SurrealKV store as
   ordinary `MemoryItem`s (no private workshop content):
   - three structured lessons (`lesson`, `negative_constraint`),
   - one corrected successor plus its retired predecessor (retired via the
     existing `archived` flag),
   - one version-scoped lesson (`tool_version 3.3.0`),
   - one unrelated control note (`reference`) that proves a non-lesson note
     still activates on its own cue.
2. Five held-out task cues are compiled through the real context compiler
   (`EpistemicService::compile_context`) — the same path Lantern uses to hand
   context to an agent.
3. Each task labels which records **must fire**, which **must stay silent**, and
   which **must never surface** again.
4. Families marked `hard` are gated; families marked `measured_only` are
   reported, because the baseline is predicted to fail them.

Measured observables: which records are offered (`pack.soft_memories`), which
reach the candidate set (`retrieval_trace.candidate_memory_ids`), and budget
adherence. Per-family counts are printed with `--nocapture`.

## Observed result (recorded run, this worktree)

```
lk13 family correct_activation     tasks=1 labels=4 met=4 wrong_activation=0
lk13 family correct_silence        tasks=1 labels=5 met=5 wrong_activation=0
lk13 family correction_precedence  tasks=1 labels=5 met=5 wrong_activation=0
lk13 family stale_applicability    tasks=1 labels=1 met=0 wrong_activation=1
lk13 family wrong_activation       tasks=1 labels=3 met=2 wrong_activation=1
lk13 measured lookalike_task [wrong_activation]: offered ["lesson-cargo-target", "constraint-d1-alias-corrected"]
lk13 measured outdated_tool_version [stale_applicability]: offered ["lesson-doctor-330"]
```

What is proven deterministically:

- **Correct activation.** A cue naming the failure offers the lesson that
  prevents it (`4/4` labels, including "the unrelated records stay silent").
- **Correct silence.** With no cue overlap, healthy *active* records stay out of
  the pack. Silence is a correct outcome and is labelled as such — this is the
  counterexample case the pilot required.
- **Correction precedence.** The corrected constraint fires and its retired
  predecessor never reaches the candidate set; the retired record is still
  retrievable only through an explicit `include_archived` read, so retirement is
  distinguishable from loss.
- **Budget discipline.** Item budget is never exceeded; every fixture ref
  resolves; a silently dead harness cannot pass.

What is *measured and still wrong* — the honest finding:

- **Wrong activation on a look-alike task.** A build-failure lesson is offered
  for a slow-test task, because activation is lexical token overlap
  (`memory_relevance_details` counts shared tokens, `score > 0`). The pack
  offered `lesson-cargo-target` for "cargo test rebuilds the target directory".
- **No version applicability.** `MemoryItem` has no version or scope field, so a
  `tool_version 3.3.0` lesson is offered for a `4.0.1` task. Version scope
  currently survives only as prose inside `content`, which the compiler cannot
  read.

## Limitations (explicit)

1. **No session-to-session transfer was measured.** The mission asked for the
   same model and budget in fresh sessions across three arms (no memory /
   ordinary note / structured lesson). That needs model inference, which the
   mission forbids (no new provider, no spend). This slice measures the
   deterministic memory layer only; task success, repeated errors and
   token/call/time-per-arm remain unmeasured.
2. **No semantic matching.** The lexical baseline cannot distinguish "same
   words" from "same problem". The two `measured_only` families exist to keep
   that boundary visible instead of hiding it behind a green run.
3. **Debug-build stack.** Embedded SurrealKV overflows the default debug test
   thread stack on this machine. The new harness runs on an explicitly sized
   thread so callers do not need `RUST_MIN_STACK`. Observed during this slice:
   the pre-existing `lanternbench` binary overflows the same way at this base
   revision (`git diff` shows `lanternbench.rs` untouched), and all four of its
   tests pass with `RUST_MIN_STACK=33554432`. That is an environment issue, not
   a regression from this slice, but it means the workspace test baseline on
   Windows needs a larger stack to be trustworthy.
4. **Synthetic corpus.** Comparison against real past agent failures (the EW6
   resumption fixture, or receipted incidents) is not done here.

## Next useful slice

Deterministic prevention for the two measured failures, without schema
expansion: a lesson-activation guard that (a) requires the cue to be a *failure
condition*, not a shared noun, and (b) extracts an explicit `tool_version`
assertion from lesson prose and compares it with the task's declared version.
Both are testable against this same corpus: the two `measured_only` families
should convert to `hard`.
