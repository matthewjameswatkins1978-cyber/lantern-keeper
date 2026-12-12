# LK-DEEPSEEK-002 — D7 commercial readiness

Status: **DESIGN TARGET — no infrastructure purchased, provisioned or migrated.**
Revision: `lk/deepseek-infra-001`. Prices are external facts with the check date
shown; everything else is measured in this repository or explicitly assumed.

This record is the answer to one question: **can Lantern Keeper be operated for
about $10 a month, and what still stops it being sold?**

## 1. Two candidate topologies

**A. Cloudflare Worker + D1** — what production runs today (version 0.3.0,
`hosted-3`, D1-backed worker writes). Serverless, no host to patch, globally
distributed reads. Its seam is narrow: remember, correction, scoped reads and the
13-tool MCP catalog. It implements none of the eight core repository traits, so it
cannot store claims, episodes or traces at all (`docs/lk-deepseek-001-phase-a-audit.md` §6.1).

**B. One small VPS running the native service with embedded SurrealKV** — the
complete memory model: all eight repository traits, the full HTTP surface, the
native MCP catalog, real transactions and CAS inside the store.

The storage question is already settled by D2: embedded SurrealKV survives a hard
kill with every record intact and needs no service to supervise. A standalone
SurrealDB server inside the VPS is only worth adding when several processes must
share one store, and only after its durability is configured — as shipped it is
faster and *less* durable than the embedded default.

## 2. Minimum viable requirements

Measured or derived, not guessed:

| requirement | basis |
| --- | --- |
| RAM | native service + embedded store fit in a 512 MB–1 GB container at current corpus size; a *standalone* SurrealDB server alone measured 55.8–130.6 MB RSS in D2 |
| Disk | current production corpus is a 28.09 MB D1 export for ~4 100 records (≈7 KB/record raw SQL); native storage is smaller. 10 GB covers roughly a 250× growth in record count |
| CPU | one shared vCPU. The dominant cost is a commit fsync (~25 ms on the D2 host), not CPU |
| Write throughput | ~40 durable writes/s on the embedded lane at `sync=every`, measured. A ten-tenant commercial workload of 5 000 writes/day uses ~0.1 % of that |
| Backup target | off-host object storage; the logical export is the backup format, so the requirement is bytes, not a database service |

## 3. Monthly cost at real usage

Prices checked **2026-12-12**. Nothing here is authorised spending.

**Topology A — Cloudflare**, Workers Paid account minimum **$5.00/mo**, which
includes 10 M requests and 30 M CPU-ms per month; D1 on that plan includes 25 B
rows read/mo, 50 M rows written/mo and 5 GB storage, then $0.001/M rows read,
$1.00/M rows written and $0.75/GB-mo
(`developers.cloudflare.com/d1/platform/pricing`).

At current volume — a few thousand rows written per month and a 28 MB database —
the whole thing sits inside the included allowances. **Estimate: $5.00/mo**, and
it would take roughly 10 000× the current write volume to leave the included tier.

**Topology B — one VPS**: Hetzner CX23 (2 vCPU, 4 GB, 40 GB NVMe) at **€5.49/mo**
plus IPv4 **€0.50/mo** for new orders since 2026-06-15, ≈ $6.50/mo. Alternative:
Fly.io `shared-cpu-1x` at 512 MB **$4.39/mo** plus a 10 GB volume at $0.15/GB-mo
($1.50) ≈ **$5.90/mo**. Add off-host export storage — a few hundred MB is cents.

**Estimate: $6–7/mo**, inside Matthew's ~$10 target with room for off-site backup
and a second small host for restore drills.

Both topologies fit the target. The decision is therefore **not** a cost decision;
it is a capability decision, and today the capability argument favours B (complete
memory model) while the operational argument favours A (nothing to patch).

## 4. Growth assumptions

Stated as assumptions, not measurements:

- One commercial tenant writes in the low thousands of records per month and reads
  10–100× more than it writes. Memory is a *read-amplified, write-light* workload.
- Record shape is stable at ~1–7 KB. Storage grows linearly with records; nothing
  in the current schema has an unbounded per-record history except `belief_revision`
  and `receipt`, which grow with corrections rather than with knowledge.
- The binding limit at $10/mo is **not** storage or requests. It is that a single
  embedded store is single-writer and single-node: there is no horizontal scale-out
  and no hot standby. That becomes the real commercial question long before the
  invoice does.

## 5. Backup and recovery requirement

Backups only count once a restore has been verified. The exporter now carries
every durable record family — including the idempotency and receipt state that a
restored store needs to refuse replayed writes — and `restore_from` reports
`verified` only after every exported record id is present in the target. A backup
file that has never been restored is not evidence. See
`docs/lk-deepseek-001-phase-a-audit.md` §6.2 and the D3/D4 work on this branch.

