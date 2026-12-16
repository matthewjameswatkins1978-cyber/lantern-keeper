# LK-HOME-001 — C4 idle meter / control receipt (formal run)

**Status:** complete for this slice on 2026-12-14; no production change, no main/main write, no credential exposed.
**Target:** Earth instance `lantern-keeper-preview` — `wss://06h6sqbb8ltu3clhtjuogajdd8.surrealdb.earth`,
namespace `lk_home_001_qual`, database `lantern_qual`, database user `lantern_qual_service`
(`LIGHTING_SURREAL_AUTH_LEVEL=database`).
**Credential route:** `secret-hatch.exe resolve surrealdb-earth-qual` held in memory only and
passed to the probe/service as an environment variable; never printed, logged or written to a file.
No `main/main` access occurred.

## 1. What the 5-second SDK traffic actually is

Source (`surrealdb` 4.0.1, the SDK pinned by `Cargo.lock` at `4b45bec3`):

- `src/engine/remote/ws/mod.rs:35` — `const PING_INTERVAL: Duration = Duration::from_secs(5);`
- `src/engine/remote/ws/native.rs:248-258, 337-344` — the router starts `time::interval(PING_INTERVAL)`
  and on every tick sends `create_ping_message()` down the WebSocket.
- `src/engine/remote/ws/mod.rs:174-180` — `create_ping_message` is **not** a WebSocket protocol
  ping frame: it serializes `Command::Health` into a router request RPC message.

Earth semantics (official docs fetched 2026-12-14, `surrealdb.com/docs/operate/instances/earth`
and `surrealdb.com/pricing`):

- A **request** is "one HTTP request, or one WebSocket message that carries a query or another
  RPC method"; a request that writes nothing costs at least **one request unit**.
- **Active hours** run "until [the cell] is stopped, about 60 seconds after its last query, commit
  or delivered live update"; "a WebSocket that is open but sends no queries does not keep it
  running"; an idle instance that has scaled to zero uses no active hours.
- **Client time** counts how long WebSocket connections stay open: "an idle connection adds
  client time but no active hours."
- Earth FAQ: cold starts take ~300 ms; Earth Free includes **3,000,000 requests**, 10 GB storage
  and **100 database active hours** per month; Pro includes 10M requests and 1,000 active hours.

Consequently each `Command::Health` RPC is a WebSocket message carrying an RPC method and at
minimum consumes one request unit, even with zero application queries.

## 2. Measurement method

- Probe binary: `lighting` built from the `lk/home-001-wss` integration source in Neon's worktree
  (debug build finished 17:52:55 UTC, version `Lighting 0.2.0 (Lantern Keeper)`, SHA-256
  `3b8c4fb0b5d972393feb2180828f04c423b5d18b15b3817a10430e8c35054a9b`), copied to a temp dir before
  running. `surrealdb` SDK 4.0.1 is the connection driver; database auth level was required and
  worked (earlier 11:15 release binary predated database-auth support and was not used).
- Remote query probe: `/rpc` `signin` as the database user over HTTPS (token kept in memory), then
  `/sql` `RETURN 1;` with `Authorization: Bearer <memory>` and `Surreal-NS`/`Surreal-DB`.
  `Authorization: Basic` is not accepted by the Earth gateway for `/sql` (returns
  `{"error":"unauthenticated"}`), so the RPC bearer path was used; the secret never entered argv.
- Control: no SDK process connected and no queries for 75 s, then three `RETURN 1;` queries on one
  fresh HTTP client.
- Idle-with-SDK: started `lighting serve` with
  `LIGHTING_STORAGE=remote-surreal`, `LIGHTING_SURREAL_ENDPOINT=wss://…surrealdb.earth`,
  namespace/database/username/auth-level as above, `LIGHTING_HOST=127.0.0.1`,
  `LIGHTING_PORT=14417`, `WARDEN_PUBLIC_DEMO=0`, `LIGHTING_AUTH_MODE=off`; waited for
  `/health/ready`, settled 3 s, then measured two idle windows with no application queries while
  the SDK kept its WebSocket open.
- Process counters: `TotalProcessorTime`, `Win32_Process` `ReadTransferCount`,
  `WriteTransferCount`, `OtherTransferCount`, working set.

