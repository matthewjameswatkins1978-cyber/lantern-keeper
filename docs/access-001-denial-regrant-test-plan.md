# ACCESS-001 §6 — executable denial/regrant test plan

Two halves. Part 1 is the already-executed local preview (replayable at
any time, commands in `docs/access-001-local-preview.md`). Part 2 is the
hosted plan for the owner session: it runs only after the one-time
migration/cutover, against a deployed revision containing this slice.
Every step states the call and the exact typed outcome that must be
observed; a deviation is a failure, not a surprise to the reviewer.

Conventions: `⟨steward⟩` = a workshop-steward bearer; `⟨agent⟩` = a
managed bearer bound to principal `agent`; `⟨reader⟩` = a non-steward
bearer. Typed outcomes are the worker's JSON-RPC `error.data.typed`
(`unauthenticated`, `forbidden`, `revision_conflict`,
`idempotency_conflict`) or `result.isError` with typed payload for
domain refusals (200 + `isError`, per LK-021-B).

## Part 1 — local preview (executed 2026-12-06, binding-split head, 19/19)

Current interface: `lantern_access_set` is conversational-only (grants +
state; receipt carries no credential or role keys);
`lantern_access_bind_credential` is the dedicated digest-only binding
surface. Raw bearer material never travels on any call.

| # | Call | Expected | Observed |
|---|---|---|---|
| S1 | `lantern_status` as ⟨steward⟩ (legacy path) | 200, schema `hosted-3` | PASS |
| S2 | `tools/list` as ⟨steward⟩ | 12 tools, 4 access tools incl. `lantern_access_bind_credential` | PASS |
| S3 | `lantern_access_set` create agent, rev 0 (grants only) | 200, rev 1, receipt has NO credential/role keys | PASS |
| S3b | `lantern_access_bind_credential` bind digest, rev 1 | 200, rev 2, `bound_digests=[sha256(bearer)]` (digest-only args) | PASS |
| S4 | repeat S3 byte-identically | 200, `replayed=true`, same `receipt_id` | PASS |
| S5 | `lantern_access_get` agent | active, rev 2, grant r/w, digest bound | PASS |
| S6 | `lantern_status` + `lantern_search` as ⟨agent⟩ | 200 (managed-first path) | PASS |
| S7 | `lantern_access_set` state=revoked, rev 2 | 200, rev 3, state revoked | PASS |
| S8 | `lantern_status` as ⟨agent⟩ | **401 typed `unauthenticated`** (principal revoked) | PASS |
| S9 | `lantern_access_set` state=active, rev 3, grants restored | 200, rev 4, receipt has NO credential keys | PASS |
| S9b | `lantern_status` + search as ⟨agent⟩ | 200 with the SAME credential | PASS |
| S10 | `tools/list` as ⟨reader⟩ | no `lantern_access_*` entries | PASS |
| S10b | `lantern_access_get` as ⟨reader⟩ | 200 + `isError` typed `forbidden` | PASS |
| S11 | `lantern_access_set` with stale revision | **409 typed `revision_conflict`** | PASS |
| S12 | same idempotency key, different payload | **409 typed `idempotency_conflict`** | PASS |
| S13 | `lantern_access_bind_credential` revoke digest, rev 4 | 200, rev 5, principal untouched | PASS |
| S14 | `lantern_status` as ⟨agent⟩ | **401 typed `unauthenticated`** (credential revoked, principal active) | PASS |
| S15 | `lantern_access_get` agent | principal active, credential revoked, grants preserved | PASS |

Pre-split history: the first run (15/15 at `812793e`) is preserved in
`docs/access-001-local-preview.md` with a supersession note.

## PR34 final repair qualification

Run the same driver on fresh local Wrangler state with migrations 0001–0004
applied. Use the synthetic preview steward, reader, agent and deployment-proof
fixtures. Add a separate synthetic `managed-steward.txt` bearer to the local
secrets directory. Seed its digest in the local D1 fixture as
`preview-managed-steward` with role `workshop_steward=1`, active principal
and binding, revision zero, and an RW grant for `{"project":"lantern"}`.
Legacy fallback stays enabled throughout this preview. The fixture needs a
fresh local database each time because the driver records and replays receipts.

The corrected Worker passed all 29 checks on Wrangler 4.171.0 with local D1.
The 10 added assertions cover cross-principal and missing-binding refusal,
mixed-scope exact write/readback, canonical grant cards and metadata, managed
and legacy steward continuity, caller-supplied digest inspection, and
concurrent identical/conflicting requests followed by historical replay.
The Rust SQLite suite also asserts stale batches cannot change newer grants
or another principal's binding.

