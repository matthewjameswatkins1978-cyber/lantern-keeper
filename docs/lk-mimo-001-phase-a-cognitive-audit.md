# LK-MIMO Phase A — Cognitive Capability Audit (retrieval, packs, continuity)

**Mission:** LK-ACCELERATION-001 · **Agent:** LK-MIMO (Agent 2)
**Tested revision:** `9ec43a07dcb1ed82e2a10d0c1a741360990d5259` (`lk/mimo-retrieval-001`, tracks `origin/master`)
**Date:** 12 December 2026
**Environment:** Windows 11, PowerShell 7, Rust 1.98.1, embedded SurrealKV (SurrealDB 4.0.1), debug profile.
**Stack requirement:** `RUST_MIN_STACK=33554432` for all test binaries (`.github/workflows/ci.yml:26-27` — SurrealDB 4 debug builds overflow the default 2 MiB test-thread stack; reproduced deterministically single-threaded at `4a6bb91`, not a regression).

This audit covers the mechanisms LK-MIMO owns under Phase A of LK-ACCELERATION-001. It records what exists, what was actually run, and where native and hosted behaviour diverges. It does not re-derive the infrastructure audit: see `docs/lk-deepseek-001-phase-a-audit.md` (branch `lk/deepseek-infra-001`) for storage, auth and client-surface findings.

## 0. Baseline correction (read first)

