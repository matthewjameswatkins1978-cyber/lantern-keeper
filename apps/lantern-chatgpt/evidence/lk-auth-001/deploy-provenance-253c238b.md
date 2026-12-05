# Deploy provenance — LK-AUTH-001 gate-4 fix (253c238b)

Recorded 2026-12-05, immediately after the production deploy, closing the
evidence gap Pi 2 flagged: deployed version `253c238b` carries no
`workers/message` annotation, so the serving-source linkage rests on build
provenance recorded here rather than on the deployment record itself. The next
deploy from this lane will carry a commit-tagged `wrangler deploy --message`.

## The attested triple

- **Deployed Version ID**: `253c238b-5080-41db-8fd6-8182178b3cee`
  (script etag `a5db0eeb…`, version number 9, handlers `["scheduled","fetch"]`,
  independently verified read-only by Pi 2)
- **Source commit**: `aefeb121d23fbc8113f02e7a0837d4618cd266ec`
  (`lk/lk-auth-001-gateway-repair`, branch tip at deploy time)
- **Build/deploy time**: 2026-12-05T15:19:27Z (record created
  `95a0b74f-ed15-4845-a3d5-2568b85a359d`, traffic 100%)

## Why the linkage is trustworthy (and what it is not)

- `git rev-parse HEAD` returned exactly `aefeb121d23fbc8113f02e7a0837d4618cd266ec`
  in the clean worktree `D:\Projects\wt-lantern-chat` immediately before
  `npx wrangler deploy --config wrangler.lk-auth-001.deploy.local.jsonc`
  (wrangler 4.168.0, upload 297.40 KiB, startup 4 ms). `tsc --noEmit` exited 0
  immediately prior. No other upload to this worker occurred between the
  rev-parse and the deploy receipt.
- Pi 2's structural corroboration: the deployed version registers a
  `scheduled` handler, which the pre-repair lineage (`7ea7e28` /
  `101706ab`) did not have — the deployed build is post-repair.
- Byte-identical rebundle comparison is impossible on purpose: the wrangler
  bundle embeds build-time module paths, so etags cannot be compared across
  worktrees. This note is therefore an attestation of execution provenance,
  not a content hash match. Behavioural settling of gate 4 remains Lucy's
  live connector witness, as agreed.

## Rollback points (verified intact)

- `02b3403a-bc10-4447-be56-e9dbc4820ddd` — "LK-AUTH-001 durable grants
  8bc845b", deployed 12:06:30Z (stage A of this mission)
- `101706ab-ca42-4799-a6cd-3e6ddbb37f40` — pre-repair lineage `7ea7e28`

## Post-deploy sanitized observations (read-only)

- OAuth metadata unchanged: issuer correct,
  `scopes_supported: ["lantern:read-and-remember"]`.
- KV `81a38d7e`: exactly 9 keys (8 client records + the standing grant),
  zero expiry fields on all of them (durable through redeploy).
- One `lantern.oauth.token_error` event observed in a bounded
  4-minute `wrangler tail` window on 2026-12-05 ~15:22Z:
  `status 400, code invalid_grant, category refresh-token-grant,
  reason grant_not_found`. Sanitized; token material never logged. This is
  consistent with a caller presenting a refresh token that has no matching
  grant in this KV (e.g. a pre-migration or cross-environment token left in
  a client's cache). It is recorded as an open observation for the gate-4
  witness interpretation, not diagnosed: a single event, writer unknown.
  The subsequent connector flow outcome in Lucy's witness settles it.
