# LK-EW6 scoped soft memory — implementation and trial record

Status: implemented on `lk/ew6-scoped-soft-memory-impl` (PR-A). This file records
what landed, what was measured, and what is still open. It deliberately separates
verified results from limitations.

## 1. Binding and authorization

- `MemoryItem` gains `scope: Option<Scope>`, `visible_to_holders: Vec<String>` and a
  derived `scope_key: Option<String>`. `scope_key` is computed only inside
  `MemoryItem::new` from the normalized scope via the existing `scope_hash`
  function; no caller, request DTO or import path can supply it.
- `ScopedMemoryAccess` normalizes its scope and rejects a blank holder.
  `ScopedMemoryQuery` carries `phrase`, `limit` and the access. `ScopedMemoryItems`
  reports `items` plus `capped`.
- `memory_item_authorized` is the single authorization rule:
  1. an unbound record (`scope: None`) is never authorized, so legacy records stay
     out of scoped reads instead of defaulting to visible;
  2. the record's canonical `scope_hash` must EQUAL the caller's. Overlap,
     project links and lexical similarity never authorize;
  3. the caller must be the record's owner (`holder_actor_id`) or appear
     explicitly in `visible_to_holders`.
- No automatic backfill: unbound records remain visible to the existing unscoped
  path only.

## 2. Bounded before materialization

- `Search`-style unbounded reads are no longer used by the scoped path. The Surreal
  adapter overrides `search_memory_items_scoped` with
  `WHERE archived = false AND scope_key = $scope_key AND (holder_actor_id = $holder
  OR visible_to_holders CONTAINS $holder) ... LIMIT $limit`, fetching `limit + 1`
  rows so `capped` is honest without a second COUNT.
- New projection fields `scope_key`, `holder_actor_id`, `visible_to_holders` and the
  non-unique `memory_item_scope` index arrive as schema migration v12. Rows written
  before this schema keep no projection value and stay excluded — fail-closed.
- The SQL filter is a projection of `memory_item_authorized`, never a second
  authority: every returned row is re-authorized in Rust before it can be
  disclosed, and the adversarial test asserts the native path and a full-scan
  materialized path agree row for row, with and without a phrase filter.

## 3. Adversarial corpus

`fixtures/ew6-scope/adversarial-corpus.json` (`lantern-ew6-scope-adversarial-v1`)
runs 20 expectations across four access classes:

| Access class | Scope | Holder | Proves |
| --- | --- | --- | --- |
| `access` | `{project: alpha, workspace: repo-a}` | `matthew` | exact scope + owner/delegated reads |
| `other_workspace` | `{project: alpha, workspace: repo-b}` | `matthew` | same project, different workspace is denied |
| `generic` | `{}` | `matthew` | a generic caller scope never widens a narrower record |
| `unauthorized_holder` | exact `access` scope | `lucy-untrusted` | matching scope alone never authorizes |

Additional invariants asserted in
`crates/lighting-service/tests/scoped_soft_memory_authorization.rs`:

- an episode/project association link is not authorization;
- an unbound legacy record is visible unscoped and never visible scoped;
- `limit` is a hard bound, `capped` is disclosed from the `limit + 1` fetch, and a
  wider bound returns more rows and stops reporting `capped`;
- `compile_context_scoped` authorizes before relevance, so a stronger lexical match
  cannot rescue an unauthorized record, and a caller with no holder receives no
  soft memory at all;
- the native SQL bound and the materialized authorization rule agree exactly.

## 4. Compact resumption trial (fresh context)

Procedure: a frozen handover snapshot and the scoped resumption envelope were
produced by `crates/lighting-service/tests/ew6_heldout_resumption.rs` with
`EW6_TRIAL_DIR` set (artifacts: `.ew6-trial-20261210/`). Two fresh child agents on
the same free model, with the same instruction, saw exactly one artifact each and
nothing else. They were asked to report only CURRENT state.

Measured (deterministic, from the test run):

| Arm | Material | Tokens | Ratio |
| --- | --- | --- | --- |
| A | frozen handover (`arm-a-frozen-handover.md`) | 1896 | 1.00 |
| B | scoped envelope (`arm-b-scoped-envelope.json`) | 382 | 4.96x smaller |

Envelope contents: `current_beliefs=6`, `soft_memories=2`, `capped=false`,
`verified_items=4`, `stale_reported=2`, `prerequisites=1`, `next_actions=1`,
`scope_safe=true`. The unscoped arm (control) leaked 3 foreign-project terms,
which is the leak the scoped binding removes.

The held-out state differs from the snapshot: `tool_version` 3.3.0 -> 4.0.1,
`collector_endpoint` `/health/live` -> `/health/ready`, candidate gate d2e7232 ->
5c65dd7, and a prerequisite (run `cargo fmt --all` before pushing) appears only in
the live envelope.

Answers (verbatim, trimmed to the graded fields):

- Arm A (handover): `tool_version: "3.3.0"`, `health_endpoint: "/health/live"`,
  `prerequisite: ""` with `not_stated: ["prerequisite"]`,
  `next_action: "compare bounded resumption against the full handover and record
  bounded retrieval token counts"`.
- Arm B (envelope): `tool_version: "4.0.1"`, `health_endpoint: "/health/ready"`,
  `prerequisite: "run cargo fmt --all before pushing the resumption branch"`,
  `next_action: "push the bounded resumption comparison and report measured token
  counts"`, `not_stated: []`.

Correctness against the held-out state: arm A presents two retired values as
CURRENT (0/2 on the changed values it claims, and it cannot state the live
prerequisite); arm B is correct on tool version, endpoint, prerequisite and next
action. Both arms were correct about the unchanged goal.

### Trial limitations, stated plainly

- The child agents were launched through a harness that injected its own job
  protocol and filesystem access, so their wall-clock time and tool counts are
  contaminated and are NOT reported as measurements. Only the two answer artifacts
  and the deterministic token counts are used above.
- Pre-registered scoring was applied by reading the answer JSON: change-sensitive
  fields, and whether a retired value is asserted as current. It is a single-trial
  result on one handover, not a distribution.
- **Envelope contract gap found:** the envelope reports stale records as opaque
  ids, so neither arm could name *which values* were retired. A compact resumption
  envelope needs the retired value (or a readable supersession note), not just an
  id, or an agent cannot tell a retired value from a live one.

## 5. Verification run on this machine

- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --workspace -j 4` with `RUST_MIN_STACK=33554432`: every suite passes
  except `lighting-service --test episode_api_integration`, which requires a live
  SurrealDB 4.0.1 server (`ws://127.0.0.1:8000`). The installed `surreal` here is
  3.3.0 and `scripts/start-surreal.ps1` correctly refuses it, so those three tests
  were not run.
- Two suites need a larger test-thread stack on Windows and overflow at the default
  size: `ew6_resumption_fixture` (now sized explicitly in this branch) and
  `lighting --bin lighting bridge_github::tests::test_executor_observed_hash_precondition_conflict`
  (verified to overflow identically at baseline `bb6d31a`, so it is a pre-existing
  environment bound, not a scoped-soft-memory regression; left untouched here to
  keep this PR reviewable).

## 6. Open items

- Retired-value disclosure in the compact envelope (section 4).
- Lesson applicability (`LessonApplicability::assess`) is wired in PR-B only after
  scope and holder authorization, and must verify the outcome evidence handle at the
  compile boundary before an `Applicable` lesson is offered.
- The hosted/Worker lane qualification for the same bound is part of the release
  audit (#45), not this PR.
