# LK-DEEPSEEK-003 Mission 4 — recovery qualification (increment 1)

Status: **IMPLEMENTED AND MEASURED.** Branch `lk/deepseek-infra-001`.

Two changes, plus one correction to an earlier claim that this work falsified.

## 1. Schema version is now enforced on restore

`RestoreSummary`/`restore_from` already recorded a `schema_version` in every export
and never checked it. A restore now refuses an export whose manifest declares a
version **newer** than `schema::NATIVE_SCHEMA_VERSION` (13), before the first write:

```
export schema_version 9999 is newer than this build supports (13);
upgrade the binary instead of restoring into an older schema
```

Older exports are still accepted — migrations have already run against the target,
and the records they carry satisfy the current schema. A manifest with no version is
accepted (pre-guard exports), which is stated rather than implied.

Test: `a_newer_schema_version_is_refused_before_any_write` builds a real export,
rewrites only the manifest version (the content hash is untouched, so only the guard
can catch it), and asserts both the refusal text and that the target store is still
empty afterwards. A refusal that leaves partial state would not be a refusal.

## 2. Restore is batched per table

Restore wrote one `CREATE` per record, each its own implicit transaction. It now
groups records per table and writes them in transactions of
`RESTORE_BATCH_RECORDS` = 100, draining statement errors so a rejected statement
rolls the batch back and the batch is not counted as created. `created` therefore
reports committed records, never attempted ones.

Measured on the embedded durable lane, 200 records, same host, debug build:

| phase | before | after |
| --- | --- | --- |
| restore | 23.91 ms/record (4 781 ms) | 20.44 ms/record (4 087 ms) |

That is a ~15% improvement and it is worth keeping for the atomicity as much as the
time: an interrupted batch leaves no half-applied group.

## 3. Correction: the fsync attribution in the D2 record was wrong

The D2 record stated that embedded write cost (~24 ms/write) is dominated by a commit
fsync per write, and therefore that batching commits was the lever. This measurement
falsifies that: reducing 200 commits to 2 should have collapsed the cost, and it did
not. **Per-record cost is dominated by per-statement work, not by commit count.**

The earlier claim was a plausible mechanism presented as if measured. It is now
corrected in `docs/lk-deepseek-002-d2-surreal-qualification.md`, and the practical
consequence is stated there: "batch more commits" is not a performance lever on this
lane, so any further throughput work has to look at statement and index cost instead.

## Evidence

- `export_restore` 5/5 (including the new version guard), `export_changes` 4/5 →
  5/5, `export_fence` 4/4, `identity_boundary` 6/6, `lighting-migrate` 8/8 —
  every suite that restores still passes through the batched path.
- `store_lane_qualification` re-run for the measurement table above.
- `clippy -D warnings` clean, `fmt --check` clean.

## 4. Interruption drill: what survives a hard kill

The earlier statement here — that interruption was proven "by construction rather than
by killing a process" — is now replaced by an actual measurement.
`crates/lighting-store-surreal/tests/abrupt_termination.rs` spawns a child process
that writes memories and records an acknowledgement after each successful write, and
then terminates it with `kill` (on Windows `TerminateProcess`: no graceful shutdown,
no flush, no shutdown hook). The parent — a fresh process — reopens the same directory
and counts.

Measured on this host, debug build, embedded durable lane:

| run | acknowledged before kill | recovered after reopen |
| --- | --- | --- |
| 1 | 3 | 3 |
| 2 | 23 | 23 |
| 3 (steady state) | 20 | 20 |

**Every write the store had acknowledged survived an abrupt termination.** The
assertion is deliberately the conservative one: recovered ≥ acknowledged. Anything in
flight at the instant of death has no guarantee and none is claimed — the count is
allowed to be higher, never lower.

Two properties of the drill worth keeping:

- it kills on *acknowledgement count*, not on a timer, so it cannot pass by killing
  during start-up and finding an empty store (the first attempt of this drill did
  exactly that, at 700 ms, before store open and migration had finished);
- it asserts the run was genuinely interrupted (`acknowledged < TARGET_WRITES`) and
  that at least one write had been acknowledged, so a run that finishes early fails
  loudly instead of quietly proving nothing.

## 4a. What this does not prove

- **Volume or host loss**: a reopen after process death is not a disk failure. Nothing
  here says anything about losing the underlying volume, and no claim is made.
- **Torn page recovery inside SurrealKV**: the drill shows the store reopened and its
  acknowledged records were present. It does not inspect the value log for partial
  records, because there is no supported way to do that from outside the engine.
- **Concurrency**: one writer only.

## 4b. Restore-interruption drill: killed mid-flight, then resumed

`crates/lighting-store-surreal/tests/restore_interruption.rs` builds a 600-record
logical export of `trace` rows through the real writer, restores it in a child
process, kills that process with `TerminateProcess` while it is writing, and then
resumes in the parent:

```
drill: interrupted restore left 200 of 600 trace records
drill: resumed restore created 400 skipped 200 verified true
```

**No exported record was lost, and none was duplicated.** The resumed attempt created
exactly the 400 that were missing, skipped the 200 already present, and verified.

### The property this exposed, which changes what "interrupted restore" means

The first attempt at this drill killed at 3.5 s and found **zero** records, because
restore now writes per-table transactions of 100 records and a killed batch rolls back
whole. That is correct behaviour, and it is the honest statement of the guarantee:

- an interrupted restore can lose **up to one batch of progress**;
- it can never lose **durable data**, because the export is content-verified and the
  restore is idempotent and re-runnable;
- the rollback unit is a batch, never a record and never the export.

A drill that kills too early therefore looks like total loss and would teach the wrong
lesson; the test asserts `partial > 0 && partial < TOTAL`, so it fails loudly in both
directions rather than passing by accident.

### Practical detail worth knowing

SurrealKV takes an exclusive lock on its directory, so a second handle cannot read the
target while the writing process lives — including immediately after a kill if the
first handle in the same process is still open. Counting requires closing the writing
handle first. That surfaced as a spurious-looking "file is locked" failure; it is a
locking property, not a data problem.
## Remaining limits

- Interrupted restore is now measured (§4b), not merely argued: 200 of 600 survived a
  hard kill mid-flight, the resume created exactly the missing 400 and verified, and
  the rollback unit is one batch of 100 records of progress - never exported data.
- No claim is made about protection from volume or host loss. Export verification
  proves the export restores; it says nothing about the durability of the host that
  held the original data.
- Restore of a large corpus is still linear; the constant is smaller, not the order.

## Next action

Run the interruption drill: a child process writes and is killed with the store open,
then a fresh process reopens and counts. Then record the recoverable data boundary
rather than asserting one.
