# LK-MIMO Phase C — Failure Dossier (seed) for LK-ASTRA

**Mission:** LK-ACCELERATION-001 · **Agent:** LK-MIMO (Agent 2)
**Revision:** `6ec2ccea12aaa9f74d73e7b7cb8dc69bbcaa437d` (`lk/mimo-retrieval-001`)
**Date:** 12 December 2026

Concrete problems, not speculative descriptions. Each entry preserves input,
environment, relevant memory, retrieval trace (as recorded), the failure,
expected behaviour, verified outcome, and a minimal reproduction. Entries are
labelled **FIXED** (regression oracle committed) or **OPEN** (still live at
this revision). FD-08 was promoted from hypothesis to mechanism-verified by
committed tests on both surfaces.

Harness convention used throughout: `RUST_MIN_STACK=33554432` (ci.yml:26-27).

---

## FD-01 — The budget prevented a pack instead of cutting one · FIXED

- **Input:** recall/context request whose cue names a one-sentence source.
  Corpus: the source (1 sentence), a 5682-char report *about* that source, a
  `longer` doc, a second report. Limits: `item_budget 1, token_budget 512`
  and `item_budget 8, token_budget 4000`.
- **Environment:** hosted worker recall/context path, LK-DOGFOOD-020-A,
  baseline `ef6d817`; observed by Matthew in production Chat at 16:15 UTC.
- **Relevant memory:** the one-sentence source the user asked for.
- **Retrieval trace:** `pack_ranked` stopped at the first candidate that did
  not fit (`truncated=true; break`) → with 1/512 the result was
  `[] , truncated=true, no_match=false`: the budget had not cut a pack, it
  had prevented one. With 8/4000 the oversized report fit, the next candidate
  exceeded the remainder, the loop stopped, and the source stayed out.
  Secondary defect: `context_score` counts distinct query tokens, so source
  and report-about-it tied, and the tie-break was newest-first → the
  commentary outranked the statement.
- **Agent action:** user asked for the source's context; the pack was empty
  or led by the report.
- **Expected:** the source is cheap and must be present; the report ranks
  after it.
- **Verified outcome:** baseline run: 3/9 tests failed; after fix (`c69afc0`):
  9/9. `1/512 → [original] tokens=32`; `8/4000 → [original, longer, report,
  report]`; quoted/cue queries rank `original` first.
- **Minimal reproduction:**
  `cargo test -p lantern-mcp-core --test context_packing_regression`
  — `small_budget_returns_the_short_source_instead_of_nothing`,
  `eight_item_budget_includes_the_source_and_stays_within_budget`,
  `a_quoted_sentence_ranks_its_source_first`.
- **Pattern for Astra:** a hard budget implemented as loop termination
  converts a *bound* into an *outage*; disclosure flags (`truncated`) can
  then be true while nothing was actually cut.

## FD-02 — A shipped fix ranked a straddling substring above real score · FIXED

- **Input / oracle pair:** query `red otter`. Candidate A: "A bored otter."
  (contains the literal characters across a word boundary, overlap score 1).
  Candidate B: "The otter is red." (score 2, no phrase).
