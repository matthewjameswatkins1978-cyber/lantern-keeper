# LK-DEEPSEEK-002 — D3 migration inventory and path

Status: **INVENTORY VERIFIED FROM SCHEMA; CONVERSION READER NOT YET WRITTEN.**
Revision: `lk/deepseek-infra-001`.

No production cutover, no live migration, no credential use. This record states what
must be converted, what already converts, and what is genuinely missing — separating
what I read from the repository from what I could not re-verify.

## 1. Source of truth actually used

The hosted durable surface is defined by the migrations in
`crates/lighting-store-d1/migrations/` (0001–0005), read directly at this revision.
**16 tables.**

The audit's row-level evidence for the production corpus
(`$out/d1-export.sql`, 28.09 MB, ~4 100 records, dated 2026-12-10) is **no longer
present on this host**, so no row counts or column-level data were re-verified here.
Treat the counts in `docs/lk-deepseek-001-phase-a-audit.md` §3 as historical
observation, not as a current measurement.

## 2. Durable record families as declared

| family | columns | native counterpart | convertible today |
| --- | --- | --- | --- |
| `source` | id, kind, title, content, fingerprint, created_at | `source` | yes, except `content` (native keeps bytes by reference; hosted stores them inline) |
| `source_alias` (0005) | scope_hash, alias_norm, source_id, created_at | none | **no** — alias lane is hosted-only |
| `episode` | id, project_id, title, source_id, start_byte, end_byte, created_at | `episode` | yes |
| `epistemic_claim` | 16 cols incl. subject_key, predicate_key, value, polarity, speaker/holder, dedupe_key, payload | `epistemic_claim` (payload-only) | yes, but the derived columns must be re-derived or dropped: native stores `payload` only |
| `belief` | 14 cols incl. subject_key, predicate_key, current_value, state, stale, dependency_generation, payload | `belief` (payload, stale, state, updated_at) | partial — subject_key, predicate_key, current_value and dependency_generation have no native column |
| `belief_revision` | id, belief_id, from_updated_at, payload, created_at | `belief_revision` | yes |
| `trace` | id, payload, created_at | `trace` | yes |
| `memory_item` | id, scope_hash, content, kind, salience, archived, payload, created_at | `memory_item` | yes; native carries no `scope_hash`/`archived` column (audit §6.1 schema drift) |
| `correction_idempotency` | key, principal, scope_hash, idempotency_key, payload_hash, result_json, created_at | `correction_idempotency` | yes — and it now travels in the logical export |
| `mutation_receipt` | receipt_id, envelope_version, principal, scope_hash, payload_hash, staged, accepted_at | `receipt` | partial — different identity model (see §4) |
| `remember_idempotency` (0002) | key, principal, scope_hash, idempotency_key, payload_hash, result_json, created_at | `correction_idempotency` + `bounded_receipt` | partial — hosted has one kind, native two |
| `access_principal` (0004) | principal, workshop_steward, state, revision, updated_at, cas_nonce | none | **no** |
| `access_credential` (0004) | token_sha256, principal, state, created_at, revoked_at | none | **no** |
| `access_grant` (0004) | principal, scope_json, can_read, can_write | none | **no** |
| `access_idempotency` (0004) | key, principal, request_kind, payload_hash, result_json, created_at | none | **no** |
| `schema_meta` | key, value | `__lighting_schema:bootstrap` | partial — a version marker, not a family |

Four families have **no native home at all**: the managed access plane
(principal, credential, grant, access idempotency). The native lane has no identity
model (the correcting principal is hard-coded `"matthew"`), so this is not an export
oversight — it is the Phase E identity decision. Migration cannot invent it.

## 3. What already converts, verified

The native side of the path is no longer the gap. On this branch, verified by tests:

- `lighting export` / `restore_from` carry every durable native family, including
  `correction_idempotency`, `bounded_receipt`, `bounded_cas`, `bridge_intent` and
  `context_pack` (previously silently dropped — see audit §9).
- Restore is resumable and reports `verified` only after re-checking every exported
  record id; `verify_restored_from` names what a target is missing.
- A restore round-trip reproduces `export_hash` and per-family counts exactly
  (`export_restore.rs`), and a tampered export is refused by hash.

## 4. What is genuinely missing

1. **No D1 reader exists in the repository.** The only D1 tooling is the reverse
   direction: `lighting-cli hosted-seed-sql` builds D1 seed SQL *from* a native
   logical export (`crates/lighting-cli/src/lib.rs`). Nothing reads a D1 export back.
   This is the single blocking piece of D3 and it is bounded work: a deterministic
   D1 export SQL → logical export (manifest + ndjson) reader, which the now-complete
   restore path already accepts on the other side.
