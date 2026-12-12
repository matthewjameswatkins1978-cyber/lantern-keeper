# LK-MIMO Phase B — Five-arm pilot design (draft, no resources touched)

**Mission:** LK-ACCELERATION-001 · **Agent:** LK-MIMO (Agent 2)
**Revision:** `50e93a600940563cd18b31864d663280619e634a`
**Status:** DESIGN ONLY — no shared experimental resource has been read,
changed, or scheduled. Blueberry/laboratory coordination (Pip + operator)
is a hard prerequisite before any run.

## 1. Question and hypotheses

Does structured external memory measurably help agents complete tasks,
avoid repeated mistakes, resume work and transfer experience — and which
arrangement does so most economically?

- **H1 (memory vs none):** arms C/D beat arm A on repeated tasks,
  resumption and changed-requirements families.
- **H2 (cheap vs fancy retrieval):** B2 (exact + lexical, the native
  ranked lanes) matches or beats B1 (vector) on this corpus at lower cost;
  B1 is included because the roundtable asked, not because the repo has it.
- **H3 (experimental mechanisms):** D beats C specifically on the
  misleading/obsolete-information and resumption families — closure,
  evidence bundles, retired-value disclosure, door reopening, applicability
  gating — not on generic recall.
- **H0 (honest null):** at small n, no arm differs. Reported as-is.

## 2. Arms and how each is built (reuse first)

| Arm | Arrangement | Implementation |
|---|---|---|
| A | Stateless agent | Same model + prompt, zero memory material in context |
| B1 | Conventional vector retrieval | **TF-IDF cosine over the corpus, computed in-harness** (model-free, no provider, ~50 lines). An embedding-model variant is DEFERRED pending explicit authorization — it would add a provider/dependency the mission did not approve |
| B2 | Strong exact + lexical retrieval | Native ranked lanes (`search_ranked` exact/identifier/BM25) + `lighting_core::lexical` scoring, top-k within the same token budget |
| C | Existing Lantern Keeper | `EpistemicService::compile_context` pack (the shipped path) |
| D | Experimental mechanisms | C plus rung-2 contradiction closure, rung-3 evidence bundles, envelope-v2 `retired_values`/orientation fields, door-reopening candidates, LK-14 applicability verdicts (as they land) |

All arms share: model identity (per run), system prompt skeleton, tool
availability, output schema (first DECISION/ANSWER line scored), token
budget, and the same corpus snapshot.

## 3. Task families (mapped to existing fixtures — no new corpora needed)

| Family | Source material |
|---|---|
| Repeated task | `bench/deep-recall/cases.json` cue → answer, second pass with changed distractors |
| Near transfer | `fixtures/adaptive-lesson/lesson-corpus-v1.json` held-out cues (new phrasings) |
| Far transfer | New phrasings of the same failure conditions (split: develop on half, hold out half) |
| Changed requirements | EW6 corpus pattern: supersede a belief (e.g. endpoint change) and ask for current state |
| Project resumption | `fixtures/ew6-resume/corpus.json` — envelope vs handover vs nothing (extends the measured 4.96x trial) |
| Misleading / obsolete remembered info | Superseded belief + stale lesson + a look-alike cue (FD-09/FD-10 families, converted to `hard` once PR-B lands) |

**Contamination control (FD-13):** task phrasing must not leak the remedy
through the failure-code name; the no-memory arm must not be able to score
by reading comprehension. Each task family gets a phrasing review pass
before the pilot, and arm-A performance is itself a contamination canary
(chance-level expected where the answer is not derivable from the prompt).

## 4. Metrics (reported separately — no composite score without a stated weighting)

Per task and per arm: task correctness (pre-registered rubric, exact-line
scoring), successful completion, repeated mistakes (same error across
passes), prompt tokens, completion tokens, memory-write tokens/records,
model calls, database operations, retrieval latency (ms, p50/p95 over the
run), total elapsed time, and monetary cost where the lane reports it
(estimates labelled as estimates — OpenCode prepaid buckets are not a bill).

## 5. Phases and gates

1. **Harness validation (deterministic, no model):** every arm's context
   assembly runs against a frozen corpus snapshot; assert budgets, whitelist
   closure, abstention behaviour, and that B1/B2/C/D return the expected
   record ids for gold cues. Gate: all structural assertions green — a
   model run on a broken harness is wasted spend.

   **Gate 1 - B1/B2 arms over `bench/deep-recall`, RECORDED**
   (`crates/lantern-mcp-core/tests/pilot_harness_gate.rs`, 1 test, all
   mechanics green: determinism, item budget, honest abstention exactly on
   the four signal-free negatives):

   | arm | recall@1 (of 8) | recall@5 | abstains (of 4) |
   | --- | --- | --- | --- |
   | B1 TF-IDF cosine | 7 | 7 | 4 |
   | B2 exact + lexical (`assemble_context`) | 8 | 8 | 4 |

   B1's single miss is dc-04 (`pochad`, a truncated prefix): a whole-token
   vector cannot see the shared-prefix rule that B2 owns - the miss class
   is structural, not tuned. This is preliminary H2 evidence (B2 >= B1 on
   this corpus with zero added dependencies), measured, not claimed: n=12
   cases, selection layer only, no fetch gate and no model involved.

   **Gate 1 - C/D arms: covered by existing suites (cross-references, no
   duplicate tests written):** C-arm pack assembly and whitelist closure
   are gated by `ew6_resumption_fixture` and `continuation_envelope_v2`
   (5 gates incl. availability-term exclusion and retired-value naming);
   D-arm mechanisms are gated by `contradiction_closure` (7),
   `evidence_bundle` (3), `door_reopening` (4). The D-superset property
   (additions never displace C content) holds by construction - selection
   runs before closure/bundle rendering - and is re-asserted implicitly by
   those suites passing unchanged after each rung landed.
2. **Small pilot:** 2 task families × 3 tasks × 5 arms, n=2 paired runs
   where affordable; paired by task and seed order.
3. **Scale only if gates 1–2 show signal:** add families, raise n, add the
   second model family (affordability check per run against the prepaid
   ladder).

## 6. Open dependencies (none of which this document resolves)

1. **Blueberry/laboratory coordination (hard prerequisite):** confirm with
   Pip and the laboratory operator that shared resources are available and
   no running job is interrupted. Nothing starts before that.
2. **B1 embedding choice:** TF-IDF proposed (model-free, conventional);
   embedding-model variant needs explicit authorization (new provider).
3. **Model lane:** per the standing ladder — `opencode-go/*` prepaid first;
   never switch lanes mid-comparison (model identity is an experimental
   control).
4. **PR-B (#51):** its applicability gate is part of arm D's definition;
   until it merges, arm D runs without the compile-boundary lesson gate and
   the report says so.
5. **Cost ceiling:** propose ≤ 2 prepaid-ladder runs for gate 2 before any
   further spend discussion with Matthew.

## 7. Acceptance for this design

- Every arm, family, metric and control above is implementable from
  existing fixtures without new infrastructure.
- The deterministic harness gate makes the first model run the SECOND
  thing that can fail, not the first.
- No claim of improvement is permitted without: exact tested revision,
  pre-registered rubric, paired comparison, and an independent-verification
  pass over the scoring (re-score a sample blind).
