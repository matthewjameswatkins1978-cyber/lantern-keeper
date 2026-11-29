# LK-IMPORT-RECALL-001 — imported-note recall in the hosted MCP surface

Status: candidate fix on `lk/import-recall-b`. **Not deployed.** No production
write, no belief promotion, no migration replay.

## Defect

Production (hosted Worker, `project=lantern`) could list an imported ordinary
note but could not recall it:

| call | observed baseline |
| --- | --- |
| `lantern_list_notes` with a content filter | finds the note |
| `lantern_search` | 0 results |
| `lantern_context` | `count: 0`, `items: []` |

Cause: `lantern_search` and `lantern_context` read only the `belief` table.
Imported Basic Memory notes are ordinary notes — `memory_item` rows pointing at
a byte-exact `source` — so the belief lane could never see them. This is an
implementation gap, not a contract choice: the architecture document describes
the context compiler as *typed Belief candidates plus lexical soft-memory
candidates*, and the 1.0 product contract requires scoped text retrieval and
bounded context over ordinary material without conflating a note with a claim.

A second, independent gap was measured while building the regression fixture:
the hosted scorer tokenised on whitespace, so stopwords (`is`, `the`, `on`)
created "matches". A pure stopword question therefore returned every stored
record — false confidence about what had been recalled.

## Fix (candidate)

- **Two typed lanes, one exact scope.** `lantern_search` and `lantern_context`
  read the existing bounded, parameterised, scope-indexed statements
  `search_beliefs` (current beliefs only, `stale = 0`) and
  `search_memory_notes` (ordinary notes only, `archived = 0`). Neither
  statement changed; no new SQL surface, no new index.
- **Typed results.** Every recalled item carries `kind` (`belief` | `note`),
  `score`, `reasons`, and the handle its epistemic class implies: a belief
  exposes `belief_id` + `current_revision` (the correction target), an
  ordinary note exposes `note_id` + `source_id` (exact evidence). A note is
  never reported as a claim or a belief.
- **Deterministic ranking.** Score descending, then newest canonical
  timestamp, then kind, then id. Zero-score candidates are dropped.
- **Honest bounds.** `item_budget` and `token_budget` are hard caps;
  `truncated` is true only for a budget cut; `no_match` is true only when
  nothing matched. `candidate_count` separates "nothing matched" from
  "matched but did not fit".
- **One lexical authority.** Tokenisation moved from `lighting-service` into
  `lighting-core::lexical` and is used by the native context compiler and the
  hosted scorer alike: split on non-alphanumeric ASCII, drop one-character
  tokens and the closed stopword list, lowercase. Tokens match on exact
  equality or a shared prefix where the shorter token is at least four
  characters, so an inflection still recalls (`otter`/`otters`,
  `migration`/`migrations`) while `her` no longer "matches" `heron`. The
  hosted ranking still lacks native scope/state weighting and lineage
  hydration, and says so in every response (`ranking` field).
- **Widened search matching.** Baseline search matched the whole query as one
  substring pattern. Search now uses the same canonical token set as context
  (up to eight bound `LIKE` patterns, OR-ed), which is what makes multi-word
  factual queries work at all; it is a second deliberate behaviour change.
- **Cap disclosure.** Each lane still clamps at 128 rows (`MAX_CANDIDATES`),
  ordered newest-first, so matches older than the cap are never scored.
  `lanes_capped` is true whenever either lane returned its full cap, and
  `candidate_count` is explicitly post-cap.

Nothing here writes. Both lanes are `SELECT`s, all patterns and limits stay
bound parameters, and authorisation still happens before candidate selection.

## Measured baseline vs candidate (synthetic fixtures)

`crates/lighting-store-d1/tests/recall_matrix.rs` seeds two scopes in real
SQLite (current, archived, superseded and wrong-scope material) and runs the
real read statements through the real ranking/budget functions. Run
`cargo test -p lighting-store-d1 --test recall_matrix -- --nocapture`.

| case | query | baseline (beliefs only) | candidate (beliefs + notes) |
| --- | --- | --- | --- |
| exact cue | `copper heron shelf` | `belief-heron` | `note-heron:note`, `belief-heron:belief`, then weaker overlapping notes |
| partial multi-cue | `chisels north drawer` | — | `note-stonecutter:note` |
| current vs stale | `copper heron` | `belief-heron` | note first; archived note and superseded belief absent |
| misspelt cue | `coper heron` | `belief-heron` | `note-heron:note` first, then the shared-token distractor |
| inflected cue | `heron` | `belief-heron` | `note-heron:note` and `note-plural-herons:note` both recalled |
| stopword-only question | `where is the metal bird kept` | — | — (honest no-match) |
| no-answer | `zebra giraffe` | — | — (honest no-match) |

Known lexical limits, deliberately not papered over: true paraphrase with no
shared content word still returns no match, a misspelling of the only
distinctive token returns no match, and the four-character stem floor means a
three-letter stem does not match its longer form (`cat` does not recall
`category`). The shared-prefix rule only widens *scoring*: candidate fetch is
still `LIKE %token%`, so a longer query form cannot reach a note that holds only
the shorter one (`herons` does not recall a note containing only `heron`). That
gate is unchanged from the baseline — no regression — but widening the fetch
would have to revisit it. These cases are reported as no-match rather than
guessed at. Semantic recall is out of scope for this candidate; the measured
baseline is recorded so a later comparison has a number to beat.

Exact-id reads are a separate path: `lantern_get_source` resolves a note by id
without reporting `archived`, so an archived note stays byte-retrievable when
its id is already known. That is deliberately unchanged here — it is an
exact-handle read, not a recall path — but it means "archived" is not the same
as "unreachable", and a later change should label the state rather than imply
absence.

## Verification (this candidate)

- `cargo test -p lantern-mcp-core -p lighting-store-d1` — unit + fixture
  suites green (25 mcp-core tests including 7 new recall-lane tests; new
  `recall_lanes` 4/4 and `recall_matrix` 1/1 across seven query cases).
- `cargo test -p lighting-core -p lighting-service --lib` — 78 + 83 green
  (1 ignored, pre-existing).
- `cargo clippy -p lighting-core -p lighting-store-d1 -p lantern-mcp-core
  -p lighting-service --all-targets -- -D warnings` — clean.
- `cargo check` in `apps/lighting-worker` (own workspace) — clean.
- `cargo fmt --check` is **not** clean at this base commit. Two pre-existing
  drifts are left untouched (mcp-core `load_credentials`, and six worker
  regions outside this change); the rewritten worker import block happened to
  fix a seventh, so this branch carries strictly one fewer drift and no new
  one (formatter output compared file by file).

## Rollback

Revert the branch. Nothing was deployed, no data shape changed, and the two
SQL statements are unchanged, so a revert restores the previous behaviour
exactly.

## Environment note

Base revision `a87e6d5` already pins SurrealDB `=4.0.1` with SurrealKV `1.4.0`
(owner-approved native standard); this candidate adds no native database code
and changes no dependency, lockfile entry or migration.
