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

### 1.1 Capture identity is not content (Lucy's HOLD on `693f6fd`)

The first revision derived `dedupe_key` from `kind` + `content` only, and the
Surreal store looked that key up **globally** and returned the decoded row before
any scope or holder check. Lucy's independent review found the consequence:
identical text captured in another scope or by another holder could return the
wrong record, and an unbound legacy row could swallow a newly bound capture (or be
swallowed by one). Reproduced by inspection, then fixed at the identity, not at
the call site:

- `MemoryItem::new` now derives `dedupe_key` from the whole capture, in two shapes
  that cannot collide:
  - a capture with no scope, no holder and no visible holders keeps the exact
    pre-scope key `"{kind:?}|{content}"`. Rows written before scope binding existed
    still match, so a legitimately repeated unbound capture **replays** instead of
    duplicating. There is still no backfill;
  - every bound capture uses
    `capture<US>{kind}<US>{scope}<US>{holder}<US>{holders}<US>{len}:{content}`,
    where `<US>` is the ASCII unit separator and every field is length-prefixed and
    tagged: `0` means absent and `{len+1}:{value}` means present, and the holder set
    is `{count}:` followed by one `{len}:{holder}` entry per sorted holder. The
    encoding is injective, so a holder id or scope value containing the separator,
    a comma or a `-` cannot forge another capture's identity, and no bound key can
    equal a legacy key.
- The legacy key is therefore a lookup hint only, never an authority: the store
  returns a row only when the whole capture identity matches.
- `MemoryItem::shares_capture_identity` compares the same identity as a set, so
  collection order cannot fork or falsely collide an identity.
- `store_memory_item` still looks the key up, but a row that does not share the
  capture identity is **refused** with `IdentityMismatch` instead of returned. That
  is fail-closed: the caller gets an integrity error, never another principal's
  record.
- `EpistemicService::remember_soft` re-checks the returned item against the capture
  it submitted, so a future store cannot silently reintroduce a global-content
  replay.

ACL-change semantics are therefore additive and honest: capturing the same text
with a changed `visible_to_holders` creates a **new** record with the new ACL and
leaves the earlier record's ACL untouched. A replay never rewrites an ACL and never
inherits one. Revoking a holder rewrites nothing either — a revocation is a new
capture plus archiving, not a silent overwrite of recorded authority.

`scoped_soft_memory_capture_identity` records the cases Lucy asked for on one
store, with computed expectations: identical-text replay → same row;
same text across scope, holder and ACL → distinct rows; bound versus unbound →
distinct rows with the unbound one staying unbound; and authorization following
each row's own stored ACL (`stored_rows=5 identical_text_rows=5
distinct_identities=5 replay_pairs=2`). Its companion case,
`legacy_unbound_rows_still_replay`, seeds rows exactly as the pre-scope constructor
wrote them — no scope fields at all, `Kind|content` key — and proves the
compatibility contract Lucy's second review demanded: an identical unbound capture
replays the seeded row instead of duplicating it; a bound capture neither absorbs
nor is absorbed by it; an archived legacy row replays as itself and stays out of
scoped reads; a replay whose holder set changed is refused rather than rewriting
the stored ACL; and a crafted holder id containing the separator and a comma cannot
forge another capture's key (`legacy_rows=2 archived_rows=1 bound_key_distinct=true
acl_rewrite_refused=true`).

### 1.2 Trust boundary: native capture inputs versus the hosted surface

`remember_soft` is a native service API. Its authority-bearing inputs — `scope`,
`holder_actor_id`, `visible_to_holders` — are trusted local caller inputs, exactly
like every other native `EpistemicService` mutation; the trust boundary is the
local process and the operator running it, not the JSON body. This is stated
plainly rather than dressed up as hosted enforcement:

- the hosted MCP surface cannot reach these APIs at all. `lighting-worker` depends
  on `lighting-core` and `lighting-store-d1`, never on `lighting-service`, so no
  network request can supply a holder, widen a grant, or fall back to an unscoped
  read. `scoped_soft_memory_capture_identity` asserts that dependency absence from
  the worker manifest, so the boundary is a compile-time property of the deployed
  graph;
- the hosted remember path binds actor and scope itself from the authenticated
  principal (`apps/lighting-worker/src/lib.rs::remember`, whose idempotency
  composite key is principal + `scope_hash` + idempotency key), so it never accepts
  a caller-chosen holder. Hosted identity was never the faulty global-content key;
- reads are fail-closed even natively: there is no unscoped fallback from a scoped
  read anywhere in the path.

The remaining native risk is the one every local authority-bearing API carries: an
operator who runs the CLI/service can bind whatever scope they are authorized to
use. That is an operator-authority question, not a request-spoofing one, and it is
out of scope for this PR.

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
- After the capture-identity fix in this PR (section 1.1) these suites were
  re-run with `CARGO_BUILD_JOBS=4` and `RUST_MIN_STACK=33554432`:
  `scoped_soft_memory_capture_identity` 2/2 (new),
  `scoped_soft_memory_authorization` 1/1 (20 expectations),
  `memory_contract_fixtures` 5/5, `scoped_context_m1` 11/11,
  `ew6_heldout_resumption` 1/1, `ew6_resumption_fixture` 1/1,
  `storage_contract_m1` 15 passed / 5 ignored (the ignored ones are the
  live-server cases). `cargo fmt --all -- --check` clean;
  `cargo clippy -p lighting-core -p lighting-store-surreal -p lighting-service
  --all-targets -- -D warnings` clean.
- Two suites need a larger test-thread stack on Windows and overflow at the default
  size: `ew6_resumption_fixture` (now sized explicitly in this branch) and
  `lighting --bin lighting bridge_github::tests::test_executor_observed_hash_precondition_conflict`
  (verified to overflow identically at baseline `bb6d31a`, so it is a pre-existing
  environment bound, not a scoped-soft-memory regression; left untouched here to
  keep this PR reviewable).

## 6. Open items

- Retired-value disclosure in the compact envelope (section 4). A struct-level fix
  is prepared on the stacked PR-B branch (`RetiredRecord` carrying the bounded
  retired value, explicit truncation flag, state, stale detail, provenance and
  `retired_at`); it is not part of this PR, and the id-only `omitted_stale_ids`
  view remains until it lands.
- Lesson applicability (`LessonApplicability::assess`) is wired in PR-B only after
  scope and holder authorization, and must verify the outcome evidence handle at the
  compile boundary before an `Applicable` lesson is offered.
- Capture-identity keys changed shape for memory items only. Claims and relations
  keep their existing dedupe keys. Any consumer that reconstructs or asserts a
  memory-item `dedupe_key` must use `MemoryItem::new` output rather than formatting
  `kind|content`.
- The hosted/Worker lane qualification for the same bound is part of the release
  audit (#45), not this PR.
