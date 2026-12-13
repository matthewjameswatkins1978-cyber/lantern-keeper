# LK-ROUND2-CLOSEOUT — consolidated receipt

**Integration lead:** Ember · **Acceptance:** Lucy (retained) · **Date:** 2026-12-13
**Candidate:** `lk/ember-integ-001` (draft PR #57 → master) · **Master at closeout:** `00bba7e5`

## Incorporated contributions

| Lane | Heads incorporated | Content |
|---|---|---|
| DeepSeek (infra/access) | `3134ee9` (infra) + `252cf15` base + `3530d74…4cb285d` + `d72aeed` (r2d, 11 commits) | SurrealDB persistence, D1 converter + native transforms, native identity + PrincipalRole (schema 14, restore refuses missing/unparseable role), Knockknock domain/store (atomic provision, slot release, stored expiry), DecisionAuthority facade layer, restore-interruption retune (2000 records/4s) |
| Mimo (memory) | `7dac043` (+ `16778d5` bridge, `04a9ad3` doc notes) | Evidence compatibility, resumption, acquisition, invalidation shadow + ChangeSet→invalidation bridge (exhaustive 28-table classification, fail-closed refusals), migrated-lineage policy doc + holder pins |
| PR #51 (EW6) | `9bc0977` | Lesson applicability: outcome evidence at compile boundary, eligibility/inclusion separation (union-merged with rung-2/3) |
| Ember (qualification/integration) | suites + merges through `9d79218`, closeout merges, route wiring | 5 adversarial/behaviour/journey suites, Knockknock K/N/S/R probes, join admission HTTP routes over DecisionAuthority (POST/GET joins, decide, principal role change), this receipt |

Docs-only master `00bba7e5` (release-0.3.0.md) merged. No commit from any lane is outstanding: DeepSeek receipt at `d72aeed`, Mimo receipt at `7dac043` (final, fetched), both ancestors of the candidate.

## Decisions applied (Lucy/Matthew, recorded in handover + dispatches)

- belief_revision: declared incompatible, original export retained, no fabricated lineage.
- Missing holders: no inference; counted scoped exclusion; explicit assignment only.
- Error envelopes: retained as documented (F-B7); new join routes use the identity envelope, recorded in code.
- Auth: externally served routes authenticated + scoped; loopback compatibility explicit in configuration only; new join routes never anonymous.
- Access architecture: Knockknock = admission, Latchkey/provider = sole grant authority, Secret Hatch = vault/broker. No duplicate ledger (SH#6 alignment verified in code).

## Qualification evidence (final candidate content)

Local (this host, `-j1` where link contention required, `RUST_MIN_STACK=16777216`, `LIGHTING_SKIP_INTEGRATION_TESTS=1` for the remote lane):

- lighting-core: 186 lib + suites green (incl. knockknock 18, migrated_holder_policy 4 — re-run by Ember)
- lighting-migrate: 8 + 14 green (Ember adversarial incl. F1/F2/H-series pins)
- lighting-store-surreal: all suites green incl. knockknock_store 11/11 (concurrent-approval race committed at d72aeed), invalidation_bridge 9/9, restore_interruption 2/2 at 2000/4s
- lighting-service: lib 96 passed + 1 ignored (join_facade 8/8); all test binaries green incl. ember_behaviour_matrix 7/7, ember_integration_journey 1/1, ember_join_routes 4/4 (Ordinary-RW + Enroller decide refusals, ceiling, forged-actor refusal, rotation-preserves-rights, owner-only role change, deny slot release), ew6_applicability_wiring 7/7, ew6_retired_disclosure 3/3, contradiction_closure 3/3, evidence_bundle 3/3
- lighting (CLI): ember_cli_journey 1/1 (d1-convert/restore/export, hash equality, authorization decision survival, error paths)
- clippy `-D warnings` clean (core/migrate/service/store/lighting targets); `cargo fmt --all --check` clean

Hosted CI (PR #57): both rust runs green at `9d79218` (fmt/check/clippy/test/python) — pre-closeout head; final closeout head re-runs on push. Implementation qualification ≠ hosted deployment: no live steward/Dot proof claimed (see limitations).

## Remaining limitations / blockers

1. **Steward Dot host isolation unproven** — needs real deployment inspection with host credentials (spec §3 P0); join routes prove caller-role enforcement in synthetic service, not host-session isolation.
2. **PR #26 OAuth candidate undeployed from repo evidence** — read-only by design; cannot carry steward decisions (see handover checkpoint 5).
3. **claims→Row semantics unscoped** (Mimo): claim changes refuse reuse globally (UnmappedContent) — deliberate, contract-first.
4. **belief_revision** permanently incompatible (above); **holder-less migrated memory** scoped-invisible by doctrine (counted).
5. **Self-knock channel**: synthetic route slice admits enroller/steward/owner openers; ordinary self-knock via broker channel is not yet wired.
6. Join list/status visibility rules are synthetic-slice simplifications (admin/enroller/subject) pending Lucy product review.

## Superseded PRs — recommended disposition

- **#51 (lk/ew6-applicability-wiring):** content merged into candidate (union); recommend Lucy close as superseded-by-#57 after acceptance, preserving its regression suites (now in-tree).
- **#26 (LK-CHAT-001 OAuth):** keep open/draft as the read-only ChatGPT candidate; not part of #57; deployment remains owner-provisioned.
- **#57:** the single integration candidate. Recommend Lucy review → merge when satisfied; no other integration PR should merge ahead of it.

Evidence recording note: a Lantern Keeper shared-memory save of this receipt was attempted by Ember's credential and refused (orbidden: credential lacks write permission for this scope, project=lantern) — the durable record is this repo document + PR #57, not a Lantern note. No permission was changed to work around it.

## Environment note

D: filled to 0 GB mid-closeout (accumulated `target/` caches: lantern-keeper 153GB cleaned with owner consent, others noted). Link failures `0xffffffff/1318/1140` correlate with concurrent linkers/disk pressure; `-j1` sequential linking is the reliable local mode. DeepSeek pruned his own 118GB cache similarly.
