# LK-HOME-001 — Native Lighting/MCP runtime assessment and runbook

**Status:** research + runbook only; no deployment, traffic change or spend performed.
**Evidence base:** source at `4b45bec3c7c256379117e6d0dc90c78de86defe3` (`lk/home-001-wss`), read-only local/GCP inspection on 2026-12-14, official provider documentation as cited.
**Author:** DeepSeek (Pi), assigned non-overlapping slice per #56 comment 7707830457.

## 1. Constraint set

- Earth is the database only. Lighting/MCP needs its own native runtime with a stable
  HTTPS endpoint, per-client identity forwarding, restart/recovery and near-zero idle cost.
- Production remains the existing Cloudflare Worker `lantern-keeper-mcp` backed by D1
  (`apps/lighting-worker/wrangler.jsonc`); it must stay intact until an approved cutover.
- No paid provisioning, no live routing/permission change, no Bertha/Blueberry work, no
  guessed endpoint, no credential relay.
- `4b45bec3` supports a single authenticated listener for the native service:
  `LIGHTING_HOSTED_MCP_MOUNT=1` mounts `/mcp` on the main listener and requires
  `WARDEN_PUBLIC_DEMO=0` + `LIGHTING_AUTH_MODE=require`; `LIGHTING_ALLOW_NON_LOOPBACK_AUTH=1`
  admits `LIGHTING_HOST=0.0.0.0` only in that non-demo, require-auth configuration
  (`apps/lighting/src/main.rs`).

## 2. Verified environment facts (read-only, 2026-12-14)

GCP account/project from `gcloud config list` and `gcloud auth list`:

- account `matthewjameswatkins1978@gmail.com` (ACTIVE)
- project `resolve-ai-agentic-2608151746`
- enabled APIs: `run.googleapis.com`, `artifactregistry.googleapis.com`,
  `cloudbuild.googleapis.com` (Secret Manager is **not** in the enabled list)

Cloud Run (`gcloud run services list --region=europe-west2`, `describe lantern-warden-demo`):

- `lantern-warden-demo` exists in `europe-west2`, Ready, URL
  `https://lantern-warden-demo-6sidvosyra-nw.a.run.app`; image
  `ghcr.io/matthewjameswatkins1978-cyber/lantern-warden@sha256:57f31eec…`;
  `minScale=0`, `maxScale=20`, `containerConcurrency=20`, CPU 1000m / memory 1Gi,
  port 4317, timeout 60s, `WARDEN_PUBLIC_DEMO=1`, invoker IAM disabled (public).
  This is a legacy public demo; it is not used or modified here.
- `resolve-ai-control-plane` is unrelated and untouched.

Billing (Cloud Billing API read + Artifact Registry read):

- `cloudbilling.googleapis.com/v1/projects/resolve-ai-agentic-2608151746/billingInfo`
  reports `billingEnabled: false` and an empty billing account.
- `gcloud artifacts repositories list --location=europe-west2` fails with
  `PERMISSION_DENIED … BILLING_DISABLED` ("This API method requires billing to be enabled").

Production worker (source only, untouched):

- `apps/lighting-worker` is a compiled Rust→WASM MCP server bound to D1 database
  `lantern-keeper` (`wrangler.jsonc`), deployed by `.github/workflows/lantern-cloud-deploy.yml`.
  It cannot run the native `lighting` binary; it is a separate D1 implementation, not a proxy.
- Cloudflare Workers free plan limits (published 2026): 100,000 requests/day and 10 ms
  CPU/request. Existing production identity/endpoint must be preserved.

## 3. Runtime candidate comparison

