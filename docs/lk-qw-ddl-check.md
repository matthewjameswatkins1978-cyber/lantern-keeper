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
