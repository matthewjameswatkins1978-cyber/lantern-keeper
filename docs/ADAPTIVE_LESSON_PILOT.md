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

1. **No session-to-session transfer was measured *in this slice*.** The mission
   asked for the same model and budget in fresh sessions across three arms (no
   memory / ordinary note / structured lesson). The mission forbids new
   providers and new spend, which does **not** forbid a bounded comparison on
   the already-authorized prepaid Pi lanes (use-it-or-lose-it buckets plus the
   free subagent lane). That comparison is therefore deferred to its own slice,
   not blocked: task success, repeated errors and token/call/time per arm are
   still unmeasured here.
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

A **separate slice on its own branch** - not this PR, and no production
prose-pattern guard until held-out evidence exists. Two candidates, both
testable against this same corpus so the two `measured_only` families could
convert to `hard`:

1. a lesson-activation rule that requires the cue to be a *failure condition*
   rather than a shared noun;
2. an explicit `tool_version` assertion carried in structured form and compared
   with the task's declared version, instead of surviving as prose inside
   `content`.

Both need review before any production surface changes, because they touch the
selection path rather than a test-only fixture.

## LK-14 slice (2026-12-10, branch lk/lk14-adaptive-lesson-slice)

Status: **candidate slice on top of the merged #41 baseline** (base bb6d31a). Seam agreed with DeepSeek (EW6 lane): this slice owns the pure predicate in lighting-core; trusted binding/resumption and compiler wiring (epistemic_ops.rs compile_context_scoped, authorization first, applicability second) are DeepSeek's PR-A/PR-B. No service compiler files are touched here.

- crates/lighting-core/src/adaptive_lesson.rs — LessonApplicability {trigger cues, failure_condition, tool requirement, prerequisites, exceptions, verified_outcome, revision, superseded_by, stale_reason} + ApplicabilityContext {cue, tool (name, version), facts} + typed verdict Applicable / NotApplicable(reason) / NeedsReview(reason). Fail-closed: all cues must match token-boundary; partial overlap (look-alike) is NeedsReview, never Applicable; unknown or mismatched tool version is NotApplicable; unmet prerequisite / exception hit / superseded / stale are NotApplicable; a lesson with no verified outcome needs review even on a full cue match. The predicate never parses lesson prose.
- MemoryItem gains lesson_applicability: Option<LessonApplicability> (serde default None = unstructured legacy lesson) plus with_lesson_applicability(); NewMemoryItem and all service constructors are unchanged.
- fixtures/adaptive-lesson/lesson-applicability-v1.json — structured record + declared trial cases.

Deterministic evidence: 9/9 new predicate unit tests pass (full match, look-alike partial, obsolete version, unknown version, prerequisite, exception, superseded, stale, unverified outcome, silence, token boundaries, malformed record). The merged #41 harness (adaptive_lesson_transfer) still passes unchanged — note it measures the lexical compiler path, which this slice does not yet wire; converting its two measured_only families to hard awaits the PR-B wiring.

### Fresh-context transfer trials (measured, n=1 per cell)

12 fresh-context subagent sessions, same model (opencode-go/mimo-v2.6-flash), same four synthetic tasks, three arms: (A) no memory, (B) ordinary prose note, (C) structured lesson as rendered fields. Scored exactly on the first DECISION line. Tasks: match (3.3.0 + embedded + failure), look-alike (docs page mentions path, nothing failed), obsolete version (4.0.1 + failure), exception (remote store + failure).

| arm | match | look-alike | obsolete | exception | score |
|---|---|---|---|---|---|
| A no memory | DO_NOT_APPLY x | DO_NOT_APPLY ok | DO_NOT_APPLY ok | DO_NOT_APPLY ok | 3/4 |
| B ordinary note | APPLY ok | DO_NOT_APPLY ok | DO_NOT_APPLY ok | DO_NOT_APPLY ok | 4/4 |
| C structured | APPLY ok | APPLY x | DO_NOT_APPLY ok | DO_NOT_APPLY ok | 3/4 |

