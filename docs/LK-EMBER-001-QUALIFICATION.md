# LK-EMBER-001 — Ember qualification handover

**Agent:** Ember · **Status:** Missions A–E delivered and independently verified; F notes recorded; D shortlist agreed shape, one candidate pending Mimo contract.
**Evidence branches (all remote-verified):**

| Branch | Head | Contents |
|---|---|---|
| `lk/ember-001-qual-r8` | `6e6b3ce` | Converter adversarial suite (14) + behaviour matrix (7) at DeepSeek `2c4b4fa4a8` |
| `lk/ember-001-c3` | `322cbbd` | Resumption/evidence-compat adversarial suite (10) at Mimo `9664560` |
| `lk/ember-integ-001` | `3e6dd61` | Merged candidate (DeepSeek `3134ee9` + Mimo `9664560`) + all suites + eight-step journey (32 green) |

Suites: `crates/lighting-migrate/tests/ember_adversarial.rs`,
`crates/lighting-service/tests/ember_behaviour_matrix.rs`,
`crates/lighting-core/tests/ember_resumption_adversarial.rs`,
`crates/lighting-service/tests/ember_integration_journey.rs`.
Pins encode OBSERVED behaviour; each repair flips its pin deliberately, so every
suite doubles as a regression gate.

## Findings raised, repaired, independently re-verified

| Id | Finding | Repair | Verified at |
|---|---|---|---|
| F1 | Converted payloads undecodable by native reads; scoped belief list hard-errored in its own scope | `payload_not_native_*` refusals → native-shaped transforms | ba182a11 → 2c4b4fa4a8 |
| F2 | Duplicate native identity aborted restore anonymously | `duplicate_identity` counted refusal | ba182a11 |
| H1/H8/H7 | Duplicate INSERT column last-wins; missing `;` accepted; date-only invented midnight | typed refusals | f7c82117, 359e034 |
| H2a | Unknown hosted columns silently ignored | `unmodelled_column:<name>` counted per row | eefabe6b + anti-test |
| H3 | `--require-complete` passed with incompatible families | `is_complete` includes them | ba182a11 |
| H2b | Belief scope column/payload disagreement silent | `scope_disagreement` refusal | b10f6fe |
| F-B6 (critical) | Scoped context compile served the UNSCOPED compile path: foreign-scope belief content + ids and unbound memory content leaked into scoped packs | route dispatches non-empty scope to `compile_context_scoped` | 510af46 |
| F-A3 | Payload scope never bound `scope_key` | payload→column projection | 731f415 |
| F-A4 | Payload holder never projected into `holder_actor_id` column | else-arm projection | 3134ee9 |
| F-A4b | `kind` reported unmodelled while required | consumed list reconciled | 2c4b4fa4a8 |
| F-C1 | `AmbiguousEvidence` stripped its lane; evidence requests named the wrong lane | lane carried end-to-end | Mimo 9664560 |

## Verified sound (no action)

- Router-wide credential gate: 15 mutating routes refuse invalid bodies before extractors; malformed/unknown/revoked codes stable; Off mode resolves presented credentials.
- Grant exactness: no-grant 403 (not 401), read-only cannot write, read grant admitted in granted scope only.
- Idempotency principal-partitioned: replay returns stored receipt; changed payload 409; another principal never receives it.
- Resumption four-way distinctions; unauthorized evidence discloses nothing; stale witness never verifies currency; duplicate record ids do not flip verdicts; Astra ck12 quorum lesson (global intersection, not pairwise).
- Authorization decisions, snapshot bytes and continuation reports all identical across export/restore; provenance markers (`d1-import`, `MigratedCanonical`, `d1:`) positive after restore.

## Named remainders (human/product-gated — not engineer defects)

1. **F-B7** — two error envelopes (`{"error":{code}}` identity vs flat `{code}` domain). Document, unify only with Lucy's sign-off.
2. **Unscoped read routes** (`/beliefs/search`, `/memory-items/search`, `/beliefs/{id}/explain`, `/claims`) carry no scope field at all — API/product decision.
3. **`LIGHTING_AUTH_MODE` defaults to off** with no client-migration story — product decision; behaviour pinned by b5.
4. **belief_revision** — permanent migration gap (DeepSeek D3 §7).
5. **Migrated soft-memory holder policy** — items without a recorded holder stay out of scoped reads by doctrine, counted by the converter; closing it needs a holder-inheritance policy decision (Lucy/Mimo/DeepSeek).
6. **Journey uses library export/restore**, not the shipping CLI `lighting export|restore` surface — follow-up harness spawning the binary.

## Mission D shortlist

1. **ChangeSet → invalidation bridge (implement, pending Mimo contract).** Real problem: compiled answers reused without revalidation. Simplest path: `diff_snapshots` already returns DeepSeek's D5 `ChangeSet`; Mimo's invalidation shadow expects exactly this batch shape (`invalidation.rs` names it the integration point). Benefit: selective revalidation with zero new machinery. Falsifiable test: oracle equality (reuse vs full recomputation) over N store-produced export pairs.
2. **Astra ck12 quorum/pairwise** — verified implemented correctly (C10), no action.
3. Already harvested by Mimo (M2 evidence-compat, M3 resumption, M4 acquisition, M5 invalidation); five-state monitor deliberately not built per his documented decision — respected.

## Mission F — measured economy (this session, one host)

- Cold `cargo check -p lighting-core -p lighting-service` on the merged tree: **9m50s**. Cold release build: **39min** (DeepSeek, cited).
- Post-build suite runs: resumption **<0.01s**, migrate **~6s**, behaviour **~6s**, journey **~6s**. Deterministic; zero model spend.
- Two concurrent `link.exe` invocations fail with `0xffffffff` at ~10.9GB free RAM (reproduced); build ring protocol (announce → BUSY+ETA → END, `-j 2`) is mandatory with three workers. `RUST_MIN_STACK=16777216` required for store/service test binaries (pre-existing).
- Deterministic-vs-model distinction preserved: all qualification is oracle/deterministic; Mimo's gate-2 model runs remain parked behind Blueberry's sign-off.

## Next legitimate actions

1. ChangeSet→invalidation bridge contract with Mimo, then implement with oracle-equality tests.
2. CLI-path export/restore harness for the journey (spawns `lighting export|restore`).
3. Re-run all four suites against each future head; pins flip only with announced repairs.