| Option | Can run native Lighting + `/mcp` | Stable HTTPS ingress | Per-client identity | Restart / recovery | Idle behaviour | Cost / availability |
| --- | --- | --- | --- | --- | --- | --- |
| **Google Cloud Run** (europe-west2, existing project) | Yes: container from repo `Dockerfile`, single port; stateless POST `/mcp` JSON-RPC | `https://<service>-<hash>.<region>.a.run.app` TLS managed | `Authorization: Bearer <credential>` is passed through to the container; `hosted_mcp.rs` and `identity.rs` resolve and verify the caller against the Earth identity store; no IP or sticky-session trust | Replace instance on new revision/restart; app reconnects to Earth; schema init is idempotent; in-flight request fails/retries; rollback by revision traffic | `min-instances=0` + default request-based billing: no always-on CPU/process; scale to zero; CPU throttled outside requests | Free tier (official pricing page, request-based, per billing account): first 180,000 vCPU-s, 360,000 GiB-s, 2,000,000 requests per month. **Blocked today: project billing is disabled**, so Artifact Registry (and new Cloud Run deployments) cannot proceed without an owner enabling billing. Existing demo pulls from GHCR, so a GHCR image path is proven feasible for Cloud Run pulls. |
| **Cloudflare Worker facade** (existing infrastructure) | No: existing Worker is the D1 implementation, not the native runtime. A new facade Worker could proxy `/mcp` to a native origin | Existing worker hostname can remain the stable endpoint if a facade route is added | Facade must forward `Authorization` unchanged; origin still verifies bearer against Earth identity store | Facade is stateless; origin runtime still needs its own restart/recovery | Facade has no always-on process; origin idle behaviour depends on chosen host | Free plan 100k req/day, 10 ms CPU/req; changing production Worker/routes requires separate approval; per-request Worker→Earth calls are not applicable because the facade would proxy to Lighting, not Earth |
| **Fly.io** | Yes: same container + `fly.toml`; TLS on `*.fly.dev` or custom domain | `https://<app>.fly.dev` | Application-level Bearer auth unchanged | Machine restart/auto-stop; no local persistent state needed | `auto_stop_machines`/`min_machines_running=0` possible; cold start | New orgs: Free plan gives $1 one-time without card (7-day expiry) or $5/month usage with a card; PAYG has no cap; smallest always-on machine ≈ $2.19/30 days. Requires owner payment method and new platform/secrets. |
| Existing local Windows PC / tunnel | Technically yes | No stable public ingress; dependency on this workstation | App-level Bearer could work | Local process only; no independent host | Always-on process keeps a WebSocket to Earth (see C4 receipt) | No new spend, but not an independent reliable runtime; not recommended |

### Recommendation

