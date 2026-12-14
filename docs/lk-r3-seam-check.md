# LK-R3 cross-lane seam check (pre-registered)

**Status:** pre-registered before the fixture exists, so the check cannot be shaped around whatever
the fixture turns out to be. Applies to the moment the LK-R3-D lane sends its before/after
`export_hash` pair.

## Why this is written down in advance

Both lanes agreed the seam check before either had an artefact. A check invented after seeing the
result is a check that fits the result. This document names, in order, what will be verified and what
each outcome means — so "it matched" and "it did not" both have a meaning that was fixed beforehand.

## Inputs expected from the LK-R3-D lane

1. The fixture commit SHA (not a branch name, not a moving head).
2. The produced `export-before/` and `export-after/` directories, each with its manifest.
3. The two `export_hash` values those manifests claim.

## Checks, in order, and what a failure means

| # | Check | Method | Failure means |
|---|---|---|---|
| 1 | The fixture commit is immovable | `git rev-parse` equals the quoted SHA | The pair cannot be reproduced; stop, do not verify hashes |
| 2 | Both sides exist and are complete | both export directories present, each manifest parses | Fixture incomplete; a single export is not consumable because a `ChangeSet` needs a pair |
| 3 | Claimed hashes recompute | recompute each `export_hash` from the export contents with the repository's own code path, not a second implementation | A second hash implementation has appeared; that is the defect, regardless of whether the numbers match |
| 4 | Claimed hashes equal recomputed | exact string equality | Lane disagreement about the artefact itself — report before anything is published |
| 5 | Schema version contract | the two sides agree with each other, the value is not ahead of `NATIVE_SCHEMA_VERSION`, and restore accepts the pair | A fixture ahead of the code, or two sides disagreeing. **Amended before running**, because the original "equals 14" was unreachable: the manifest records the store bootstrap version and the V14 bootstrap write was missing (product finding below) |
| 6 | The delta is derivable | `diff_snapshots(before, after)` yields a `ChangeSet` with no hidden state | The pair is not a diff pair; paired equivalence is impossible |
| 7 | Named tables only | changed tables ⊆ {belief, epistemic_claim, memory_item, access_principal, access_credential, access_grant} and no `belief_revision` | Scope drift — the excluded tables are excluded for reasons, not for convenience |
| 8 | The instrument is stable | the measurement that consumes the fixture is run ≥3 times and must agree with itself | Agreement between two unstable instruments reads as success; that is worse than disagreement |

## Two instrument rules learned the expensive way in this mission

1. **Verify the instrument before trusting its surprising output.** Four separate "defects" in this
   mission resolved to the measuring tool: fixture ties mimicking reader non-determinism, an
   over-strict absence criterion, a wrong recall threshold, and a line count that was really a
   non-blank count. Every one cost a retraction.
2. **Prefer the check that cannot be fooled by formatting.** A byte count (`git cat-file -s`, 8078)
   caught what a line count (155 total vs 127 non-blank) obscured. Hash equality is the stronger
   instrument; counts are a convenience.

## Authoritative sizes of the shared manifest, for the record

`docs/lk-r3-d-shared-fixture-manifest.md` at `47ad8edd8b435ef79b351ba036329423d8cf751d`:
**8078 bytes**, **155 lines** (127 non-blank). Both earlier figures were real measurements of
different things, which is exactly why the check above prefers bytes.
## Recorded result (run against the LK-R3-D pair)

Fixture commit `fe99754677dab80c9ce95d641348eace8f6f2199`, before `9d4aae3cd8c6…`, after `c3cec3e7887d…`.
Executed by `crates/lighting-store-surreal/tests/external_fixture_seam.rs` with the pair supplied by
environment, so the checks are executable rather than prose.

```text
check 2 both sides present: PASS — both exports parsed
check 3 hashes recomputed through repo code path: PASS — before=9d4aae3cd8c6 after=c3cec3e7887d
check 4 claimed == recomputed: PASS — claimed and recomputed agree exactly
check 5 schema version contract: PASS — before/after Some(13)/Some(13), NATIVE_SCHEMA_VERSION=14
check 6 delta derivable: PASS — from/to hashes bind the diff; truncated=false
check 7 named tables only: PASS — touched={"belief", "epistemic_claim"}
check 8 instrument stability: PASS — generator asserts three identical export hashes
```

### Product finding raised by check 5 (not a fixture defect)

`NATIVE_SCHEMA_VERSION` is 14, but no migrate writes a 14 bootstrap: `identity_store.rs` stamped 13, and
every migrate stamps its own number onto the same bootstrap record, so the stored value is whichever
migrate ran last rather than the highest. Every authentic export therefore records 13; the 14s seen in
tests are hand-written (`restore_interruption` passes `Some(NATIVE_SCHEMA_VERSION)`).

Refreshed 2026-12-14 (LK-R3-ACCEPT-DELTA): the 'Fixed here / NOT fixed here' text following this note did NOT survive review — at `e51feb3` identity actually wrote literal `14` via `UPSERT CONTENT`, not `NATIVE_SCHEMA_VERSION` (Lucy's acceptance review, PR59 comment 7690729895). BOTH problems are now fixed by the schema-gate lane: every version-stamping migrate goes through the monotone authority `stamp_schema_version(store, own)` (own version bound at the Rust call site, `math::max` against the stored value, statement-checked DDL in between), and `NATIVE_SCHEMA_VERSION` is the single constant the guard, doctor and export comparison read. SQL `CONTENT` version literals are retired; the ordering hazard is closed. The historical paragraph below is retained, superseded by this note.
NOT fixed here, reported instead: the ordering problem — a later migrate stamping a lower number would
regress the value — so the durable fix is a monotone bootstrap write owned by the store lane rather
than thirteen independent literals.
