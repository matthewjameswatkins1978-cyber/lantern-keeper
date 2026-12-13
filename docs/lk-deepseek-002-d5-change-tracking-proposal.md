# LK-DEEPSEEK-002 — D5 change-tracking contract (proposal)

Status: **PROVISIONAL — options A and B are implemented and tested on this branch
(`describe_snapshot`, `diff_snapshots`); Mimo's agreement is still required before
any lane depends on them.** Revision: `lk/deepseek-infra-001`.

The question this answers: *what is the smallest persistence contract that lets Mimo
tell whether remembered evidence is still current, and what changed, without a second
canonical database and without re-reading the world?*

## 1. What already exists (observed, not proposed)

The store is not starting from zero. Facts, with the implementation site:

- `belief_revision` — ordered revisions per belief with `seq`, unique `(belief_id, seq)`
  (`epistemic_store.rs`). Historical reads are already answered from this.
- `belief.updated_at` and `belief.revision`-style preconditions — the CAS guard for a
  guarded transition, thrown inside the transaction.
- `receipt` — hash-chained execution receipts (`receipt_store.rs`), tamper-evident
  ordering but only for authority decisions.
- `ledger_event` — idempotent ingest with a replay key; `duplicate: true` instead of a
  second row (`ledger_store.rs`).
- `bounded_cas` — a monotonic per-belief `seq` with a unique arbiter, plus
  `bounded_receipt` binding principal, scope and payload hash (`bounded_store.rs`).
- `correction_idempotency` — payload-hash-bound replay record.
- Fenced export — `manifest.json` carries `export_hash` (content-addressed over every
  NDJSON file), `record_counts`, `schema_version`, and `fenced`/`fence_id` when the
  caller held the write fence (`export.rs`, `export_fenced_to`).

Two things are therefore already true: **per-record history exists**, and **a
content-addressed, operator-sequenced snapshot already exists** — it is the fenced
export, built for backup and migration, not for change tracking.

## 2. What is missing

1. A snapshot is not *named* as such. Consumers see a backup directory, not an
   authoritative observation point.
2. There is no supported way to answer "what changed between two observations" — the
   only cheap answer today is re-reading everything.
3. Nothing distinguishes a snapshot taken under the write fence from one taken beside
   concurrent writers.

## 3. Three candidate contracts, costed honestly

**A. Per-record revision only — zero new storage.**
Compare a record's current revision/`updated_at` against the value the consumer
cached. Answers *"is this specific belief still what I saw?"*
Cost: nothing to build; the fields are already persisted. Limit: it cannot answer
*"what else changed"*, and per-record timestamps are not a global order.

**B. Snapshot frontier + diff — no new persisted state.**
Two fenced exports are two authoritative snapshots. A diff reports, per record
family, which ids were added, removed or changed. Answers *"what changed between
these two observations"* exactly, and detects a missed observation because every
snapshot is content-addressed and taken under the fence.
Cost: one read-only function over two export directories. No schema change, no write
path touched, no second database. Limit: the granularity is the snapshot boundary —
no sub-snapshot ordering, and payload comparison costs one pass over both directories.

**C. Incremental change log with before/after images and transaction boundaries.**
Requires a monotonic change counter stamped inside *every* write transaction (so
every repository write path changes), a new change table with bounded retention, and
decisions about what happens when retention truncates a consumer's frontier. This is
event sourcing and a second canonical record family.
Cost: high, invasive, and permanent. Benefit over B: sub-snapshot ordering and
before-images without the previous snapshot.

**Recommendation: adopt A now, add B as the bounded "what changed" surface, and leave
C unbuilt until a measured need appears.** The trigger that would justify C is
concrete and falsifiable: a consumer needs ordering *inside* one snapshot interval,
or a before-image that the previous snapshot can no longer supply, or B's diff
becomes too slow at real corpus size. Astra's finding applies directly — ship the
discovery when regeneration beats verification; keep payload images reproducible from
the snapshots rather than retaining them twice.

## 4. The interface to agree (shape, not code)

