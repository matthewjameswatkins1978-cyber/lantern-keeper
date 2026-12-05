#!/usr/bin/env bash
# Install a staged hosted pairing registry as the LANTERN_MCP_CREDENTIALS
# secret of apps/lighting-worker (operator/staging step).
#
# Half of the delegated install path (docs/mcp.md, "Delegated install path"):
#
#  1. fail-closed local pre-validation via `lighting pairing-verify` — the
#     Worker's own loader decides validity, so an invalid registry is never
#     installed over a live credential;
#  2. non-interactive `wrangler secret put LANTERN_MCP_CREDENTIALS` with the
#     registry text piped on stdin.
#
# The script never prints bearer material: the registry text goes straight
# to wrangler's stdin, and verification output is revision + digests only.
# Shell twin: scripts/install-pairing-registry.ps1 (same two steps).
#
# Usage:
#   LIGHTING_CLI=lighting WRANGLER=wrangler \
#     ./scripts/install-pairing-registry.sh ./lk-registry.json
#
# Pin the CI-tested wrangler by exporting WRANGLER="npx wrangler@4.168.0".

set -euo pipefail

registry_path="${1:-}"
lighting_cli="${LIGHTING_CLI:-lighting}"
wrangler_command="${WRANGLER:-wrangler}"

if [ -z "$registry_path" ]; then
    echo "usage: $0 <registry.json>   (staged pairing registry file)" >&2
    exit 2
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
worker_dir="$script_dir/../apps/lighting-worker"
worker_config="$worker_dir/wrangler.jsonc"

if [ ! -f "$registry_path" ]; then
    echo "registry file not found: $registry_path" >&2
    exit 2
fi
if [ ! -f "$worker_config" ]; then
    echo "worker config not found: $worker_config" >&2
    exit 2
fi

# Step 1: fail-closed pre-validation with the Worker's own loader.
echo '==> pairing-verify (local, fail-closed: the Worker loader decides)'
"$lighting_cli" pairing-verify --registry "$registry_path"

# Step 2: non-interactive secret put — registry text on stdin, never echoed.
echo '==> wrangler secret put LANTERN_MCP_CREDENTIALS (stdin-fed)'
(
    cd "$worker_dir"
    "$wrangler_command" secret put LANTERN_MCP_CREDENTIALS \
        --config wrangler.jsonc <"$registry_path"
)

echo 'install complete: the next MCP request under an enrolled bearer reads the new registry (per-request, no cache)'