2. **Identity cannot be converted** (see §2). Until Phase E decides the identity
   model, an access-plane conversion has no target.
3. **Derived columns vs opaque payload.** Hosted rows carry both `payload` and
   derived columns (`subject_key`, `predicate_key`, `current_value`, `state`,
   `scope_hash`). Native rows carry `payload` plus a few derived fields. A conversion
   must choose one side as authoritative and re-derive the other; letting both exist
   is how `current_value` drifted in production before (audit §6.1, live-found
   divergence). **Recommended rule: `payload` is authoritative; derived columns are
   re-derived and compared, and a mismatch is a migration failure, not a warning.**
4. **Scope representation differs.** Hosted partitions on `scope_hash`; native stores
   a `scope` object. A conversion must prove the hash is stable under the native
   normalisation, or tenancy quietly changes during migration.
5. **The mission's required migration tests cannot all be run without a corpus.**
   Complete import, interrupted import, duplicate import and invalid input are all
   exercised by the native restore suite already; missing-dependency and
   schema-mismatch cases are not, because there is no D1 reader to test them against.

## 5. Conversion path (candidate, not executed)

1. D1 export SQL → logical export (manifest + ndjson), one deterministic mapping per
   family, `payload` authoritative, derived columns re-derived and reconciled.
2. `lighting restore` into a scratch embedded SurrealKV store (same command as any
   other restore).
3. `verify_restored_from` on the target, plus a re-export and `export_hash` comparison
   against a second restore (the round-trip property the native suite already proves).
4. Independent semantic checks: resolved knowledge, historical retrieval, scope
   enforcement and the hosted-parity surfaces that already have differential suites
   (`tests/recall_matrix.rs`, `tests/atomic_semantics.rs`).
5. Only then is a cutover a decision; the write freeze method from LK-CUTOVER-003 is
   the existing precedent.

## 6. Unresolved risks

- Row-level truth of the production corpus could not be re-verified (export file
  absent). Any conversion estimate should be re-based on a fresh, authorised export.
- The access plane has no native target, so a "complete" migration today would lose
  authorization metadata unless it is deliberately excluded and re-established.
- `mutation_receipt` and `remember_idempotency` map unevenly onto three native
  families; a naive mapping would double-count or drop replay protection.
- The native schema version is recorded but never enforced (audit §7.7), which makes
  a version-crossing migration undetectable rather than refused.

## 7. Permanent gap: `belief_revision` cannot be carried (evidence, not a TODO)

Native `BeliefRevision` requires eight fields; the hosted row can supply five:

| native field | hosted source |
| --- | --- |
| `id` | `belief_revision.id` |
| `belief_id` | `belief_revision.belief_id` |
| `created_at` | `belief_revision.created_at` |
| `previous_value` | derivable from the previous revision's payload, or null |
| `new_value` | derivable from this row's payload, or null |
| **`trace_id`** | **nothing** — `trace` carries `id`, `payload`, `created_at` and no belief link at all |
| **`transition_type`** | **nothing** — `ReconciliationAction` is never recorded on the hosted row |
| `claim_id` | nothing, though it is optional |

Checked against `crates/lighting-store-d1/migrations/0001_hosted_schema.sql`: the hosted
`belief_revision` is `(id, belief_id, from_updated_at, payload, created_at)` with a
`UNIQUE (belief_id, from_updated_at)` arbiter, and the hosted `trace` table has no
`belief_id`, no transition and no claim reference.

**Therefore `belief_revision` is declared incompatible and stays that way.** The two
missing fields are not formatting gaps:

- `trace_id` would have to be guessed by matching payload text between two tables that share
  no key — an invented provenance link, which is exactly what the verbatim-identity decision
  exists to prevent.
- `transition_type` records *why* a belief changed. It is not recoverable from the row, and a
  default would assert a reconciliation action the host never took.

Two things would reopen this, and neither is in hand:

1. a hosted export that actually populates a trace/transition column (none exists in
   migrations 0001–0005);
2. a decision that a migration may synthesise provenance for history rows — which would need
   to come from Lucy, not from the converter.

Until then, revision *lineage text* survives inside the belief and claim payloads and in the
`belief_revision` rows themselves if exported natively later; what does not survive is the
native revision *graph* for migrated beliefs. That is a real, bounded loss and it is named
here rather than discovered during a cutover.

## 8. Next action

Write the D1 export → logical export reader (item §4.1) against a small synthetic D1
export fixture committed as a test fixture, not against private data, and drive the
five required migration tests through it. That is bounded, reversible, and it is the
only thing standing between the current tooling and a real conversion.