**Google Cloud Run in `europe-west2` is the simplest technically suitable native runtime**:
it matches the single-port `/mcp` surface already implemented in `4b45bec3`, preserves
per-client bearer identity end-to-end, needs no host daemon or patch duty, scales to zero
(so the SDK's 5-second health-ping stream stops while idle), and can keep an existing
Worker endpoint as an optional facade later.

**Conditional blocker (owner-only):** Cloud Run/Artifact Registry deployment needs billing
enabled on `resolve-ai-agentic-2608151746` (or another project with billing and Run API
enabled). `billingEnabled=false` is verified above; enabling billing is a financial account
action and is not performed here. If the owner does not enable billing, **Fly.io with an
owner-provided payment method** is the smallest alternative; no deployment is attempted in
either case. No public native endpoint exists yet; do not point any plugin at a guessed URL.

## 4. Reproducible deploy and rollback runbook (placeholders only)

All commands are placeholders to be run only after owner approval. Never put the SurrealDB
password in shell history, repository files or Cloud Run plain env vars in a shared log;
prefer Secret Manager once enabled. No command below targets production D1.

### 4.1 Preconditions

1. Owner enables billing on the GCP project (or supplies an equivalent project) and enables
   the Secret Manager API if secrets are used; `gcloud config set project <project>`.
2. Pin the exact accepted commit: `REV=<accepted-sha>` (do not deploy a moving branch).
3. Confirm `LIGHTING_SURREAL_ENDPOINT=wss://<instance-id>.surrealdb.earth`,
   `LIGHTING_SURREAL_NAMESPACE=<qualification-namespace>`,
   `LIGHTING_SURREAL_DATABASE=<qualification-database>`,
   `LIGHTING_SURREAL_USERNAME=<database-user>` (database-auth user, role as approved) and
   `LIGHTING_SURREAL_AUTH_LEVEL=database`. Never use `main/main`.
4. Store the database password as a secret placeholder `<DB_PASSWORD_SECRET>` (Secret
   Manager binding below) or inject it only in the operator shell for local `doctor`.
5. Prepare an off-host encrypted export of the isolated database and verify restore before
   any change (C1–C3 evidence already proves export/restore hash parity).

### 4.2 Build and publish image

```powershell
$REV = "<accepted-sha>"
$IMAGE = "ghcr.io/<owner>/lantern-keeper-home001@sha256:<digest>"   # or Artifact Registry path once billing is enabled
git checkout $REV
docker build --platform linux/amd64 -f Dockerfile -t "lantern-keeper-home001:$REV" .
docker tag "lantern-keeper-home001:$REV" "$IMAGE"
docker push "$IMAGE"
```

The repository `Dockerfile` builds `lighting` in release mode and installs `ca-certificates`;
overriding its demo/storage defaults at deploy time is mandatory.

### 4.3 Deploy isolated qualification service

```powershell
gcloud run deploy lantern-keeper-home001 `
  --project "<project>" --region europe-west2 --platform managed `
  --image "$IMAGE" --port 8080 --allow-unauthenticated `
  --min-instances 0 --max-instances 2 `
  --cpu 1 --memory 512Mi --concurrency 20 --timeout 60 `
  --set-env-vars "WARDEN_PUBLIC_DEMO=0,LIGHTING_HOST=0.0.0.0,LIGHTING_PORT=8080,LIGHTING_ALLOW_NON_LOOPBACK_AUTH=1,LIGHTING_HOSTED_MCP_MOUNT=1,LIGHTING_AUTH_MODE=require,LIGHTING_STORAGE=remote-surreal,LIGHTING_SURREAL_ENDPOINT=wss://<instance-id>.surrealdb.earth,LIGHTING_SURREAL_NAMESPACE=<qualification-namespace>,LIGHTING_SURREAL_DATABASE=<qualification-database>,LIGHTING_SURREAL_USERNAME=<database-user>,LIGHTING_SURREAL_AUTH_LEVEL=database" `
  --set-secrets "LIGHTING_SURREAL_PASSWORD=<DB_PASSWORD_SECRET>:latest"
```

Notes:

- `--port 8080` must match `LIGHTING_PORT`; the service code reads `LIGHTING_PORT` and
  `LIGHTING_HOST` (Cloud Run's injected `PORT` alone is not enough).
- `--allow-unauthenticated` here only removes Google IAM gating from the *front door*; the
  application still enforces `LIGHTING_AUTH_MODE=require` and `/mcp` verifies the
  `Authorization: Bearer` credential against the Earth identity store. If the organisation
  requires Google IAM at the edge too, front it with an approved facade that injects its
  own verified identity header/token.
- `--min-instances 0` + request-based billing avoids an always-on process and its
  5-second SDK health-ping stream while idle; do not set `min-instances 1` without
  accepting that cost/usage profile (see C4 receipt).
- Health endpoints (`/health/live`, `/health/ready`) return no credentials. Create the
  qualification service first; do not modify the production Worker or D1.

### 4.4 Verification (isolated qualification only)

```powershell
$URL = "https://<service-url>.a.run.app"
Invoke-WebRequest "$URL/health/ready" -UseBasicParsing
# Unauthenticated /mcp must be refused (401 identity error):
curl.exe -s -o - -w "`n%{http_code}`n" -X POST "$URL/mcp" -H "Content-Type: application/json" -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"qualification","version":"0.1.0"}}}'
# With a separately approved qualification bearer credential (placeholder; never log it):
curl.exe -s -X POST "$URL/mcp" -H "Authorization: Bearer <QUALIFICATION_BEARER>" -H "Content-Type: application/json" -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"qualification","version":"0.1.0"}}}'
```

Expected: readiness OK; unauthenticated request rejected; authenticated `initialize`
returns `serverInfo.name = lantern-keeper-mcp`; `tools/list` returns the 9-tool ordinary
memory catalogue for a non-steward credential; grant/revoke effects are checked against
the Earth identity store. Actual ChatGPT client connection, plugin installation and
steward tool exercise remain Lucy's acceptance gate and are not claimed here.

### 4.5 Restart, recovery and rollback

- **Restart:** deploy a new revision or restart instances (`gcloud run services update
  lantern-keeper-home001 --region europe-west2 --update-env-vars ROTATE_NONCE=<n>` or a
  new image revision). Verify readiness and a fresh authenticated `/mcp` initialize;
  state is in Earth, not the instance.
- **Data recovery:** Earth has no native snapshots (Earth docs). Use the existing
  `lighting export <dir>` / encrypted off-host backup and `lighting restore <dir>` path
  against a clean target database; compare counts/hashes per the C1–C3 qualification
  receipt before serving traffic. Never restore the production D1 database here.
- **Application rollback:** before deploying, record the current revision
  (`gcloud run services describe … --format='value(status.latestReadyRevisionName)'`),
  then after a failed qualification deploy:
  `gcloud run services update-traffic lantern-keeper-home001 --region europe-west2 --to-revisions=<previous-revision>=100`
  and verify `/api/v1/version` reports the previous service version. Database migrations are
  additive; do not drop columns during rollback.
- **Endpoint cutover:** only after Lucy's qualification and owner approval. The existing
  production Worker endpoint/plugin identity stays unchanged until an approved switch; a
  facade Worker can later preserve the existing hostname by forwarding `Authorization`
  unchanged to the native origin.

## 5. Remaining blockers and non-claims

1. **Owner-only:** enable GCP billing on `resolve-ai-agentic-2608151746` (or supply another
   funded project) and enable Secret Manager if used. Without this, Cloud Run deployment and
   Artifact Registry pushes are blocked (`BILLING_DISABLED`). Alternative: owner card for
   Fly.io.
2. No verified public native Lighting endpoint exists yet; no endpoint is invented here.
3. Actual ChatGPT steward plugin creation/connection and final qualification belong to Lucy;
   CLI/unit evidence does not claim that gate passed.
4. Production D1 worker, data and MCP permissions were not touched.
