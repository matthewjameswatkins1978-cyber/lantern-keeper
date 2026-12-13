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
| 5 | Schema version is the running one | manifest `schema_version` equals `NATIVE_SCHEMA_VERSION` (14 at time of writing) | Restore will refuse role-less principals by name, correctly; this is a fixture defect, not a restore defect |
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