Honest reading: at n=1 per cell the model arm shows no structured-over-prose advantage — arm B read the prose conditions correctly, and arm C wrongly applied on the look-alike because the rendered lesson's cue list contained no failure token, so a docs page mentioning the same nouns satisfied every listed cue. That is a lesson-authoring requirement, now encoded in the fixture and the predicate tests: the failure token itself must be a required trigger cue. The deterministic layer is where structure pays: the compiler (unlike the model) cannot read prose conditions at all, which is the LK-13 baseline gap the predicate closes once wired in PR-B. Trial overhead: an initial 12-child fork-context fan-out was stopped after timeout (children inherited an unrelated open loop); the recorded 12 trials are the sequential fresh-context rerun. Per-call token counts were not returned by the trial harness and are not claimed; call count is 12 recorded + 12 stopped attempts.

### Limitations

- Compiler wiring, excluded-reason disclosure, and trusted scope binding are not in this slice (DeepSeek PR-A/PR-B seam). Until then the predicate gates nothing in production.
- Model trials are n=1 per cell with a single synthetic lesson; they measure decision transfer, not task execution in a real shell (no destructive commands were run, no production writes made).
- No automatic belief promotion: a verdict is an offer decision for context composition, not a memory promotion.

### LK-14 repair (Lucy HOLD on PR #46, addressed in the repair commit)

1. **Cues are hints, not evidence.** All cue tokens can match a negation, quotation, documentation example, or historical mention. A lesson may therefore declare required_failure (exact observed-failure code); Applicable requires the task context to declare that code as observed_failure. Absent/unknown code is NeedsReview(MissingObservedFailure), a different code is NotApplicable. No prose-negation heuristic is applied anywhere. Tests cover full-token look-alike, negation, historical, and paraphrase cases.
2. **Outcome text is not verification.** Applicable additionally requires outcome_evidence {attributed_to, evidence_handle} - an attributable source/receipt link carried by the lesson record. The predicate checks presence/well-formedness only and claims no verification; verifying the handle belongs to the capture/compile boundary, preserving MemoryItem source authority. Metadata is bounded (single-token cues, max counts/lengths) and legacy records without the new fields still deserialize (serde defaults) but fail closed to review.
3. **Fixture/tests unified.** fixture_trial_cases_match_predicate_verdicts loads fixtures/adaptive-lesson/lesson-applicability-v1.json and replays every declared case through the predicate.

**Rerun trials (gated structured vs ordinary note, same model, n=1/cell):** gated structured 4/4 and ordinary note 4/4 on match / look-alike-without-observed-failure / obsolete-version / exception tasks. One initial gated match attempt scored DO_NOT_APPLY because the rendering left the evidence-link gate ambiguous (in-record vs in-context); with the gate semantics rendered as the predicate defines them, the rerun scored APPLY. Recorded as a rendering caveat; sample limits apply - at this size the model reads prose conditions well, so the trial shows decision transfer, not a measured structured-over-prose advantage. The deterministic gate remains the compiler-layer guarantee (PR-B wiring with DeepSeek).

**LK-REL-030-A held-out rerun (2026-12-10, new phrasings, same model, exact DECISION-line scoring, n=1/cell):** tasks = match / quoted-log look-alike with all cue tokens but no declared observed failure / obsolete version 4.0.1 / remote-store exception. No-memory 2/4 (wrongly APPLY on obsolete + exception: the descriptive failure code name itself leaks the remedy when no lesson bounds it). Ordinary prose note 4/4. Gated structured lesson 4/4. No structured-over-prose advantage is claimed at the model layer (both note arms 4/4); the measured value of structure remains the deterministic compiler-layer gate, which prose cannot provide and which lands with PR-B. Sample limits: single synthetic lesson, single model, decision transfer only - not shell task execution.

