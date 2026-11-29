# LK-1.1-EASY-WINS — EW2: compact recall previews (29 November 2026)

Status: candidate on `lk/ew2-recall-previews`, based on `master` @ `91596b8`
(DB4: SurrealDB 4.0.1 / SurrealKV 1.4.0). No deploy, no production write, no
schema or dependency change.

## The gap

Hosted recall returned the **whole body** of every matched item as `payload`.
An imported note can be tens of kilobytes, so one such note could consume most
of a context budget before the caller had decided it was relevant — discovery
cost paid as if it were hydration. The human-recall requirement asks for
"compact source handles and progressively hydrate exact evidence"; handles
existed, the compaction did not.

## The change

`recall_preview` (`lantern-mcp-core`) cuts recalled content to
`RECALL_PREVIEW_CHARS` (480 characters) on a character boundary, trims trailing
whitespace, and reports the real length. Every recall item now carries:

| field | meaning |
| --- | --- |
| `payload` | the bounded preview text |
| `payload_truncated` | `true` only when the preview is shorter than the stored body (explicit in both directions) |
| `content_chars` | character count of the full stored content, not of the preview |
| `note_id` / `source_id` | unchanged hydration handles: `lantern_get_source` returns the exact bytes |

Beliefs use the same rule, so a caller never has to special-case which lane it
is reading. Nothing is lost: the body stays in the store, reachable by handle.

Scope: `apps/lighting-worker/src/lib.rs` (response shape) and
`crates/lantern-mcp-core/src/lib.rs` (pure preview function + unit tests).
`lighting-core`, `lighting-service` and every native shared file are untouched.

## Measured

`crates/lighting-store-d1/tests/recall_matrix.rs`, new case
`easy_win_previews_bound_context_bytes_and_date_cues_abstain`
(`cargo test -p lighting-store-d1 --test recall_matrix -- --nocapture`):

```text
preview-bytes case: full=2794 preview=479 saved=2315
```

That is **83% of the body removed per recalled note**, with the handle intact
and no extra call unless the caller chooses to hydrate. Cost: one extra
`lantern_get_source` call only for the items a caller actually opens.

## Cue findings (measured, not promised)

| cue | result |
| --- | --- |
| exact date in the body (`2026-11-23`) | recalled — it is lexical |
| `around the 23rd`, `a few days ago` | no match — honest abstention |
| `last Tuesday` | matches an unrelated note on the word `last` |

The third row is **noise, not capability**: the lexical lane never resolves
"last Tuesday" to a date. It is asserted in the fixture so nobody mistakes it
for temporal recall and so a future temporal lane has a red-to-green target.
Client-side cue strategy that follows from this: pass explicit dates or
distinctive content words, not relative time; hydrate by handle once an item
looks relevant; never read a preview as the complete note.

## Not claimed

No semantic recall, no embeddings, no temporal resolution, no schema change, no
new service or dependency. Paraphrase with no shared content word still returns
an honest no-match, as recorded in the import-recall matrix.

## Rollback

Revert the branch. The response fields are additive and the stored bodies were
never modified, so a revert cannot lose content.

## Verification

- `cargo test -p lantern-mcp-core` — 30 tests green (5 new preview tests).
- `cargo test -p lighting-store-d1 --test recall_matrix` — 2 tests green, 12
  reported query cases including the four new cue/preview cases.
- `cargo fmt --all -- --check` — clean.
- `cargo clippy --all-targets -- -D warnings` in `apps/lighting-worker` — clean.
