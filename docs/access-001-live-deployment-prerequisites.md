# ACCESS-001 — live deployment prerequisites

Owner: Lucy (acceptance). Prepared by the LK lane (PR #34, exact head
`56bd5b4ab85daa8695d211765929d047e34c4874`). This list is what must be
TRUE before live acceptance can run against a real deployment. Ordered;
every step names its evidence or decision. Hard prohibitions carry
throughout: no blind cutover, no replacement credentials, no direct
database permission writes, no deploy of an unaccepted head.

## Phase A — before any deploy (owner-gated)

1. **Acceptance of the exact head.** Independent exact-head final
   review SOUND + CI green on `56bd5b4` (runs `47683263454`,
   `47683257772`: fmt, `check --locked --all-targets --all-features`,
   clippy `-D warnings`, full workspace tests) + local preview 19/19 +
   migration-first evidence doc. Nothing merges or deploys before this.
2. **Migration BEFORE deploy (hard ordering).** Owner-authorised apply
   of `crates/lighting-store-d1/migrations/0004_access_grants.sql` to
   production D1 through the supported mechanism (wrangler `d1 execute`
   with the repository's deploy credentials — the same class of
   authority as any release migration). Additive only; sets
   `schema_version=hosted-3`; sets NO cutover flag; old code ignores it.
   Why hard: evidence Phase 1 (`docs/access-001-migration-first-evidence.md`)
   — against a database without these tables every request fails closed
   (HTTP 500 typed `storage`, no data, no secret fallthrough), so a
   deploy-first mistake is a total authentication outage.
3. **Real-entries parity dry-run BEFORE migration executes.** Owner
   supplies the production credential entries JSON at session time
   (digests only; the generator holds no credentials); run
   `cargo run -p lighting-store-d1 --example access_parity_dryrun -- <file>`.
   Required output: `PARITY OK`, planned rows reviewed, and — critically
   — **at least one entry maps to `workshop_steward=1`** (steward
   provisioning decision: the conversational surface cannot create
   stewards by design; initial stewards come only from these rows).
   If no existing entry is a steward, the owner designates one in this
   migration step before it runs.
4. **Deploy the accepted head.** Ordinary machinery only: manual
   wrangler deploy of `apps/lighting-worker` from `56bd5b4` with the
   pinned toolchain (wrangler 4.168.0, worker-build 0.9.0 `--locked`, or
   the recorded manual equivalent), or repair of the tag workflow first
   (its 5 runs, 0 successes — owner's choice). The workflow's synthetic
   deploy-proof proof must pass.
5. **Production credentials unchanged.** Existing secrets stay as they
   are — `LANTERN_MCP_CREDENTIALS`, `LANTERN_MCP_PROJECT_CREDENTIALS`,
   `LANTERN_MCP_ENROLLMENT_CREDENTIALS`, `LANTERN_MCP_DEPLOY_PROOF_SHA256`,
   `LANTERN_DB` binding. No replacement credentials, no rotated tokens,
   no permission edits in secrets. Lucy's OAuth read connection and
   Muse's personal RW grant must survive untouched.

## Phase B — post-deploy, PRE-cutover verification (nothing is revoked yet)

6. `lantern_status` reports `schema_version: hosted-3`, pinned version.
7. **Legacy behaviour identical**: lucy-chat OAuth grant works (read
   tools, no remember on the read-only grant), Muse personal RW works,
   enrollment read path works, deploy-proof path works (workflow proof).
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
11. **Real client proof against the live deployment**: an independent
    client authenticates under a migrated/managed identity and performs
    read, write, and byte-exact readback on the real deployment (the SH
    provider-mode adapter is the intended template; matrix A steps as
    applicable). Required BEFORE the cutover flag, per the standing rule
    that legacy fallback stays active until parity is proven AND real
    client proof exists.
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

## Explicit non-prerequisites (do NOT block on)

- No new infrastructure, gateway, or service.
- No Switchboard admin/enroller credential (separate owner step, other
  lane).
- No change to the SH adapter (verified byte-stable against `6ebc2ab`
  contract; SH head `e44a2a9`).
- No client-side relevance filtering or recall-semantics change (LK
  finding, recorded, out of scope).
