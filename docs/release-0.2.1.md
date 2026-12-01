# Lantern Keeper 0.2.1 Release (candidate `2c04a14`)

## What changed
- **Domain refusal compatibility** – authenticated `Forbidden` and `NotFound` tool errors now return **HTTP 200** with a JSON‑RPC `result` containing `isError: true` and the typed payload (`{message, typed}`).
- Authentication (`401`), other protocol errors (`400`/`409`/`500`) retain their original status and typed JSON‑RPC envelope.
- No‑existence‑oracle preservation: a wrong‑owner id (exists in another scope) and an unknown id are byte‑identical on the wire (`CoreError::NotFound`).
- Version bumps to `0.2.1` for `lantern-mcp-core` and `lighting‑worker` (serverInfo.version reports `0.2.1`).
- Smoke‑pipeline steps **12‑14** added to pin the new contract; existing steps 8‑9 (revision conflict, invalid argument) remain unchanged.

## Compatibility
- Existing client SDK families (`@modelcontextprotocol/sdk` 1.32.2, `mcp` 2.3.0) now see refusals as regular tool results (`isError:true`) instead of transport‑level exceptions.
- Clients that relied on HTTP 403/404 for domain refusals will see **200 + isError** – this is a documented trade‑off.
- The gateway (`apps/lantern‑chatgpt`) is a byte‑passthrough; no changes required.

## Rollback plan
1. **Tag the current release** (e.g. `v0.2.1‑candidate`).
2. To revert, checkout the previous tag (`v0.2.0`) on `master` and push a fast‑forward or new branch.
3. The smoke workflow will detect the missing steps 12‑14 and fail, preventing accidental deployment.
4. If a hot‑fix is required, create a new candidate branch from the `v0.2.0` tag, apply only the necessary fixes, and bump the version to `0.2.2`.

## Verification checklist (green CI)
- `cargo fmt --all -- --check`
- `cargo clippy -p lantern-mcp-core --all-targets -- -D warnings`
- `cargo test -p lantern-mcp-core` (64 green, including 3 new gate tests)
- `cargo test -p lighting-store-d1` (11 green, including `source_owner_isolation.rs`)
- `cargo check --locked --workspace -j 2`
- `cargo check --locked --target wasm32‑unknown‑unknown -p lighting‑worker`
- **Synthetic Miniflare round‑trip** (forbidden, not_found, 401/400/409, follow‑up search) – already recorded.
- **SDK legs** – TS 1.32.2 and Python 2.3.0 client checks (already recorded).

All evidence is in the repository; no re‑run of heavy builds is needed.
