# LK-NEXT-001 — pre-deploy read-only recall smoke command set (Lane A)

Date: 2026-11-29. Status: **PREPARED ONLY — NOT EXECUTED against production.**
Purpose: exact, bounded, read-only smoke steps to qualify the reviewed recall
candidate (`origin/lk/import-recall-b` code pin `61135a5`, docs `a61011de`)
after an authorized post-deploy, or against a synthetic local worker before
deploy. Prepared by the independent reviewer (non-author of the recall fix).

Hard rules baked into every step: GET/POST read-only tools only
(`lantern_status`, `lantern_list_notes`, `lantern_get_source`,
`lantern_search`, `lantern_context`, `lantern_why`); **never**
`lantern_remember`/`lantern_correct`; scope object exactly
`{"project":"lantern"}` for the reader credential; no credential values in
this document (`$READER_TOKEN` env only); no deploy, no scope/credential/data
change.

## Phase 0 — synthetic, runnable NOW by the recall-lane owner (no production)

```text
cargo test -p lantern-mcp-core -p lighting-store-d1        # 25 mcp-core + recall_lanes 4/4 + recall_matrix (7 cases)
cargo test -p lighting-core --lib                          # lexical incl. inflections_match_but_short_prefixes_do_not
cargo clippy -p lighting-core -p lighting-store-d1 -p lantern-mcp-core -p lighting-service --all-targets -- -D warnings
cargo fmt --all -- --check                                   # exits 0 since recall pin bd6ff870 (gate repair)
```
Pass: all green; matrix prints the 7-case baseline-vs-candidate table
(inflected-cue and fetch-gate-limit included).

## Phase 1 — read-only production smoke (post-deploy, authorized holder executes)

Endpoint: `https://lantern-keeper-mcp.matthewjameswatkins1978.workers.dev/mcp`
(JSON-RPC POST; headers `Accept: application/json, text/event-stream`,
`Authorization: Bearer $READER_TOKEN`).

| # | Call (tools/call arguments) | Pre-deploy baseline | Post-deploy pass criterion |
| --- | --- | --- | --- |
| 1 | `initialize` + `tools/list` | 8 tools; old descriptions "over beliefs" | tool descriptions for search/context mention "beliefs **and ordinary notes**" |
| 2 | `lantern_status` `{}` | ready | ready, zero writes implied |
| 3 | `lantern_list_notes` `{"scope":{"project":"lantern"},"limit":5}` | page ok, count ≤ limit | unchanged semantics (page count, newest first) |
| 4 | `lantern_get_source` × 5 pinned samples below | exact bytes | **byte-identical** — any change = FAIL (deploy must not touch data) |
| 5 | `lantern_search` `{"scope":{"project":"lantern"},"query":"amber otter","limit":5}` | `count: 0` (belief lane only) | ≥1 result, `kind:"note"`, `note_id`+`source_id` present, response carries `lanes`, `candidate_count`, `truncated`, `ranking` |
| 6 | `lantern_context` `{"scope":{"project":"lantern"},"query":"otter","item_budget":10,"token_budget":4000}` | `count:0, items:[]` | `count>0`, items typed `kind:"note"` incl. the otter note (`note_id ec79fa5e3122e0454ee2f13995940007`, `source_id fbe48d69ea3569539eb84a8bb5e6139e`), `no_match:false` |
| 7 | `lantern_context` same scope, `query:"where is the metal bird kept"` | matched everything (stopword defect) | `no_match:true`, `items:[]` — honest abstention |
| 8 | `lantern_context` `query:"herons"` (inflection) | baseline n/a | singular `otter`/`heron`-class notes recallable via shared prefix; see fetch-gate limit below |
| 9 | `lantern_get_source` with `{"project":"main"}` on the lantern-only credential | `403 forbidden: scope not granted` | **unchanged 403** (negative control, fail-closed) |
| 10 | any `lanes_capped` field | absent | if `true`, record — disclosure working; `candidate_count` is post-cap (documented limit) |

Pinned sample sources for step 4 (ids + expected SHA-256 of
`sha256(utf-8(content))`, taken from the 2026-11-29 read-only verification —
content itself intentionally not reproduced here):

```text
1cad1a02561b162dd276f3116eb371d2  82f9f25bf75d72169876d71658ae9ba8696cccd854664951e1d885556ba126ec  (added, lantern)
0088c23b-88cd-4b0f-8ad2-ae759e8cab70  097096ac1a6d0cea8b9f54abac95255a7eaa0363166ec2829aff91e4b061eb7c1  (reused)
01fc434b-4fe7-431c-ad1e-3cc16b454f70  60eae732fa345713c07a9c28d3a1933b467f9c333d7665684b70b52094eca2c9  (reused)
05ab7285-d81d-42b2-a7a7-bda689170100  dab9efe14bf4e32716adb0ad27e8085c270874b0620eaff1c6bc3c04ee821c5a  (reused)
05ecbf57-619a-4fa9-9862-7e2eb4b2ed9b  052ce8fa01092f0f88bc02e89f7893e87a541c33613ef009ec9fb346f9e1b78b  (reused)
```
(All five pairs captured in the Lane A session read-only live verification at
09:2x UTC 2026-11-29; recompute `sha256(utf-8(source.content))` after deploy
and require exact equality.)

## Documented limits to assert, not hide

- Fetch gate: candidate retrieval stays `LIKE %token%` — query inflections
  that the scorer now matches are only reachable if the fetch matches too;
  this is exact baseline parity (measured as the `fetch-gate-limit` matrix
  case at `a61011de`), not a regression.
- `lantern_search` widened from one whole-query substring pattern to up to
  eight OR-ed canonical tokens — a deliberate second behavior change.
- Archived is not unreachable: `lantern_get_source` does not report
  `archived`; exact-id reads of archived rows stay possible by design.
- Reader credential is scope-fail-closed to `{"project":"lantern"}`; the four
  other imported scopes are expected `403` (verified twice on 2026-11-29).

Execution split: Phase 0 is the recall-lane owner's; Phase 1 belongs to an
authorized post-deploy holder — Lane A executes none of Phase 1 during
preparation. Record: executor, exact time, per-step status, and any deviation
as the receipt.
