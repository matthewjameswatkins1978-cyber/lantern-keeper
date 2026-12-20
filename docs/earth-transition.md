# Earth transition candidate • 2026-12-20

HOLD. Isolated source only. Never deploy this branch over a running service.
Base b425dcc164d1bce27ad2b5b54102a44946d862bf. Incorporate the private prep
and OAuth changes before deployment. Keep a single hold per service when
reconciling them. No production values, identities or records belong here.

## Rehearse from repository root (PowerShell, disposable checkout)

```powershell
git rev-parse HEAD
git diff --check b425dcc164d1bce27ad2b5b54102a44946d862bf HEAD
node deploy/cloudflare-container/hold.test.mjs
python -B scripts/lk_verify_restore.py --test
cargo test --locked --manifest-path apps/lighting-worker/Cargo.toml transition_hold
Push-Location deploy/cloudflare-container
try { npm install --ignore-scripts; if ($LASTEXITCODE) { throw "npm install --ignore-scripts" }; npm run typecheck } finally { Pop-Location }
cargo test --locked -p lighting --test hosted_mcp_compatibility -- --test-threads=1
```

Stop on each failure. Run hosted cases only with isolated dependencies.
Use the existing private service binding behind the stable MCP ingress for
direct and OAuth traffic. Preserve wrapper origin, KV, refresh, consent,
bearer identity and actual grants. No fallback to the old reader.
Keep the native handler private, disable public previews on the candidate.
The held entry accepts JSON MCP reads only. Probe container readiness internally.
Do not expose other native routes through the public ingress.

## Journal and decision gates

1. Record operator, approval, deadline, old revisions, routing, build digest
   (linux/amd64 registry readback), config hashes and actual client matrix.
   Qualify on synthetic data first. Compare authenticated read/write, steward
   and revoked profiles, correction conflict, replay, named recall, history,
   reconnect, cold/warm latency, resource headroom and native logical recovery.
   Record a successful mutation on disposable data before testing that same
   authorised profile under each hold. Denied credentials prove nothing about holds.
2. Only in an approved window, stop jobs, alternate routes, deploys and direct
   writers. Drain in-flight work. Explicit LANTERN_FROZEN=1 holds the D1
   candidate. Only 0 opens it. Keep LANTERN_NATIVE_MODE=held. Confirm
   d1_write_hold and native_write_hold on isolated fixtures. Verify reads.
3. One frozen SQL export. Encrypt with owner-held key, upload privately,
   download independently and decrypt. Preserve raw bytes. Owner-local only.
   With paths and fence ID set in PowerShell, use the existing converter.

```powershell
python -B scripts/lk_verify_restore.py $Frozen $Decrypted $Frozen
if ($LASTEXITCODE) { throw "Recovery failure" }
cargo run --locked -p lighting --bin lighting -- d1-convert $Frozen $Output --fence-id $Fence --require-complete --report $Report
if ($LASTEXITCODE) { throw "Conversion failure" }
```

4. Reconcile every family, refused/incompatible zero, archived and informational
   rows accounted. Compare native semantic hash, IDs, bytes, receipts, grants,
   history and replay (zero new records). SQLite fingerprint is separate.
   Only with target approval restore into verified clean production scope.
   Verify backend and both holds. Capture fresh D1 comparison SQL, never use
   it as a replacement migration input. Run
   `python -B scripts/lk_verify_restore.py $Frozen $Decrypted $Comparison`.
   Any difference or missing evidence stops the switch.
5. Switch reads only. Test existing OAuth session and refresh, direct tokens,
   current and historical reads, tool lists, refusals and absence of stale reads.
   Before commit restore old routing only if native writes provably never opened
   or succeeded. Isolate Earth, verify routing, reopen D1, invalidate snapshot.
6. Separate owner release decision required. Keep D1 fenced. Only setting
   LANTERN_NATIVE_MODE=committed releases native ingress. Treat activation or
   uncertain acknowledgement as irreversible. Verify approved client canary,
   receipt, readback and replay. If uncertain, stop writers, preserve journal
   and Earth export and recover forward. Never blindly replay or reopen stale D1.
7. Watch passive errors, duplicates, scope, latency, quota and backups during
   first hour, hourly through 72 hours, daily through day 14 then taper to day 30.
   Keep prior artifacts. No automatic reopening if operator disappears.

Outstanding evidence includes private integration, actual route controls,
runtime tests, offsite readback, provider limits, restore timing and owner approval.
No deployment commands are validated for this source-only revision.
