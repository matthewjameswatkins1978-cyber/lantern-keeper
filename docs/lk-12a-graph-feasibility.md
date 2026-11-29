# LK-12A — associative graph recall, slice 1: scoped projection feasibility (29 November 2026)

Status: measured feasibility on `lk/12a-graph-feasibility`, based on
`origin/master` @ `91596b8` per the queue's claim-time rule. Disclosed caveat:
master does **not** contain today's unmerged EW1/EW2/EW3/EW4/EW5 chain, and
slice 1 deliberately needs none of it (self-seeded fixture, own lexical
baseline). Production fusion wiring rebases onto the merged chain at the
integrator gate. No deploy, no production write, no schema change, no index
DDL, no dependency change. Three new files only; zero existing-file edits.

## Inventory: what the relation surface actually is

Found by reading, each claim at its file/line on this base:

- **Edges exist and are a first-class domain type**: `GraphRelation`
  (`lighting-core/src/epistemic.rs:564`) with `in_id`/`out_id` endpoints,
  `relation_type`, `origin`, `confidence`, `resolved`, `dedupe_key`
  (`in|type|out`). Eleven `RelationKind` variants are declared
  (`epistemic.rs:130`) but the store boundary accepts any non-blank string —
  the enum is vocabulary, not validation, at `store_relation`.
- **The edge table is unscoped**: `memory_relation`
  (`store-surreal/src/epistemic_store.rs:1134-1142`) has no scope column, and
  `list_relations()` is `SELECT * ...` with no filter
  (`epistemic_store.rs:849-856`). There is nothing scope-carrying to reuse —
  reported to Lane B before he built a retrieval lane on the assumption.
- **Endpoints are not validated against nodes**: `GraphRelation::new`
  (`epistemic.rs:588`) checks non-blank only; tests seed `belief:{id}` strings
  and service routes pass ids through. Dangling endpoints are representable.
- **Scope-resolvable nodes today are beliefs**: `belief.scope` is a computed
  object field (`epistemic_store.rs:1166`, `VALUE
  encoding::json::decode(payload).scope`) and the proven scoped read is
  `list_beliefs_scoped` → `WHERE scope = $scope [AND stale = false] ... LIMIT`
  (`epistemic_store.rs:316-318`). `memory_item` has no scope column — its
  scope lives inside an opaque payload string, so **memory items cannot serve
  as scope-resolved graph endpoints on this base** (limit below).
- **Export/restore already carries edges**: `memory_relation` is in both the
  export table list and the restore matcher (`export.rs:120`, `:471`), so a
  read-only projection inherits restore-safety for free.

## Design rules proven by this slice

1. **Scope lives at the projection boundary.** Both endpoints must resolve
   through `list_beliefs_scoped(scope, stale=false, limit)`; anything else
   fails CLOSED and is disclosed with its own count: `out_of_scope`
   (resolvable in another scope), `unresolved` (dangling), `stale`.
2. **The projection is a pure read**: bounded hops (2), per-parent fanout cap
   (4) with a `fanout_truncated` disclosure, deterministic ordering by
   fixture-stable labels — never by uuid, which the test itself caught as
   cross-run flakiness before it caught anything else.
3. **Fusion can only ADD what the boundary admitted.** Anchors outrank hop 1,
   hop 1 outranks hop 2; no store-side predicate exists anywhere in this
   slice (the notice-first rule for any future one is recorded with Lane B).

## Measurement (synthetic, committed fixture, `--nocapture`)

```text
measure: lexical_recall@5=2/4 fused_recall@5=4/4 examined=12 admitted=9
         traversed=8 fanout_truncated=1 out_of_scope=1 unresolved=1 stale=1
         nodes=9 fused_top_labels=["a1", "a2", "a3", "a4", "a5"]
```

- Labelled query: 2 lexical gold recovered by lexical-only; **4/4 after scoped
  graph fusion** (a3 one hop via a2, a4 one hop via a1 — neither shares a cue
  token with the query).
- Negative cue: no lexical anchor → projection starts from nothing → **the
  fused lane abstains, it does not invent** (asserted).
- Adversarial fixture edges are all excluded with their own counts: one
  cross-scope, one dangling, one stale endpoint — none leak into nodes, edges
  or fused results (asserted).
- Read-only proven by table counts before/after; determinism proven by
  projecting twice and comparing whole structures.

## Gates (run on this tree)

`cargo fmt --all -- --check` 0 · `cargo clippy -p lighting-store-surreal
--all-targets -- -D warnings` 0 · full `cargo test -p lighting-store-surreal`
green with the project's `LIGHTING_SKIP_INTEGRATION_TESTS=1` switch (same as
`ci.yml`; the docker-gated `integration_surreal` test is pre-existing and
environment-dependent, unrelated to this slice) · `RUST_MIN_STACK=33554432`
mirrored.

## Deliberately NOT in this slice (with reasons)

- **No production wiring, no index DDL.** "Index existing scoped relation
  endpoints" is a migration decision that sequences after EW3's index
  ownership question and against Lane B's store-bootstrap authorship — owner
  and integrator gated, not silently taken.
- **No store-side fusion predicate.** The edge table being unscoped makes any
  predicate the natural place to reach around a scope hash; notice-first rule
  agreed with Lane B in writing.
- **No memory_item endpoints.** Native `memory_item` has no queryable scope
  (limit above); admitting them would require a payload-decode join that
  fails open on unparseable payload — not acceptable at a scope boundary
  without its own design review.
- **No graph DB, no persistence.** The projection is rebuilt from
  `memory_relation` on demand (queue contract: rebuildable, one store).
- **No direction semantics yet.** Expansion traverses edges both ways
  (recall is associative); relation direction is preserved in the output and
  is available for a later semantics pass with its own labelled proof.

## Fixture independence

`crates/lighting-store-surreal/tests/fixtures/12a-graph.json` is
self-contained (format `lantern-12a-graph-feasibility-v1`), independent of the
EW3 label set and the LK-12B pack — no shared files between jobs, matching
the precedent set by the EW3 fixture note.