- **RPO**: time since the last verified export. Target one fenced export per day.
- **RTO (measured, current corpus ≈4 000 records)**: **~9 s** on either lane in a
  release build, plus verification — plan **under a minute** end to end. The earlier
  "~96 s embedded / ~14 s server" figure here came from debug-build measurements and is
  withdrawn; see the release re-run in `docs/lk-deepseek-002-d2-surreal-qualification.md`.
- RTO is still linear in record count: restore now writes per-table transaction
  batches rather than one statement per record, so the constant is smaller, not the
  order. This was the D6 batching item, now landed.
- Restore drills must target a fresh isolated database, never the live one.

## 6. Upgrade and rollback

Upgrade (candidate procedure, not yet exercised end to end):

1. Take a fenced export and record its `export_hash`.
2. Copy the data directory (or the D1 database) alongside the export.
3. Run the new build's schema initialisation and migrations against a *copy*.
4. Verify: restore the export into an empty store of the new version and confirm
   `verified` plus an identical re-export hash.
5. Only then point the service at the copy.

Rollback: the logical export is engine- and version-independent, and the previous
binary plus pre-upgrade data copy are retained. Rollback is therefore "restore the
export into the previous version", with the same measured RTO. A schema change that
the previous version cannot read is the failure this guards against — and because
the recorded schema version is never enforced today, that failure would be silent.
Enforcing the schema version is a release blocker, not a nicety.

## 7. Observability

Present: `/health` and `/version` routes; typed error codes; the hosted worker's
`schema_meta` status read.

Missing, and required before selling: request latency and error-rate counters, store
size and record-count trend, **backup age**, and restore-verification results. Only
backup age and restore outcome actually protect the product; the rest is comfort.

## 8. Tenant and scope isolation

- **Hosted lane (strongest today)**: `scope_hash` is the partition, not a
  post-filter — a wrong-scope query cannot leak another tenant's text, proven by the
  recall differential suites — plus the ACCESS-001 managed grant plane with hashed
  credentials and per-scope read/write grants.
- **Native lane (weakest)**: `scope` arrives in the request body unauthenticated and
  the correcting principal is hard-coded (`CORRECTION_IDEMPOTENCY_PRINCIPAL =
  "matthew"`). Native MCP has no credential check at all. Tenant isolation is
  therefore advisory on the lane that holds the complete memory model.
- Both lanes are logically isolated only: one namespace/database, one process. No
  physical separation per tenant, and no per-tenant billing meter.

## 9. Remaining commercial release blockers (ranked)

1. **Identity — partly closed in LK-DEEPSEEK-003.** The native lane now has a real
   boundary: principals, SHA-256 credential fingerprints (secrets never stored), and
   per-scope read/write grants, with the correction route resolving a caller and
   authorizing its scope before writing. What remains before this stops being a
   blocker: enforcement is behind `LIGHTING_AUTH_MODE` and **defaults to off** (the
   native MCP surface has no credential check at all, so flipping it would break every
   existing caller in one release); the other mutating routes still accept scope from
   the body; and there are no native control-plane routes for enrol/revoke. The default
   flip is a release decision with a client migration story attached, not a code change
   to slip in.
2. **Tool-surface divergence — documented and drift-tested, not eliminated.** 8 native
   stdio tools, 4 native HTTP tools, 13 hosted. `lighting_core::mcp_contract` is now the
   single authority for which names exist on which surface and three test suites fail on
   drift, so the divergence is a decision rather than an accident. It is still three
   catalogues: a client written against one surface does not get the others, and scope
   enforcement plus refusal granularity differ between them (both differentially tested
   and pinned). A commercial product still cannot ship three catalogs.
3. **Hosted lane capability.** The D1 seam stores notes and beliefs but no claims,
   episodes or traces. Selling "Lantern's memory model" on the D1 lane would be
   selling something the lane cannot store.
4. **Schema version is recorded but never enforced**, and migrations run as
   independent per-repository queries with no gate. Upgrade safety depends on it.
5. **No scheduled, verified backup.** PR #52 is script-level and awaits acceptance;
   nothing yet proves a restore on a schedule.
6. **Restore cost scales linearly** with record count (measured above). Fine today,
   a growing recovery window tomorrow.
7. **Observability** is health-only; there is no backup-age signal.

Items 1–4 are engineering. Item 5 needs a scheduler and off-host storage. None of
them requires spending money.

## 10. Recheck of production status

The audit's verified observation (2026-12-12) stands as historical fact: version
0.3.0, hosted-3, D1-backed worker writes. It was **not** re-verified live in this
session: no deployment endpoint or credential is in scope for this lane, and
re-checking is not worth borrowing production credentials for. Treat the live status
as owned by the deployment record, not by this document.