- **Environment:** `lantern-mcp-core` recall comparator, LK-DOGFOOD-020-A
  *review round*, commit `0dc526e` (the review disproved the ordering shipped
  in `c69afc0` — the builder's own fix was wrong).
- **Retrieval trace:** comparator put "contains the query as a substring"
  ahead of overlap score → A outranked B; the doc's claim "a phrase implies
  maximal coverage" was false.
- **Expected:** score leads; phrase is a tie-break among equal scores and
  must sit on token boundaries at both edges.
- **Verified outcome:** after `0dc526e`: score unconditional primary key,
  boundary-checked UTF-8-safe phrase key, length only on genuine phrase ties;
  16 regression tests added; `mcp-core 36 unit + 16 regression green`,
  `fmt --check 0`, `clippy -D warnings 0`.
- **Minimal reproduction:**
  `cargo test -p lantern-mcp-core --test context_packing_regression`
  — `review_oracle_score_beats_a_straddling_substring`,
  `phrase_matches_require_token_boundaries_on_both_edges`,
  `sorted_output_is_monotonic_and_phrase_key_never_outranks_score`.
- **Pattern for Astra:** independent review caught a confident, tested,
  wrong ordering. Lexical "phrase" heuristics can be *anti*-correlated with
  coverage; any derived ranking key needs an adversarial oracle pair, not
  just happy-path tests.

## FD-03 — Exact identifier missed when the note was recorded under an alias · FIXED

- **Input:** exact identifier lookup on a hosted note whose source alias was
  registered but not joined first.
- **Environment:** hosted D1 recall, LK-12A hold, branch merged via #39
  (`d5660ca` fixes review findings on top).
- **Failure:** alias rows were not the outer loop of the join, so
  identifier recall missed alias-recorded notes; registration accepted
  nonexistent targets; pre-0005 schema errors surfaced as opaque failures.
- **Expected:** alias-first join, registration only for an existing active
  note in the same scope, fail-closed explicit missing-schema message,
  migration-before-worker ordering.
- **Verified outcome:** `d5660ca`: CROSS JOIN pins `source_alias` outer loop
  + `memory_item_source_scope` index; VM-step scaling test proves hit/miss
  steps constant 69/43 across 250→2000 corpus; `MAX_ALIAS_CHARS=120` shared
  with lookup. Details in `docs/lk-import-recall-001.md`, statement tests in
  `crates/lighting-store-d1/tests/`.
- **Pattern for Astra:** an exact-lookup lane is only as exact as its join
  order; "exact" claims must be proven against alias/registration paths.

## FD-04 — Marker–Episode cap not enforced honestly · FIXED (pointer)

- **Failure:** the Marker–Episode result cap (CONTENT-1) was declared but
  not enforced on the read path; a bounded claim silently returned more.
- **Environment:** marker retrieval, fix `665069c` (commit body is minimal —
  treat this entry as a pointer; recover detail from `git show 665069c` and
  `crates/lighting-service/tests/marker_retrieval_bounds.rs` before citing
  numbers).
- **Pattern for Astra:** declared bounds need an enforcement test at the
  exact surface that claims them.

## FD-05 — Section retrieval: 8 MiB instead of 256 KiB, wasm32 u64 wrap, non-resumable continuation · FIXED

- **Failure:** `plan_sections` enforced no aggregate bound (up to ~8 MiB
  across matched sections vs the intended `MAX_SECTION_TOTAL_BYTES=256KiB`);
  `parse_get_section` narrowed `max_bytes` into u32 on wasm32 (wrap
  accepted); continuation offsets were relative, so a client could not
  resume reliably.
- **Environment:** EW5 hosted section retrieval, hold fix `6462232`.
- **Verified outcome:** aggregate bound + `budget_truncated` /
  `omitted_sections` / `total_bytes_returned` disclosure; absolute
  `next_offset` resumable via `lantern_get_source`; u64 wrap refused;
  regressions for aggregate+omission, multibyte boundary continuation, u64
  wrap, GetSection authorization, wrong-scope confinement.
- **Pattern for Astra:** budgets must be aggregate, not per-item; integer
  narrowing at the wasm boundary is a trust boundary; resumability needs
  absolute offsets.

## FD-06 — Structured lesson applicability captured then silently dropped · OPEN (PR #51 pending)

- **Input:** any capture carrying `MemoryItemRequest.lesson_applicability`.
- **Environment:** native capture/compile boundary; LK-14 (#46) added the
  field; EW6 PR-A (#47) added scoped capture.
- **Failure:** `remember_soft` never read the field — accepted and
  discarded, so *no structured lesson could be created through the API at
  all* and the entire applicability path was dead code. Caught on the first
  run of PR-B's test (`the applicable lesson must be disclosed in
  lesson_decisions`, zero decisions).
- **Expected:** malformed applicability refused at capture; applicability
  evaluated only after authorization; outcome-evidence handles verified
  against evidence already in the pack; self-attestation refused.
- **Verified status:** PR #51 (OPEN, CI 4/4 green, MERGEABLE) implements the
  gate; until it merges the predicate is unwired. **OPEN.**
- **Minimal reproduction:** PR #51 branch,
  `cargo test -p lighting-service --test ew6_applicability_wiring`.
- **Pattern for Astra:** a DTO field with no reader is indistinguishable
  from a working feature — "accepted by the API" is not "applied by the
  semantics".

## FD-07 — Hosted recall cannot recall ordinary notes at all · OPEN

- **Input:** any recall for an ordinary note on the hosted surface.
- **Environment:** hosted D1 worker vs native SurrealKV service; DeepSeek
  Phase A audit (`docs/lk-deepseek-001-phase-a-audit.md`,
  branch `lk/deepseek-infra-001`).
- **Failure:** hosted recall is belief-lane only
  (`crates/lighting-store-d1/tests/recall_matrix.rs`); the fetch gate is
  `LIKE %token%` recorded as parity with the *old* native scorer; the worker
  itself reports ranking as "not native compile_select parity"
  (`apps/lighting-worker/src/lib.rs`). `apps/lighting-worker` is outside the
  root cargo workspace, so `cargo test --workspace` never builds it.
- **Expected:** one canonical memory semantics across surfaces (mission
  invariant); at minimum, honest per-surface capability disclosure.
- **Verified status:** divergence documented with file:line; **OPEN** —
  native and hosted must be measured as separate baselines until DeepSeek's
  consolidation work lands.
- **Pattern for Astra:** the same question gets different answers depending
  on surface; any cognitive evaluation must record *which lane served*.

## FD-08 — Native store abstains on transpositions where the MCP layer fuzzy-retrieves · VERIFIED by mechanism tests on both surfaces

- **Input class:** transposition typo cue (`ottar` for `otter`; `pochaed`
  for `pochade`).
- **Environment / two surfaces:**
  1. **MCP layer** (`lantern-mcp-core`): `assemble_context` exact pass finds
     nothing, then `assemble_context_fallback` runs `rank_recall_fuzzy`
     (edit-distance tolerance; exact token hits score 2, tolerated typos 1,
     so fuzzy can never outrank an exact hit) and discloses
     `fuzzy_fallback=true, item_fuzzy=true`.
  2. **Native store recall** (`lighting-store-surreal`): lanes are exact /
     case-insensitive literal substring / BM25 over whole tokens. A
     transposition matches none → honest abstain.
- **Verified outcome (committed oracles, both sides):**
  - MCP: `crates/lantern-mcp-core/tests/context_packing_regression.rs`
    `fallback_disclosure_separates_which_pass_answered_from_how_an_item_matched`
    — exact pass empty for `ottar`, fallback returns the source, `fuzzy=true`.
  - Native: `crates/lighting-store-surreal/tests/deep_recall_runtime.rs`
    case dc-05 `pochaed` → abstain (4/4 negative cues correct), by design.
- **Status:** the *mechanism* difference is proven by tests on each surface
  with the same cue class; a single side-by-side run of one cue against one
  corpus on both lanes at `6ec2cce` is optional polish, not a gap.
- **Pattern for Astra:** two shipped surfaces answer the same typo
  differently — one retrieves with disclosure, one abstains with disclosure.
  Both are honest; an agent that switches surfaces silently changes
  behaviour. Any evaluation must record which surface served the query.

---

## FD-09 — Lexical look-alike: a build-failure lesson offered for a slow-test task · OPEN

- **Input / environment:** LK-13 adaptive lesson pilot
  (`fixtures/adaptive-lesson/lesson-corpus-v1.json`,
  `crates/lighting-service/tests/adaptive_lesson_transfer.rs`, recorded run on
  branch `lk/lk13-adaptive-memory-pilot`). Task cue: "cargo test rebuilds the
  target directory" (slow-test problem).
- **Retrieval trace:** activation is lexical token overlap —
  `memory_relevance_details` counts shared tokens, `score > 0` — so the pack
  offered `lesson-cargo-target` (a build-failure lesson). Measured family
  `wrong_activation`: labels=3, met=2, **wrong_activation=1**; family
  `stale_applicability`: labels=1, met=0, wrong=1.
- **Expected:** a lesson fires on its failure condition, not on shared nouns.
- **Verified status:** root cause identified and structurally addressed by the
  LK-14 predicate (merged `663d198`: cues are hints; `required_failure` gates
  applicability; partial overlap is NeedsReview, never Applicable) — but the
  predicate gates nothing until PR-B (#51) wires the compile boundary. The
  lexical path still misactivates today. **OPEN.**
- **Minimal reproduction:** `cargo test -p lighting-service --test
  adaptive_lesson_transfer -- --nocapture` (per-family counts print).
- **Pattern for Astra:** token overlap measures vocabulary, not problem
  identity; any cue-overlap activation needs an independent failure-condition
  gate.

## FD-10 — Version-scoped lesson survives only as prose the compiler cannot read · OPEN

- **Input / environment:** same LK-13 corpus: a lesson declaring
  `tool_version 3.3.0` offered for a `4.0.1` task (family
  `stale_applicability`, offered `lesson-doctor-330`).
- **Failure:** `MemoryItem` had no version/scope field, so version scope
  lived inside `content` prose; the compiler never parses prose (by design).
- **Verified status:** LK-14 added structured `ToolRequirement` (exact string
  equality, no range semantics) to `LessonApplicability`; unknown/mismatched
  version is NotApplicable. Gated in production only after PR-B (#51).
  **OPEN** until then.
- **Pattern for Astra:** a condition that the decision layer cannot read is
  not a condition — it is decoration.

## FD-11 — Frozen handover presents retired values as current · FIXED (by the bounded resumption envelope)

- **Input / environment:** EW6 held-out trial
  (`docs/lk-ew6-scoped-soft-memory-implementation.md` §4): two fresh child
  agents, same model, one artifact each — arm A frozen handover vs arm B
  scoped resumption envelope.
- **Failure:** arm A asserted `tool_version 3.3.0` and
  `health_endpoint /health/live` as CURRENT when held-out state was
  `4.0.1` / `/health/ready` — **0/2 on the changed values it claimed** — and
  could not state the live prerequisite at all. Arm B was correct on all
  four changed fields at 4.96x fewer tokens (1896 vs 382).
- **Verified status:** FIXED by construction for the envelope path: stale
  records are reported under `stale`/`retired_values`, never as current
  (v1 fixture gates + my `retired_values` extension at `614c062` now names
  the retired value itself). Limitation: single trial, one handover.
- **Pattern for Astra:** a snapshot does not know it is stale; only a
  live join against current state can tell a retired value from a live one.

## FD-12 — Structured lesson misapplied at the model layer when the cue list lacks the failure token · FIXED (authoring rule) with rendering caveat

- **Input / environment:** LK-14 fresh-context transfer trial, arm C
  (structured lesson as rendered fields), n=1/cell, same model.
- **Failure:** APPLY on the look-alike task — the rendered lesson's cue
  list contained no failure token, so a docs page mentioning the same nouns
  satisfied every listed cue (score table: arm C look-alike x).
- **Expected:** look-alike without a declared observed failure stays
  DO_NOT_APPLY.
- **Verified status:** rule discovered and encoded — *the failure token
  itself must be a required trigger cue* — now in the fixture and predicate
  tests; reruns scored gated structured 4/4 and ordinary note 4/4. One
  initial gated attempt scored DO_NOT_APPLY because rendering left the
  evidence-link gate ambiguous (recorded as a rendering caveat). Sample
  limits: n=1/cell, single synthetic lesson, decision transfer only.
- **Pattern for Astra:** structure only helps if the structured fields
  carry the discriminating condition; a structured record with prose-only
  conditions behaves like prose.

## FD-13 — Descriptive failure codes contaminate the no-memory baseline · METHODOLOGICAL (not a product defect)

- **Observation:** LK-REL-030-A held-out rerun — the no-memory arm scored
  2/4, wrongly APPLYing on obsolete-version and exception tasks, because
  "the descriptive failure code name itself leaks the remedy when no lesson
  bounds it" (doc's own reading).
- **Why it belongs here:** any Phase B pilot arm A (stateless) baseline is
  vulnerable to the same contamination: task wording that names the failure
  can leak the answer without memory. Task families must be phrased so the
  remedy is not derivable from the failure name, or arm A measures reading
  comprehension instead of memory value.
- **Status:** methodological constraint for pilot design, carried into the
  Phase B design document.

---

## FD-14 — A never-apply baseline scores 3/4 on a withholding-heavy held-out set · METHODOLOGICAL (not a product defect)

- **Observation:** LK-14 fresh-context transfer trials
  (`docs/ADAPTIVE_LESSON_PILOT.md`, LK-14 slice table), arm A (no memory):
  `DO_NOT_APPLY` on the match task (wrong — the lesson should apply) and
  correct on look-alike, obsolete and exception → **3/4**. Three of four
  tasks expect withholding, so a policy that never applies scores 75% by
  construction.
- **Why it belongs here:** FD-13 showed wording can leak the remedy; this is
  the mirror image — the label distribution leaks the score. Raw arm-A
  accuracy measures the class mix, not memory value. n=1 per cell cannot
  support an arm ranking either way (the doc's own reading).
- **Expected:** pilot rubrics report per-class rates (applicable-expect vs
  withheld-expect) beside any accuracy figure, and read a baseline against
  that split. Carried into the M6 frozen manifest as the `class_balance`
  control.
- **Status:** standing scoring rule; no arm comparison was claimed from the
  skewed figure. **OPEN as a rule, closed as a hypothesis.**
- **Pattern for Astra:** a baseline's accuracy is only meaningful beside
  the class distribution it was scored on; record the distribution with
  the score.

---

## Negative controls (NOT failures — recorded so they are never mined as such)

`bench/deep-recall/cases.json` dc-05 (`pochaed` transposition), dc-07
(English cue vs Welsh-only body), dc-09 (`around the 23rd`, no lexical
signal), dc-10 (`zebra giraffe`) are **expected abstentions**. The native
ranked lane abstains on all 4/4 and recalls 8/8 gold cases at rank 1
(`deep_recall_runtime`, verified at `9ec43a0`). They are correct behaviour,
not dossier material. (Mimo checkpoint initially mislabelled dc-05/dc-09 as
misses — corrected here.)

`ew6_heldout_resumption` arm C ("unscoped resumption") reports a
cross-project leak **by design**: without the scope binding, foreign-project
records enter the pack. It is a reported control, not a failure — the
scoped arm B is the one gated to exclude those terms.

## Open follow-ups

1. ~~Verify FD-08~~ — DONE during this mission: both surfaces now carry
   committed oracles (see the upgraded FD-08 entry).
2. **Cross-lane decisions gap (found during Phase E, `614c062`):** a
   continuation pack cannot carry "relevant decisions" because the
   epistemic soft-memory lane has no `Decision` record kind —
   `MemoryItemKind` (Quote/Idea/Fragment/Lesson/OpenLoop/Tension/
   RejectedPath/NegativeConstraint/...) and `MemoryKind`
   (Decision/Instruction/Lesson/Gotcha/...) are different enums over
   different stores, and `compile_context` only reads the former.
   Evidence: `crates/lighting-service/tests/continuation_envelope_v2.rs`
   (design note in the header; an always-empty field was rejected as
   dishonest). For Astra: orientation incompleteness here is a structural
   lane boundary, not a retrieval miss — the question is whether the
   continuation operation should join both lanes or whether decisions
   belong in beliefs.
3. ~~Mine `docs/ADAPTIVE_LESSON_PILOT.md` and `ew6_heldout_resumption` for
   measured lesson-application failures~~ — DONE (increment 3): FD-14
   (never-apply baseline on a skewed set) and the arm-C unscoped-leak
   control in the negative-controls section; the wrong-activation and
   version-prose failures were already FD-09/FD-10, and FD-11 already
   covers the frozen handover.
4. Every dossier entry above should gain a one-line "attention cost of the
   failure" (what the agent wasted) once Phase B pilot instrumentation
   exists.
