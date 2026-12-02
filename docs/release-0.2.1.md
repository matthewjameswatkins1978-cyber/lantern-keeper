# Lantern Keeper 0.2.1 release candidate

## What changed

- Authenticated MCP tool calls that return Forbidden or NotFound now use HTTP 200 with a JSON-RPC tool result whose `isError` flag is true and whose text payload contains `message` and `typed`. Clients that used HTTP 403 or 404 for these outcomes must read the tool result.
- Authentication and protocol failures retain their transport statuses and typed JSON-RPC errors. The gateway continues to pass through the Worker response.
- Hosted recall keeps relevance score first and uses whole-token phrase matches as a ranking signal. Phrase matching checks overlapping occurrences on UTF-8 boundaries. An over-budget item no longer prevents later, smaller items from being packed.
- The deploy smoke checks the initialized server version against `lantern-mcp-core` in the candidate checkout and verifies typed refusals and a successful follow-up read.

## Local Worker proof

From `apps/lighting-worker`, run `worker-build --release`. Then run `node tests/lantern_worker_source_isolation.mjs` from the repository root with Miniflare and Wrangler available on Node's module path. The proof used Miniflare `4.20260515.0`, Wrangler `4.168.0` for SQL migration parsing, and `MINIFLARE_WORKERD_PATH` pointing at workerd `2026-11-23` to support the Worker's compatibility date. The test runs the built Worker against ephemeral D1, applies the repository migrations, and uses fictional read-only principals. It checks a successful owner read, byte-identical wrong-owner and never-seen MCP response bodies with HTTP 200 and typed NotFound, and a successful follow-up read.

## Rollback

1. Use Worker v15 (`a93b4f5c-7f68-4323-a135-f3fc8bc32901`) as the rollback baseline for this candidate. On 2 December 2026, Cloudflare deployment `cda5fd54-d3d6-4292-89f1-0bcd271efbf1` served v15 at 100%. Its version metadata lists the existing production D1 and all four credential bindings, including enrollment. The deployment record identifies Muse read-only scope for `main`, `lantern`, `nisaba` and `muse-personal`. Before rollout, confirm that the production schema stays compatible with v15 and retain read-only evidence that Primary and Muse can still use their intended scopes. Check those scopes again after any approved rollback. Exclude v12 because it lacks the enrollment binding.
2. With release-owner approval, roll back the Worker to the verified compatible UUID using `wrangler rollback <VERSION_ID> --config wrangler.jsonc` from `apps/lighting-worker`. Verify the selected version serves 100% of traffic and run the fallback version's applicable health and scoped smoke checks. Worker rollback leaves D1 data and schema in place. [Cloudflare rollback guidance](https://developers.cloudflare.com/workers/versions-and-deployments/rollbacks/)
3. To restore the intended state in Git, open a forward revert PR based on the current default branch using `git revert` for the release changes (use `-m 1` for a merge commit). Qualify that PR before merging or deploying it. The deploy smoke runs after deployment and its failure does not roll back traffic.