## Part 2 — hosted journey (owner session, post-migration/cutover)

Pre-conditions (all owner-gated): exact revision containing this slice
deployed; credential entries migrated via the one-time migration with
parity validated by `access_parity_dryrun`; `access_managed_cutover`
flag set; a write-capable test principal exists (same provisioning class
as the Switchboard admin bootstrap already on Lucy's desk).

Map: A1–A7 = contract §10 matrix A; B1–B6 = matrix B; C1–C6 = matrix C.

| # | Step | Expected typed outcome |
|---|---|---|
| A1 | `lantern_access_set` grant `agent` read on project P (fresh principal, rev 0, grants only) | 200 receipt, rev 1, `replayed=false`, NO credential/role keys on the receipt |
| A1b | `lantern_access_bind_credential` bind the vault-computed digest of `agent`'s bearer (raw never travels; digest supplied by the vault integration) | 200 receipt, rev 2, `bound_digests=[digest]`; same digest can never bind twice |
| A2 | authenticate as `agent`; `lantern_search` P | 200 with results |
| A3 | as `agent`; `lantern_remember` P | **200 + `isError` typed `forbidden`** (read-only) |
| A4 | steward downgrades `agent` to read-only (already), then grant RW at rev 1 | 200 rev 2; `lantern_remember` P now 200, exact `lantern_get_source` readback byte-identical |
| A5 | steward downgrades back to read at rev 2 | 200 rev 3; next `lantern_remember` typed `forbidden`; search still 200 |
| A6 | `lantern_access_set` state=revoked | 200 rev 4; `agent` next request **401 `unauthenticated`** even with the same bearer (and, if OAuth applies to this identity, with a previously issued access token — gateway half is a separate check) |
| A6b | `lantern_access_bind_credential` revoke `agent`'s digest (principal left active) | 200 rev 5; next bearer request **401 `unauthenticated`** while `lantern_access_get` still shows the principal active — credential death is independent of identity |
| A7 | regrant state=active at rev 5 with the same binding, no new token | 200 rev 6; same bearer works again; unrelated principal unchanged. If the CREDENTIAL was itself explicitly revoked first: the identity regrants but the credential stays dead — revoked digests are never rebindable, so bind a FRESH digest (SH provider mode mints a fresh credential on regrant; SH local mode keeps same-digest regrant) |
| A8 | two recipients `agent-a`/`agent-b`, different scopes | each sees only its own scope; grants cannot leak between them (search cross-scope = typed `forbidden`) |
| A9 | non-steward principal calls any `lantern_access_*` | 200 + `isError` typed `forbidden`; tools absent from its `tools/list` |
| A10 | spoofed/delegated identity claims steward | typed `forbidden`; caller-supplied actor strings never grant |
| A11 | existing lucy-chat / working read-write connections | unchanged behaviour before and after migration (parity report row-for-row) |
| B1 | duplicate `lantern_access_set` (same key, same payload) | 200 `replayed=true`, identical receipt bytes |
| B2 | same key, different payload | **409 `idempotency_conflict`** |
| B3 | stale revision | **409 `revision_conflict`**, zero partial state (readback unchanged) |
| B4 | concurrent grant/revoke (two sessions, same revision) | exactly one 200; the loser 409; final state = winner's |
| B5 | ambiguous principal / unknown principal `lantern_access_get` | typed `not_found` (404) |
| B6 | DB unavailable (or D1 binding removed on a preview copy) | **fail closed: every request 401/`unauthenticated`, no secret-registry fallthrough post-cutover** |
| C1 | Lucy issues one grant from ChatGPT using `lantern_access_set` | receipt shown; no CLI, no deploy, no human copy step |
| C2 | fresh synthetic client authenticates and reads | allowed per grant |
| C3 | Lucy changes/regrants from ChatGPT | next request reflects new grants immediately (no cache) |
| C4 | Lucy revokes; client retries | immediate typed denial |
| C5 | Lucy regrants; client retries | works under the same binding, no reconnect |
| C6 | repeat C1–C5 for a second fresh identity; verify across two normal sessions + refresh | all above hold; record receipts, allowed/denied calls, principal per step |

Failure handling: any deviation stops the session and is reported with
the exact response body; do not widen, re-deploy, or edit the database
to make a step pass. No step in this plan requires extracting or printing
raw bearer material — digests and typed outcomes are the evidence.
