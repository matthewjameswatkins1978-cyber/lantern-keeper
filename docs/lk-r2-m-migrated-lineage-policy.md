# LK-R2-M — Migrated lineage policy: `belief_revision` and missing soft-memory holders

**Status:** RECOMMENDATION for Lucy (design/acceptance). Evidence-based only;
no authority is inferred anywhere in this document, and no converter code is
changed by it.
**Evidence base:** the actual fixture Lucy named
(`crates/lighting-migrate/tests/fixtures/d1-export-synthetic.sql`, quoted
below), the native authority in `crates/lighting-core/src/epistemic.rs`,
DeepSeek's converter counters (`holder_absent_scoped_reads_excluded`, D3 §7),
and four new fixture tests on this branch
(`crates/lighting-core/tests/migrated_holder_policy.rs`).

## 1. `belief_revision`: keep it declared incompatible

### What the fixture actually contains

```sql
INSERT INTO "belief_revision" ("id","belief_id","from_updated_at","payload","created_at") VALUES
 ('brev_1','belief_1','2026-12-10 09:00:03','{"subject":"unit-a","predicate":"status","value":"green","state":"sound"}','2026-12-10 09:00:03'),
 ('brev_orphan','belief_missing','2026-12-10 09:00:03','{"subject":"unit-c","predicate":"status","value":"red","state":"sound"}','2026-12-10 09:01:00');
```

and the trace table it would have to link to:

```sql
INSERT INTO "trace" ("id","payload","created_at") VALUES
 ('trace_1','{"step":"reconcile","outcome":"accepted"}','2026-12-10 09:00:04');
```

Four facts, all readable in the fixture:

1. **No `trace_id`, no `transition_type`.** The hosted row is exactly
   `(id, belief_id, from_updated_at, payload, created_at)`. The `trace`
   table shares no key with it — a link could only be guessed by matching
   payload text across two unkeyed tables, which is invented provenance.
2. **`transition_type` (native `ReconciliationAction`) was never recorded.**
   Any value the converter wrote would assert a reconciliation action the
   host never took — a semantic lie at the persistence layer, the same
   class as `payload_not_native_*`.
3. **The data is not self-consistent:** `brev_orphan` points at
   `belief_missing`. A conversion path would have to invent a home for a
   revision whose belief does not exist, or silently drop it. Refusing is
   the honest answer even if (1) and (2) were solved.
4. **The lineage *text* survives, the graph does not.** The payload carries
   subject/predicate/value/state, so a human can read history; the
   trace/transition graph — the part native consumers would traverse — is
   unrecoverable.

### Recommendation

**Keep `belief_revision` declared incompatible (converts zero rows, counted
as incompatible, unchanged from DeepSeek's D3 §7).** Supporting reasons:

- No consumer requires it. The M5 invalidation consumer binds to snapshot
  row diffs (`ChangeSet`), never to revision lineage; resumption reads
  belief state, not revision graphs. The graph's absence changes no
  delivered mechanism's behaviour.
- Reopen conditions are named, not expected: (a) a hosted export that
  actually populates trace/transition data, or (b) an explicit Lucy ruling
  that migration may synthesise provenance for history rows — (b) is
  **recommended against** for the reasons in fact 2.
- If either condition ever fires, the fixture's orphan edge must be a
  counted refusal (revision without its belief), not a silent drop.

### Consumer rule (restated so it lives beside the evidence)

Migrated markers are booleans: `trust_class == migrated_canonical` for
beliefs, `extractor == "d1-import"` for claims, `d1:` prefix on
`dedupe_key` for memory items. For a migrated belief, an empty native
revision history is **never** evidence of "never changed": a
`ChangeHistory` may only be flagged `complete` for such a belief if the
hosted `from_updated_at` lineage was incorporated; otherwise the key's
history is incomplete, and incomplete reports `Unknown`/`IncompleteHistory`
— the safe direction. This is already recorded as a standing gotcha; it is
repeated here because the recommendation and the rule travel together.

## 2. Missing soft-memory holder: keep fail-closed counted exclusion

### What the fixture actually contains

```sql
INSERT INTO "memory_item" ("id","scope_hash","content","kind","salience","archived","payload","created_at") VALUES
 ('mi_1','sh_alpha','Lesson: verify restore, not backup','lesson',0.7,0,'{"content":"Lesson: verify restore, not backup","kind":"lesson","scope":{"workshop":"lantern"}}','2026-12-10 09:03:00'),
```

There is **no holder column** in the table, and the payload carries only
content/kind/scope. A migrated item's holder is *structurally absent in D1*
— it was not recorded at capture time and was not lost by conversion. No
amount of migration cleverness can recover something that never existed.

### What the native authority already does

`memory_item_authorized` (`crates/lighting-core/src/epistemic.rs`) answers
this shape without any policy change:

1. unbound scope (`scope: None`) → never authorized;
2. scope hash must equal the caller's;
3. caller must be the recorded `holder_actor_id` or appear in
   `visible_to_holders`.

With `holder_actor_id: None` and an empty visible list, rule 3 fails for
**every** caller — including the workshop owner. The exclusion is
structural, deliberate, and now pinned by four tests on this branch.

### Recommendation

**(a) Status quo — RECOMMENDED.** `holder_actor_id` stays `None` for
migrated items without a recorded holder; scoped reads exclude them; the
converter keeps counting `holder_absent_scoped_reads_excluded`. Nothing is
invented, the counter makes the gap visible, and the native doc's own rule
("excluded from every scoped read instead of defaulting to visible")
holds. Owner visibility, where doctrine provides it, remains the unscoped
path — a separate, already-named product question, not this one.

**(b) Explicit owner-stamp — available to Lucy, not recommended
unilaterally.** If she rules that migrated soft memory is owner-held, the
converter may write `holder_actor_id = <decided principal>` with the
provenance recorded as **decided, not observed** (a migration decision
row, not a capture attribution). This requires a converter change —
DeepSeek's file, his packet — and is listed here only so the option is on
the record with its cost.

**(c) Rejected approaches, named so they stay rejected:**

- inferring a holder from scope, content kind or originator (semantic
  attribution the host never made);
- defaulting `holder_actor_id` to the calling reader (the exact change
  `holderless_migrated_item_authorizes_for_no_caller` exists to fail);
- backfilling from `access_grant.principal` (a grant says who may act,
  not who captured the item — evidence and permission are separate
  systems).

### Fixtures added (this branch)

`crates/lighting-core/tests/migrated_holder_policy.rs`:

| Test | Property pinned |
| --- | --- |
| `holderless_migrated_item_authorizes_for_no_caller` | exclusion is structural; no caller, not even the owner, receives it |
| `a_recorded_holder_is_the_only_difference` | the owner-stamp option (b) is exactly one recorded field — nothing else may move |
| `unbound_scope_never_authorizes_regardless_of_holder` | fail-closed rule 1 survives any holder decision |
| `explicit_visible_holder_is_the_holderless_path_that_works` | recorded `visible_to_holders` is the legitimate holder-less path |

## 3. Scope discipline of this recommendation

- No converter edits: DeepSeek's `lighting-migrate` files are untouched;
  his F-A3/F-A4 evidence and D3 §7 declaration are the baseline this
  recommendation argues from, not against.
- No new machinery: both recommendations are "keep the existing refusal
  or exclusion and say why with evidence".
- Recommendation and implementation are separate: item 2(b) in particular
  is a Lucy ruling before it is a converter change.
