#requires -Version 7
<#
.SYNOPSIS
  Install a staged hosted pairing registry as the LANTERN_MCP_CREDENTIALS
  secret of apps/lighting-worker (operator/staging step).

.DESCRIPTION
  Half of the delegated install path (docs/mcp.md, "Delegated install path"):

  1. fail-closed local pre-validation via `lighting pairing-verify` — the
     Worker's own loader decides validity, so an invalid registry is never
     installed over a live credential;
  2. non-interactive `wrangler secret put LANTERN_MCP_CREDENTIALS` with the
     registry text piped on stdin.

  The script never prints bearer material: the registry text goes straight
  to wrangler's stdin, and verification output is revision + digests only.

  Shell twin: scripts/install-pairing-registry.sh (same two steps).

.PARAMETER RegistryPath
  Path to the staged credentials registry JSON file (for example the file at
  SECRET_HATCH_LK_REGISTRY written by the Secret Hatch publish step).

.PARAMETER LightingCli
  Invocation of the `lighting` binary (default: `lighting` from PATH; build
  it with `cargo build --release -p lighting-cli`).

.PARAMETER WranglerCommand
  Wrangler invocation (default: `wrangler` from PATH, so operators can pin
  the CI-tested version, e.g. wrangler@4.168.0).

.EXAMPLE
  pwsh scripts/install-pairing-registry.ps1 -RegistryPath C:\stage\lk-registry.json

.EXAMPLE
  wrangler @4 pins are common in CI:
  pwsh scripts/install-pairing-registry.ps1 -RegistryPath ./lk-registry.json -WranglerCommand "npx wrangler@4.168.0"
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$RegistryPath,

    [string]$LightingCli = 'lighting',

    [string]$WranglerCommand = 'wrangler'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = Split-Path -Parent $PSScriptRoot
$workerDir = Join-Path $repoRoot 'apps/lighting-worker'
$workerConfig = Join-Path $workerDir 'wrangler.jsonc'

if (-not (Test-Path -LiteralPath $RegistryPath -PathType Leaf)) {
    throw "registry file not found: $RegistryPath"
}
if (-not (Test-Path -LiteralPath $workerConfig -PathType Leaf)) {
    throw "worker config not found: $workerConfig (expected at $workerDir)"
}

# Step 1: fail-closed pre-validation with the Worker's own loader.
Write-Host '==> pairing-verify (local, fail-closed: the Worker loader decides)'
& $LightingCli pairing-verify --registry $RegistryPath
if ($LASTEXITCODE -ne 0) {
    throw "pairing-verify refused the registry (exit $LASTEXITCODE); nothing was installed"
}

# Step 2: non-interactive secret put — registry text on stdin, never echoed.
Write-Host '==> wrangler secret put LANTERN_MCP_CREDENTIALS (stdin-fed)'
Push-Location $workerDir
try {
    Get-Content -LiteralPath $RegistryPath -Raw |
        & $WranglerCommand secret put LANTERN_MCP_CREDENTIALS --config wrangler.jsonc
    if ($LASTEXITCODE -ne 0) {
        throw "wrangler secret put failed (exit $LASTEXITCODE); registry NOT installed"
    }
}
finally {
    Pop-Location
}

Write-Host 'install complete: the next MCP request under an enrolled bearer reads the new registry (per-request, no cache)'