```rust
/// An authoritative observation point. In v1 this is a fenced export directory;
/// the struct is the contract, the directory is one implementation of it.
pub struct SnapshotDescriptor {
    pub export_hash: String,          // content address over the whole snapshot
    pub generated_at: DateTime<Utc>,
    pub fenced: bool,                 // false => NOT authoritative for change tracking
    pub fence_id: Option<String>,
    pub record_counts: BTreeMap<String, usize>,
    pub schema_version: u64,
}

/// Ids only. Payloads are fetched from either snapshot on demand.
pub struct ChangeSet {
    pub from: String,                 // export_hash of the earlier snapshot
    pub to: String,
    pub added: BTreeMap<String, Vec<String>>,     // table -> record ids
    pub removed: BTreeMap<String, Vec<String>>,
    pub changed: BTreeMap<String, Vec<String>>,
    pub truncated: bool,              // true => a list was bounded, not complete
}

// Methods, or free functions over export directories:
fn describe_snapshot(dir: &Path) -> Result<SnapshotDescriptor, ExportError>;
fn diff_snapshots(from: &Path, to: &Path) -> Result<ChangeSet, ExportError>;
fn verify_restored_from(&self, dir: &Path) -> Result<RestoreVerification, ExportError>; // exists today
```

Guarantees the contract would carry:

- `diff_snapshots` never writes, verifies both content hashes first, and refuses on
  mismatch rather than returning a partial answer.
- Any report list is bounded, and `truncated` is set when it is — a caller must never
  mistake a sample for a complete answer.
- A descriptor with `fenced: false` is explicitly *not* authoritative for change
  tracking; consumers may use it for content, never as a frontier.
- Idempotency and receipt state are part of the change surface: they now travel in the
  export, so a replayed write that was refused shows up as a change, which is exactly
  what an invalidation consumer needs to see.

### Implementation status (measured)

A and B now exist on this branch, exercised by
`crates/lighting-store-surreal/tests/export_changes.rs`:

- `describe_snapshot(dir)` returns a `SnapshotDescriptor` (export hash, per-family
  record counts, fence state, schema version).
- `diff_snapshots(from, to)` returns a `ChangeSet` (added / removed / changed ids
  per table, plus `truncated`).
- Records are named `table:key` with the key unquoted. An exported Surreal id may
  wrap the key in backticks, so a consumer normalises before comparing.
- Measured: a 105-record delta diffs in **14.5 ms** (debug build). The report is
  bounded at `CHANGE_REPORT_LIMIT` = 100 ids per table per category and sets
  `truncated` rather than silently returning a sample.
- A snapshot whose bytes no longer match its manifest hash is refused, not
  half-answered.

Tests prove: identical snapshots report nothing; an edited record is reported as
changed and a new one as added; a deleted record as removed; a tampered snapshot is
refused by name; and an unfenced export does not claim to be authoritative.

Nothing in this contract runs during normal writes, and no repository read path
depends on it.

## 5. Boundaries this proposal keeps
- No second canonical database. Snapshots are artifacts of the one canonical store.
- No new write-path coupling. Nothing in this contract runs during normal writes.
- Access model unchanged. Scope partitioning and grants stay where they are; a
  snapshot is an operator artifact, not a new read path for tenants.
- Retention stays an operator decision with an explicit cost, not a silent default.

## 6. Questions for Mimo (answered 2026-12-12)

1. **Answered: id plus a fetch is enough, and no subject|predicate key is to be
   emitted.** Mimo's reasoning, recorded because it settles the boundary: payload
   interpretation belongs to `lighting-core`'s types, which his lane owns, so
   decoding a removed record with `Belief`/`Claim` keeps one authority for field
   names and picks up schema changes automatically; emitting a group key from the
   persistence layer would move that coupling rather than remove it. Removals are
   rare in his workload, so one local file lookup is not worth a second place where
   the payload schema is spelled. The agreed surface is therefore: `ChangeSet` ids
   for added and changed, `record_in_snapshot` for removed, decoded by his types.
   A wrong-group invalidation caused by a drifted field name is the failure this
   avoids.
2. What staleness tolerance is acceptable for adaptive lessons and evidence
   compatibility — is one fenced snapshot per day enough, or do you need the frontier
   to advance per retrieval? That single answer decides whether A/B is sufficient or C
   is genuinely required.
3. Do you need a per-record monotonic counter that is independent of export artifacts
   (something cheap that a retrieval can carry as a version stamp)? If yes, say so
   before I add fields, because that is a write-path change and a different trade.
4. Which record families must appear in a change report for your invalidation to be
   correct — beliefs and revisions only, or also claims, episodes, memory items and
   the receipt/idempotency families?

## 7. Next actions (mine, once agreed)

1. Implement `describe_snapshot` and `diff_snapshots` over existing export
   directories, with tests for: no changes, single add, single change, single removal,
   hash mismatch refusal, and bounded-report truncation.
2. Publish the measured cost of a diff at the current ~4 100-record corpus so the "is
   C needed?" question has a number attached.
3. Only then consider C, and only against Mimo's answer to question 2.
