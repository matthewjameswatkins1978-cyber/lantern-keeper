# ACCESS-001 — live deployment prerequisites

Lucy owns technical acceptance. Use the exact corrected PR #34 commit from
the final repair receipt and verify its required CI checks before any merge,
migration, or deployment.

## Phase A — before any deploy

1. **Exact-head acceptance.** Lucy reviews the corrected commit, exact-head CI,
   and local Worker/D1 evidence. Use the accepted commit for all release steps.
2. **Read-only parity dry-run.** Use the owner-authorized production entries,
   including all active legacy binding classes, with
   `cargo run -p lighting-store-d1 --example access_parity_dryrun -- <file>`.
   Keep the digest-only input local. Require `PARITY OK` and verify scopes,
   read/write bits and steward roles across all supported entries. At least
   one existing approved entry must map to a steward. Owner recovery handles
   any missing steward before the rollout.
   For this release, pass `--owner-decisions <local-file>` after the inventory
   path. Set `muse_retain_sha256` to the proven original binding and
   `muse_retire_sha256` to the redundant Personal writer from the enrollment
   upload. A revoked binding row prevents legacy fallback from granting it
   access during the transition. Set `lucy_steward_sha256` only after verifying
   the existing Lucy read/write credential and its custody. Keep the
   inventory, decision file, and digest-bearing report local.
3. **Apply additive migration 0004 before deploying the Worker.** Use the
   existing Wrangler/D1 release mechanism with owner-authorized deployment
   credentials. Verify schema `hosted-3` and confirm the cutover flag is
   absent. The previous Worker ignores the additive schema. Deploying the
   candidate ahead of the migration would make authentication fail closed.
4. **Deploy the accepted Worker.** Use the documented Wrangler and
   `worker-build` deploy path and verify the existing synthetic deploy
   proof. Retain the existing secrets and bindings, including Lucy's working
   read/write connection and Muse's configured Personal writer.
5. **Check Secret Hatch compatibility.** The native vault adapter must use the
   matched PR5 revision for digest lookups through
   `lantern_access_bind_credential`. Conversational `lantern_access_get`
   continues to return canonical grant cards and credential state metadata.

## Phase B — post-deploy, PRE-cutover verification (nothing is revoked yet)

6. `lantern_status` reports `schema_version: hosted-3`, pinned version.
7. **Legacy continuity**: verify Lucy's existing read/write connection,
   Muse's current Personal writer, enrollment, and deployment proof.
   Check and record actual client behavior before changing authority.
8. **Managed path dormant**: no managed rows yet, so managed digests
   miss and legacy continues — absence of rows grants nothing (verified
   semantics; spot-check one ordinary bearer).
9. **Visibility spot-check**: a steward sees 12 tools / 4 access tools;
   a non-steward sees neither in `tools/list` and gets typed `forbidden`
   on a direct call.

## Phase C — owner acceptance session (cutover is LAST)

10. **One-time credential migration**: insert the parity-approved rows
    (principal/credential-digest/grant rows exactly as the dry-run
    printed), then re-run the parity comparison — entry-vs-planned must
    match row-for-row across all scopes and roles. This is release work,
    not a daily grant operation; recorded with who/when.
11. **Real client proof before cutover.** Muse must use its own production
    credential through its actual client to write in the authorized Personal
    scope and read the exact written bytes back by source ID. Verify Lucy's
    working read/write connection through its existing path before and after
    managed parity. Record the client, scope, receipt and byte equality.
    Keep legacy fallback active until parity and both client checks pass.
12. **Set `access_managed_cutover` — the last gate.** One explicit
    owner-authorised `schema_meta` statement after10 and11 pass. Never
    set by schema application or ordinary grant operations.
13. **Post-cutover checks** (script: `docs/access-001-denial-regrant-test-plan.md`
    Part 2, matrices A/B/C): ordinary legacy bearer → 401 typed
    `unauthenticated` with no fallthrough; deploy-proof still works;
    managed bearer works; grant → read/write as granted; downgrade →
    write denied; revoke → immediate denial; regrant under the same
    binding (fresh digest only if the credential itself was revoked);
    two recipients distinguishable; non-steward denied everywhere;
    DB outage fails closed.
14. **Rollback paths (both proven locally)**: clear the cutover flag →
    pre-cutover legacy behaviour restored (evidence Phase 3b); code
    rollback → redeploy `master@2fe9cdce` (schema `hosted-3` is additive
    and harmless to old code). Neither path edits data.

## Out of scope for this release

- New infrastructure, additional gateways, or a Switchboard enrollment grant.
- Client-side search filtering or changes to recall semantics.
