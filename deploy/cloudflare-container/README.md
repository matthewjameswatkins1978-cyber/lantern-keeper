# Lantern Keeper — Cloudflare Containers Qualification Package

Isolated Cloudflare Workers Paid + Cloudflare Containers deployment for the
portable native `lighting` Docker image (`../../Dockerfile`) connected to
SurrealDB Earth.

- **Does not modify** the existing production D1 Worker (`apps/lighting-worker/`).
- **Does not modify** the root `Dockerfile` public demonstration contract (`WARDEN_PUBLIC_DEMO=1`, `embedded-surrealkv`).
- **Single economical instance:** `instance_type = "lite"` (1/16 vCPU, 256 MiB RAM, 2 GB disk; bump to `"basic"` only if measured heap usage requires 1 GiB), `max_instances = 1`, `sleepAfter = "2m"`.
- **No unnecessary keepalive traffic:** Container suspends after 2 minutes of idle time and wakes on demand for the next HTTP or `/mcp` request. All durable state lives in SurrealDB Earth.
- **Google Cloud Run** remains a parked fallback (`docs/lk-home-001-runtime-assessment.md`), not a second active deployment.

## 1. Prerequisites (owner-approved qualification only)

1. Confirm Cloudflare Workers Paid is active and `wrangler login` (or a scoped `CLOUDFLARE_API_TOKEN` via Secret Hatch) is authenticated.
2. Confirm the isolated SurrealDB Earth qualification database (`lk_home_001_qual` / `lantern_qual`) and scoped database user exist. Never point qualification at production data.
3. Update non-secret `vars` in `wrangler.jsonc` (or pass `--var`) with the real Earth qualification endpoint and database username.
4. Set the database password as a Cloudflare Worker secret (never in Git or `wrangler.jsonc`):
   ```bash
   cd deploy/cloudflare-container
   npm install
   npx wrangler secret put LIGHTING_SURREAL_PASSWORD
   ```

## 2. Deploy isolated qualification service

```bash
cd deploy/cloudflare-container
npm run typecheck
npx wrangler deploy
```

## 3. Qualification verification checklist

Replace `$URL` with the deployed `https://lantern-keeper-earth-qual.<subdomain>.workers.dev` URL:

1. **Health & readiness (wakes container on demand):**
   ```bash
   curl -fsS "$URL/health/live"
   curl -fsS "$URL/health/ready"
   ```
2. **Unauthenticated `/mcp` refusal (must return HTTP 401):**
   ```bash
   curl -s -o /dev/null -w "%{http_code}\n" -X POST "$URL/mcp" \
     -H "Content-Type: application/json" \
     -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"qual","version":"0.1.0"}}}'
   ```
3. **Authenticated ordinary vs steward tool separation:**
   - Call `POST $URL/mcp` (`tools/list`) with an ordinary agent bearer: must see only ordinary memory tools, no `lantern_join_*` / steward admin tools.
   - Call `POST $URL/mcp` (`tools/list`) with the steward bearer: must see steward admission tools (`lantern_join_list`, `lantern_join_decide`, etc.).
4. **Wake-after-idle verification:**
   - Wait > 2 minutes (`sleepAfter = "2m"`) with zero traffic, then call `$URL/health/ready` and an authenticated `/mcp` read. Confirm clean wake and preserved Earth state.
5. **Export / restore compatibility:**
   - Verify logical export/restore against the same isolated Earth database via `lighting export` / `lighting restore` (verified by `restore_interruption` + `export_hash` parity).

## 4. Rollback

```bash
cd deploy/cloudflare-container
npx wrangler rollback
# Or to remove the isolated qualification Worker entirely without touching Earth data:
npx wrangler delete --name lantern-keeper-earth-qual
```
