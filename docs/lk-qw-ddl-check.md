# LK-QW-DDL-CHECK — native statement-error inventory

Baseline `91596b8a6d8b4c7fc9a3502f11326da2f11593c7`, locked SurrealDB 4.0.1.
Reviewed the native store query call sites for discarded statement results;
this is a read-only source audit, with a disposable server experiment.

## Confirmed gaps

| Path in `crates/lighting-store-surreal/src` | Unchecked results |
| --- | --- |
| `connection.rs` | Bootstrap schema and health probe |
| `source_store.rs` | Source migration |
| `memory_path_store.rs` | Both migrations and episode-to-project / episode-to-marker relation writes |
| `memory_store.rs` | Memory migration |
| `ledger_store.rs` | Ledger migration |
| `bridge_intent_store.rs` | Bridge-intent migration |
| `authority_store.rs` | Authority schema, grant write and revocation write |
| `receipt_store.rs` | Receipt schema and final receipt creation |

The receipt create is especially consequential: the caller returns the
receipt after the outer query succeeds, without checking the statement.
Grant and revocation writes similarly map the outer response to unit.
These paths can report success without proving the attempted effect.
The bounded-store and epistemic-store paths already inspect statement
errors. Indexed reads that extract their result, and raw query helpers
returning the whole response, were not classified as discarded writes.

## Evidence and correction boundary

The installed SDK's `IndexedResults::check()` inspects errors carried in
a successful query response. A loopback-only SurrealDB 4.0.1 memory fixture
accepted a first `CREATE audit_fixture:first`, rejected a second create
of the same ID with a record-already-exists error, and returned only the
original value afterward. That checks the server statement behavior. It
does not invoke Lantern's receipt or authorization methods.

Start the repair with receipt creation and grant/revocation writes. Carry
the existing domain error mapping through `check()` and add a negative
adapter fixture that forces a statement rejection after successful
transport, then asserts an error and no new stored row. Repeat the
pattern for migrations and relation writes after ownership is agreed.
Keep this separate from retrieval integration and live migration.

## Repair: receipt + authority statement guards (Lane A, 30 November 2026)

Branch `lk/qw-ddl-check` (inventory commit above cherry-picked as cited
evidence). Scope is exactly the inventory's first step — receipt creation and
grant/revocation writes; migrations and relation writes remain parked with the
bootstrap owner (Lane B, after LK-12B), per the split recorded in the wake and
collision receipts.

- `receipt_store.rs`: `SurrealReceiptError::StatementRejected { context,
  statement, detail }` plus a local `refuse_statements` guard (same
  `take_errors` pattern as `epistemic_store` and `bounded_store`) applied to
  the `CREATE receipt` response in `append`.
- `authority_store.rs`: the same typed variant and guard applied to
  `issue_grant` and `revoke_grant`, replacing the `map(|_| ())` response
  discard.
- `tests/statement_error_reporting_authority_receipt.rs` proves both paths
  surface a statement rejection made AFTER a successful transport, with no row
  persisted, and that the happy paths are unharmed.

Forcing the rejection took more care than the guard itself: every domain layer
pre-checks what it owns (receipt append verifies ids and chain links, the
authority ledger owns revocation ids), so duplicate-id CREATEs never reach the
statement layer on those paths — only grant issuance has no id pre-check and
takes the inventory's loopback duplicate lever directly. The other two use a
test-local schema lever on the disposable store: tighten `payload` to
`TYPE int` (compat level 4 requires an empty table, so the receipt test
tightens first, proves rejection at zero rows, restores the column, then runs
the sealed happy path), so the next otherwise-valid CREATE carries a string
into an int field — a genuine statement error inside a successful transport.

Gates on this branch: `cargo fmt --all -- --check` 0; `cargo clippy -p
lighting-store-surreal --all-targets -- -D warnings` 0; full
`lighting-store-surreal` suite green including the new test, with the ci.yml
`LIGHTING_SKIP_INTEGRATION_TESTS=1` switch and `RUST_MIN_STACK=33554432`.