## 3. Measured results (2026-12-14, UTC)

Run started 17:54:17 UTC.

| Phase | Latency (ms) | Notes |
| --- | --- | --- |
| RPC signin | 1783.4 | first request/TLS; token present (not recorded) |
| Warm baseline (`RETURN 1;` ×3, one client) | 1389.2, 68.1, 67.3 | first includes fresh TLS; warm ≈ 67–68 ms |
| Control: after 75 s, no connection, no queries | 200.4, 73.0, 72.1 | fresh client first query ≈ +130 ms over warm |
| Idle 1: 120 s with SDK 5 s pings, then fresh query | 348.1, 57.7 | first ≈ +280–290 ms over warm |
| Idle 2: 75 s with SDK 5 s pings, query on the existing idle WebSocket | 413.6, 71.9 | first on the already-open WS ≈ +340 ms over warm |

Client process deltas while idle (no application queries):

| Window | Seconds | Expected SDK pings (5 s) | CPU Δ | Read Δ | Write Δ | Other I/O Δ | Bytes/s | RSS |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Idle 1 | 120 | 24 | 0.047 s | 0 B | 0 B | 1536 B | 12.8 B/s | 63.4 MiB (stable) |
| Idle 2 | 75 | 15 | 0.016 s | 0 B | 0 B | 960 B | 12.8 B/s | 63.4 MiB |

Observations:

- **Exactly 64 bytes per 5-second ping**: 1536 B / 24 pings = 64 B; 960 B / 15 pings = 64 B.
  Over the 195 s of idle, 39 ping intervals produced 2496 B of "other I/O" and 0.063 s CPU.
- Startup before the idle windows: CPU 0.375 s, RSS 63.4 MiB; memory stayed flat at 63.4 MiB.
- The first query after each idle window was ~280–340 ms slower than the warm follow-up, including
  the query sent over the **already-open** WebSocket session (413.6 ms then 71.9 ms). That is
  consistent with Earth's documented ~300 ms cold start after scale-to-zero: the 5-second health
  RPCs did **not** keep the cell active in this run.
- These numbers agree in order of magnitude with Neon's earlier 5m21s idle run (0.44 s CPU,
  1,528 B write, 13,523 B other I/O, ~42 B/s, 67.2 MiB RSS). This formal run isolates the ping path
  more precisely (64 B/ping, 12.8 B/s other I/O, ~0 write/read bytes).

## 4. Meter implication if a process stays connected

- 5 s interval = 12 pings/min = 720/hour = **17,280** `Command::Health` RPC messages per day =
  **518,400** per 30-day month.
- At the Earth minimum of ≥1 request unit per request, an always-connected Lighting process costs
  **≥518,400 request units/month** (~17.3% of the Earth Free 3M request allowance) even with zero
  application queries, plus one continuously open **client-time** connection.
- Bytes: 64 B × 17,280 ≈ 1.106 MB/day (~33.2 MB/30 days) of client-side traffic; egress is
  unlimited on Earth, but the requests still count.
- **Active hours:** the observed wake-latency behaviour indicates the pings did not prevent the
  60-second scale-to-zero in this run, so no active-hour cost was evidenced from pings alone. This
  is a latency proxy: this session has no Cloud API/dashboard meter read access, so exact
  request/active-hour counters in Studio are not independently read here. The request-unit cost is
  certain from the documented request definition + the measured 17,280 RPC/day; the active-hour
  effect is consistent with scale-to-zero.
- **Caveat:** other agents may have queried the shared qualification instance during the control
  window; latency variance is inherent across Cloudflare edges. The exact 64 B/ping arithmetic and
  the source-level `Command::Health` proof do not depend on latency.

## 5. Consequence for the runtime choice

- An always-on native runtime (or `min-instances ≥ 1` / a daemon holding the SDK connection) sends
  17,280 health RPCs/day even when idle; it should not be chosen without accepting that Earth
  request-unit and client-time consumption.
- A request-based scale-to-zero runtime (Cloud Run `min-instances=0` with request-based billing)
  stops the process between requests, so the 5-second ping stream exists only while an instance is
  serving requests. That is the runtime direction in `docs/lk-home-001-runtime-assessment.md`.
- No change to the running qualification instance, `main/main`, or production D1 was made.
