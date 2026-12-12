# LK-MIMO-004 — Cognitive engineering foundations: delivered state

**Mission:** LK-MIMO-004 (parent LK-ACCELERATION-001) · **Agent:** Mimo 2.6 Flash
**Branch:** `lk/mimo-retrieval-001` · **Final revision of this report:** `79e7b2d4d7eba3ce0d97233eb99e926ea1e1f2b3`
**Date:** 12 December 2026 · **Environment:** Windows 11, PowerShell 7, Rust 1.98.1, embedded SurrealKV

This report is the delivery record for the packet's engineering programme. Each
milestone shipped as tested code, not as a proposal. Every claim below has a
command behind it.

## 1. Milestones and where they live

| Milestone | Delivered | Location | Tests |
|---|---|---|---|
| M1 recover | Test baseline re-established at `05c58e2`'s parent; PR #51 inspected | `docs/lk-mimo-001-phase-a-cognitive-audit.md` + checkpoint ledger | 61 baseline green |
| M2 evidence compatibility | Fail-closed joint-support assessment over exact provenance | `crates/lighting-core/src/evidence_compatibility.rs` | 23 |
| M3 intelligent resumption | Four-way continuation verdict (answer / state / evidence-to-resume / preserve) | `crates/lighting-core/src/resumption.rs` | 12 |
| M4 economical acquisition | Cheapest-sufficient-next-observation shadow over the real `assess()` predicate | `crates/lighting-core/src/acquisition.rs` | 12 |
| M5 query-specific invalidation | Before/after semantic-key shadow vs full-recomputation oracle | `crates/lighting-core/src/invalidation.rs` | 10 |
| M6 evaluation freeze | Frozen evaluation manifest + verification test; arms A–E and controls | `fixtures/pilot/frozen-evaluation-v1.json`, `crates/lantern-mcp-core/tests/pilot_harness_gate.rs` | 2 |
| Dossier | Increment 3: FD-14, arm-C by-design control, follow-up 3 closed | `docs/lk-mimo-002-failure-dossier-seed.md` | — |

Gates at `79e7b2d4` (all run, window-coordinated with DeepSeek):

- `cargo fmt --all -- --check` → clean
- `cargo clippy -p lighting-core -p lantern-mcp-core --all-targets -- -D warnings` → clean
- `cargo test -p lighting-core` → **151 passed** (94 pre-existing + 57 new)
- `cargo test -p lantern-mcp-core --test context_packing_regression --test pilot_harness_gate` → **18 passed**
- `cargo build -p lighting-service -p lighting-store-surreal` → clean
- M1 baseline re-run (lighting-service 43, mcp 17, store 2) → green at `-j 2`

## 2. Research translated (and what was deliberately not built)

- **Astra cp12/cp7/cp10/cp3 experiments reproduced first** (Node 24, exact
  counts matched) before any design; checkpoint 12's pending acceptance was
  therefore independently re-run by me.
- **M2** encodes cp12's lesson: common snapshot, cross-revision stability
  (complete history only), declared-window coexistence and impossibility are
  separate claims; pairwise overlap never implies joint support; mixed-space
  corpora never claim impossibility (Ember review candidate A, fixed and
  pinned). Concurrent-value conflicts are deliberately key-scoped
  (`Conflict::ConcurrentValue` doc) — flagged for Lucy as a semantics decision.
- **M3** encodes cp6: an agreed answer never masquerades as resumable state;
  the decision-lane/memory-item-lane boundary (dossier follow-up 2) is a typed
  `LaneUnreadable` gap instead of a silent drop. **No executable state machine
  was built** — cp3's five-state monitor needs a supplied teacher and alphabet;
  the module reports the preconditions (entity binding, frontier, rule
  revision) instead.
- **M4** uses the real `LessonApplicability::assess`, not a recreation
  (cp3's handoff). Deterministic replay only; adaptive consult pricing stays
  research until a measurement beats it.
- **M5** binds reuse to snapshot/scope/holder/permission-revision/rule-revision
  (cp7 contract) and **does not build ranking caches** (packet: not until a
  measured workload justifies them). Stream honesty is documented, not
  detected: a batch lying about completeness is indistinguishable.
- **M6** froze evaluation before any optimization: 5 families, 5 arms, 7
  separated metrics, FD-13 contamination + FD-14 class-balance controls.

## 3. Coordination state

- **DeepSeek** (`lk/deepseek-infra-001`): D5 change-tracking contract agreed
  revision-linked (`a2e4a34` shape-fixed): ChangeSet ids + fetch for
  added/changed, `record_in_snapshot` for removed (payload decoded by
  lighting-core types — the boundary argument is recorded in their §6),
  `truncated => refuse reuse`, unfenced never a frontier, hash mismatch
  refused. Build-window protocol operating (announce / BUSY+ETA / END, -j 2).
- **Ember** (LK-EMBER-001 session): Mission C read-only review of
  evidence-compat/resumption; prior session's blind review at `05c58e2` already
  adjudicated the two counterexamples (A fixed, B documented).
- **PR #51 integration note for Lucy:** #51 (EW6 applicability wiring) conflicts
  with this branch in exactly `crates/lighting-core/src/lib.rs`'s neighbour
  `crates/lighting-service/src/epistemic_ops.rs` (verified by
  `git merge-tree`); FD-06/FD-09/FD-10 stay OPEN until #51 merges.
- **Blueberry dependency (preserved, not blocking):** any model-resource run
  for M6 gate 2 requires Blueberry caretaker sign-off. Intercom has no
  Blueberry session and the Workshop Board bridge is currently degraded
  (own outbox unreachable: Basic Memory `bm_read` invalid_response). When the
  bridge recovers, the message to send is: *"Requesting sign-off for ≤2
  prepaid-ladder gate-2 runs of the frozen pilot (fixtures/pilot/
  frozen-evaluation-v1.json), arms A–E, paired, same model identity; no run
  starts before you reply."*

## 4. Standing decisions (durable)

1. Fail-closed everywhere: unknown is never compatible, unauthorized never
   discloses, incomplete history neither establishes nor refutes.
2. One semantic authority per rule: authorization reuses
   `record_authorized`; lexical decisions reuse `lighting_core::lexical`;
   M4 evaluates the actual predicate.
3. Assumed costs are labelled assumed; no timing claims from debug builds
   (DeepSeek's D2 release re-run: debug-vs-release moved writes 13x).
4. n=1 cells never rank arms; per-class rates accompany any accuracy figure
   (FD-13/FD-14).
5. Build windows are announced before launch, never after a "Go".

## 5. Post-acceptance repair (F-C1)

The COMPLETE receipt for this packet cites `6a8ee55a`. After acceptance,
Ember's independent adversarial pass (LK-EMBER-001 Mission C) found F-C1:
`StateGap::AmbiguousEvidence` carried lane-stripped keys and rebuilt
`evidence_required` by first-match over the records, so an ambiguity in
one lane could name another — a requester could loop on
`evidence_required` without ever closing the gap (her pins C2/C3).

Repaired at `96645600` (pushed, remote verified): entries now carry
`(Lane, SemanticKey)` end to end, the first-match find and the silent
Beliefs default are gone, and both pins are mirrored as tests. Gates at
that revision: fmt clean, clippy `-D warnings` clean, lighting-core
153/153, dependents check clean. The acceptance-time counts elsewhere
in this report remain as measured at `6a8ee55a`.