The mission kickoff checkout (`lk/pairing-provider-002 @ 4a6bb91`) was **57 commits behind `origin/master`** and did not contain LK-12A alias recall, LK-13 adaptive lesson harness, LK-14 structured applicability (#46), EW5 hosted sections, or EW6 PR-A scoped soft memory (#47). `4a6bb91` is an ancestor of master (pairing work already merged), so all work was preserved. All numbers below are measured at `9ec43a0`.

## 1. Verified baseline results (commands + numbers)

All commands run from the repo root with `RUST_MIN_STACK=33554432`.

| Suite | Command | Result |
|---|---|---|
| Ranked-lane runtime acceptance (LK-12B) | `cargo test -p lighting-store-surreal --test deep_recall_runtime` | **2/2 pass** — `recall_cases=8`, phrase baseline `hit@5=1 top1=1`, ranked `hit@5=8 top1=8`, negative cues `abstentions=4/4`, lanes used: BM25/Identifier |
| Context packing regression | `cargo test -p lantern-mcp-core --test context_packing_regression` | **16/16 pass** — deterministic ranking with declared tie-break keys, budgets hard in every direction |
| LanternBench (in-repo) | `cargo test -p lighting-service --test lanternbench` | **4/4 pass** — epistemic firewall, correction trace + zombie severance, history soft-recall stale suppression + budget, context partitions/perspectives/legacy state |
| Context reconciliation | `cargo test -p lighting-service --test epistemic_reconciliation` | **4/4 pass** — includes bounded Foreman proposal review queue |
| Scoped context (M1) | `cargo test -p lighting-service --test scoped_context_m1` | **11/11 pass** — scope-bound candidate fetch hard-capped at 128 of 138, idempotent correction receipts |
| Section ranking bench | `cargo test -p lighting-service --test section_ranking_bench` | **2/2 pass** — corpus baseline + claim-seeded sections |

**Observed failure (environment, resolved):** at default 2 MiB test-thread stack every embedded-SurrealKV suite dies with `STATUS_STACK_OVERFLOW (0xc00000fd)`; single-threaded reproduction proves depth, not concurrency. Handled: set `RUST_MIN_STACK` locally as CI does.

## 2. Retrieval lanes — what exists today

### 2.1 Native memory recall (`/recall`, `/context`) — the "ordinary ranked retrieval" lane
`crates/lighting-service/src/memory_ops.rs` (`recall`) → `crates/lighting-store-surreal/src/memory_store.rs` (`search_ranked`):

- **Lane 1 Exact** — `content = $phrase`, score 1.0.
- **Lane 2 Identifier** — case-insensitive literal substring (`string::lowercase(content) CONTAINS`), score 1.0; transpositions stay misses by design.
- **Lane 3 BM25** — full-text over the `searchable` projection (`content` + `kind`), analyzer `lantern_ws` (blank,class tokenizers, lowercase filter), `search::score`.
- Literal lanes never displaced by scored hits; `truncated` observed (fetch k+1), never assumed; bounded by `MAX_RANKED_ROWS`.
- One shared `scoped_predicates()` block for all lanes and for `search` — a ranking change cannot widen a scope (status/validity-window/project).
- Trace: `RetrievalTrace { query, candidate_memory_ids, selected_memory_ids, channel: "native-ranked", ranked_lanes }`; empty result → `abstained` with reason.
- No-phrase recall deliberately stays complete enumeration (`channel: "lexical-project-status"`) because git export and the bridge depend on it.

Evidence: `deep_recall_runtime.rs` (blind 12-case fixture pack `bench/deep-recall/`), `native_ranked_recall.rs` (HTTP surface).

### 2.2 Lexical authority (shared native/hosted)
`crates/lighting-core/src/lexical.rs` — one semantic authority: `context_tokens()` (ASCII-alphanumeric split, ≥2 chars, closed stopword list) and `tokens_match()` (exact or shared prefix with `STEM_MIN_LEN=4`). Hosted search/context cannot rank differently from native *at the token level*; hosted fetch/rank still diverges (§4).

### 2.3 Context Pack compilation (`compile_select`)
`crates/lighting-service/src/epistemic_ops.rs` — pure, portable selection seam (zero-write read contract): candidates in → pack out. No repository access, no clock, no random IDs (caller supplies `pack_id`/`created_at`).

- Deterministic scoring: lexical relevance + state×intent bonuses (`Active +2`; historical state `+3` only under history intent), then sort by score → `updated_at` → id.
- History intent makes superseded records first-class candidates (SECTION-1); historical records are **not** blindly excluded.
- Hard `item_budget` and `token_budget`; trace carries `candidate_scores`, `candidate_belief_ids`, `estimated_token_usage`.
- Stale beliefs remain disclosable candidates (fail-visible rather than silently dropped).

Evidence: `scoped_context_m1.rs`, `epistemic_reconciliation.rs`, `section_ranking_bench.rs`, `lanternbench.rs`.

### 2.4 Mode-specific retrieval surfaces that already exist
| Mode | Surface | Notes |
|---|---|---|
| Exact phrase/marker | `marker_retrieval_routes` | Marker–Episode cap enforced (CONTENT-1) |
| Project-scoped | `project_retrieval_routes` | returns `ProjectContextPackage` |
| Source outline / hosted sections | `source_outline`, EW5 `464199f` | hosted section retrieval via native outline |
| MCP recall | `lantern-mcp-core` `rank_recall` / `rank_recall_fuzzy` (`rank_key`, `rank_scored`) | deterministic, tested by `context_packing_regression` |
| Full enumeration | `MemoryRepository::search` | export/bridge contract, not ranked |

### 2.5 Provenance and traces
- `RetrievalTrace` (memory recall), `ContextTrace` (packs: candidate ids/scores, budgets, usage), registry `Trace` events appended by the epistemic service, and per-lesson `lesson_decisions` (PR-B, see §3). Retrieval explanations are preserved, not summarised away.

## 3. Adaptive lesson applicability — integration status

- **LK-14 (#46, merged `663d198`)**: `crates/lighting-core/src/adaptive_lesson.rs` — pure predicate, no I/O. `LessonApplicability { trigger_cues, failure_condition, required_failure, tool_requirement, prerequisites, exceptions, verified_outcome, outcome_evidence, revision, superseded_by, stale_reason }` with explicit bounds; `assess()` returns typed verdicts; cues are hints only, `required_failure` gates applicability; `Applicable` additionally requires an `OutcomeEvidence` link which the predicate does **not** verify.
- **EW6 PR-A (#47, merged `87598fe`)**: scoped, holder-identified soft memory capture with bounded reads.
- **EW6 PR-B (#51, OPEN, CI 4/4 green, MERGEABLE, awaiting review)**: the compile-boundary wiring — validates applicability at capture, evaluates it only after authorization, verifies `outcome_evidence` handles against evidence already in the pack (fail-closed, `MAX_OUTCOME_EVIDENCE_CHECKS=16`, self-attestation refused). **Until #51 merges, the applicability predicate is not wired into the native context compiler.**
- Hosted worker cannot reach these APIs at all (depends on `lighting-core` + `lighting-store-d1`, never `lighting-service`) — no hosted lesson applicability.
- Existing harnesses: `adaptive_lesson_transfer.rs`, `ew6_heldout_resumption.rs`, `ew6_resumption_fixture.rs`, `scoped_soft_memory_*.rs`.

## 4. Known divergences and deficiencies (reproducible)

1. **Native ≠ hosted recall (separate baselines required).** Hosted D1 recall is belief-lane only — ordinary notes are not recallable (`crates/lighting-store-d1/tests/recall_matrix.rs`); the fetch-gate `LIKE %token%` is parity with the *old* native scorer, and the worker itself reports ranking as "not native compile_select parity" (`apps/lighting-worker/src/lib.rs`). Full citation: DeepSeek Phase A audit. Effect on Phase D: arm C measurements must state which lane served them.
2. **`apps/lighting-worker` is outside the root cargo workspace** — `cargo test --workspace` never builds it (DeepSeek audit). Hosted retrieval regressions are invisible to the default local gate.
3. **Semantic/vector retrieval does not exist anywhere in the workspace** (grep `embedding|vector|cosine` over `crates/**`: no implementation). Pilot arm B1 (conventional vector retrieval) must be built as an experimental arm, not reused — and per mission invariants it stays out of the product path unless it beats the lexical lanes on held-out tasks.
4. **Literal-lane blind spots are by design but bounded:** `pochaed` (transposition) and `around the 23rd` (paraphrase of a date) abstain rather than guess (`deep_recall_runtime` cases dc-05, dc-09). Honest abstention is the shipped behaviour; fuzzy cue matching exists only at the MCP layer (`rank_recall_fuzzy`), not in the native store lane.
5. **Compile-boundary lesson wiring not on master** (PR-B open, §3) — adaptive lesson evaluation can measure the predicate today but not the end-to-end offer path.

## 5. What this audit deliberately did not do

- No storage/migration/auth/parity work (DeepSeek lane).
- No changes to retrieval code; read-only inspection plus test execution.
- No Blueberry/LanternBench external pilot changes (Phase B requires coordinating with the laboratory operator first).
- No claims about hosted retrieval numbers beyond citing the existing audit.

## 6. Next legitimate actions (Phase A → D)

1. Failure-dossier seed: convert the observed blind spots (§4.1/4.4) and any new misses from held-out runs into minimal reproductions for Astra (Phase C).
2. Phase D rung 2: ranked retrieval with necessary-evidence/contradiction closure — measure against the rung-1 numbers above.
3. After #51 merges: evaluate the end-to-end applicability offer path with `lesson_decisions` evidence.
4. Phase B pilot design (five arms) once the laboratory operator confirms shared-resource availability; B1 arm is a build item.
