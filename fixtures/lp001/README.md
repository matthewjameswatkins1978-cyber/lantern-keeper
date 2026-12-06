# LP-001 shared conformance fixtures

Language-neutral fixtures captured from real surfaces. Each file records its
provenance in the top-level `_provenance` object.

- `observed-live/` — payloads returned by the hosted 0.2.1 worker
  (`lantern-keeper-mcp`, protocol `2026-07-28`) during LP-001 acceptance on
  2026-12-06, read path only (the available credential is read-only).
- `expected/` — contract shapes from the reviewed worker code
  (`apps/lighting-worker/src/lib.rs`) and `crates/lighting-store-d1`
  (`remember_m1.rs`, `atomic_semantics.rs`). These are proven by the crate
  tests, not by a live hosted write; a fixture is never cited as live
  evidence when it is not.

Consumers: `crates/lantern-plug/tests/wire_contract.rs` (Rust) and
`bindings/python/lantern_plug.py` self-checks. Both must parse the same
files byte-for-byte; one semantic contract, shared fixtures.
