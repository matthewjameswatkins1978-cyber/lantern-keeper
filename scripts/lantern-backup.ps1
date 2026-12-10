<#
.SYNOPSIS
  Lantern Keeper dated backup: consistent D1 export + optional native-store
  snapshot, compressed archive, manifest (SHA256/schema/counts), verified
  local restore, optional AES-256 encrypted copy for the owner's private
  Google Drive folder "Lantern Keeper Backups" (existing folder id
  1WwCwSSzci1hD7pGZzTzln0X8TDyDZ_Iw).

.DESCRIPTION
  One script, no daemon. Run it daily and before every upgrade, e.g.:

    $env:LANTERN_BACKUP_PASSPHRASE = '<owner recovery passphrase>'
    powershell -File scripts\lantern-backup.ps1 -UploadDrive

  Daily scheduling (suggested, not created by this script): register a
  Windows Scheduled Task running this script once per day; pre-upgrade
  backups are the same command run manually before any deploy. This script
  never deletes anything and never uploads plaintext off-device.

  Recovery key: the passphrase comes from the LANTERN_BACKUP_PASSPHRASE
  Use an alphanumeric passphrase: base64-style passphrases containing
  + / = are mangled by the 7z.cmd shim on some hosts (proven tonight:
  decrypt roundtrip silently extracted nothing). Alphanumeric roundtrip
  hash-matched exactly.
  environment variable only. It is never written to disk, the manifest, or
  logs by this script. Keep it recoverable under owner authority separately
  (e.g. owner's password manager); without it the encrypted copy cannot be
  restored. The local F-archive copy is the primary recovery path tonight.

  Off-device upload requires an rclone remote named `gdrive` configured by
  the owner (one-time interactive OAuth: `rclone config`). If it is absent,
  -UploadDrive exits 2 with that precise missing capability instead of
  pretending to upload. No new cloud infrastructure is created here.

  Restore verification imports the exported SQL into a disposable local
  sqlite database (via sqlite3 CLI; wrangler-local --file hits
  SQLITE_TOOBIG on large exports) and compares aggregate counts and
  schema_version against the remote counts captured in the same run.
#>
[CmdletBinding()]
param(
  [string]$ArchiveRoot = 'F:\Matthew Logic Archive\Lantern Keeper',
  [string]$WorkerDir = '',
  [string]$NativeDataDir = 'D:\Projects\lantern-keeper\.lighting-data',
  [string]$PassphraseEnv = 'LANTERN_BACKUP_PASSPHRASE',
  [string]$DriveRemotePath = 'gdrive:Lantern Keeper Backups',
  [switch]$UploadDrive,
  [switch]$SkipRestoreVerify
)
$ErrorActionPreference = 'Stop'
$stamp = Get-Date -Format 'yyyy-MM-dd-HHmmss'
$dateDir = Join-Path $ArchiveRoot (Get-Date -Format 'yyyy-MM-dd')
$workDir = Join-Path $dateDir "backup-$stamp"
New-Item -ItemType Directory -Force $workDir | Out-Null
$manifest = [ordered]@{
  created_at   = (Get-Date).ToUniversalTime().ToString('o')
  script       = 'scripts/lantern-backup.ps1'
  git_head     = (& git -C $PSScriptRoot rev-parse HEAD 2>$null)
  destinations = [ordered]@{ local_archive = $workDir }
}

function Invoke-WranglerD1Json([string]$PersistTo, [string]$Command) {
  $args = @('wrangler@4.168.0','d1','execute','lantern-keeper','--json','--command',$Command)
  if ($PersistTo) { $args += @('--local','--persist-to',$PersistTo) } else { $args += @('--remote') }
  $out = & npx @args 2>$null | ConvertFrom-Json
  return $out[0].results[0]
}

if ([string]::IsNullOrEmpty($WorkerDir)) { $WorkerDir = Join-Path $PSScriptRoot '..\apps\lighting-worker' }
Push-Location $WorkerDir
try {
  # 1. Remote aggregate counts (read-only) captured BEFORE export.
  $countQuery = "SELECT (SELECT value FROM schema_meta WHERE key='schema_version') AS schema_version, (SELECT COUNT(*) FROM source) AS source, (SELECT COUNT(*) FROM episode) AS episode, (SELECT COUNT(*) FROM epistemic_claim) AS epistemic_claim, (SELECT COUNT(*) FROM belief) AS belief, (SELECT COUNT(*) FROM memory_item) AS memory_item, (SELECT COUNT(*) FROM belief_revision) AS belief_revision, (SELECT COUNT(*) FROM correction_idempotency) AS correction_idempotency, (SELECT COUNT(*) FROM mutation_receipt) AS mutation_receipt"
  $remote = Invoke-WranglerD1Json $null $countQuery
  $manifest.remote_counts = $remote
  Write-Host "remote counts: schema=$($remote.schema_version) source=$($remote.source) beliefs=$($remote.belief) memory_items=$($remote.memory_item)"

  # 2. Consistent remote export (read-only) into the dated archive folder.
  $sqlPath = Join-Path $workDir 'd1-export.sql'
  & npx wrangler@4.168.0 d1 export lantern-keeper --remote --output $sqlPath -y | Out-Null
  if (-not (Test-Path $sqlPath) -or (Get-Item $sqlPath).Length -eq 0) { throw 'D1 export produced no file' }
  $sqlHash = (Get-FileHash $sqlPath -Algorithm SHA256).Hash.ToLower()
  $manifest.export = [ordered]@{ file='d1-export.sql'; bytes=(Get-Item $sqlPath).Length; sha256=$sqlHash }
  Write-Host "export: bytes=$($manifest.export.bytes) sha256=$sqlHash"

  # 3. Optional native-store snapshot (file copy; absent is recorded, not fatal).
  $manifest.native_store = [ordered]@{ included=$false }
  if (Test-Path $NativeDataDir) {
    $nativeDest = Join-Path $workDir 'native-lighting-data'
    # LOCK excluded: the live SurrealKV lock file cannot (and must not) be copied.
    & robocopy $NativeDataDir $nativeDest /E /XF LOCK /R:1 /W:1 /NFL /NDL | Out-Null
    if ($LASTEXITCODE -gt 7) { throw "native store snapshot failed (robocopy exit $LASTEXITCODE)" }
    $manifest.native_store.included = $true
    $manifest.native_store.consistency = 'live file copy excluding LOCK; NOT a proven consistent snapshot (no quiesce)'
    $manifest.native_store.source = $NativeDataDir
    Write-Host "native store snapshot copied from $NativeDataDir"
  }

  # 4. Compressed local archive + hash sidecar (existing F-archive pattern).
  $zipPath = Join-Path $workDir "lantern-backup-$stamp.zip"
  $archiveItems = @($sqlPath)
  if ($manifest.native_store.included) { $archiveItems += (Join-Path $workDir 'native-lighting-data') }
  Compress-Archive -Path $archiveItems -DestinationPath $zipPath -CompressionLevel Optimal
  $zipHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower()
  "$zipHash  $(Split-Path $zipPath -Leaf)" | Out-File "$zipPath.sha256" -Encoding ascii
  $manifest.archive = [ordered]@{ file=(Split-Path $zipPath -Leaf); bytes=(Get-Item $zipPath).Length; sha256=$zipHash }
  Write-Host "archive: bytes=$($manifest.archive.bytes) sha256=$zipHash"

  # 5. Disposable restore verification: import via sqlite3 CLI, compare counts.
  if (-not $SkipRestoreVerify) {
    $tmpDb = Join-Path $workDir 'restore-verify.sqlite'
    $sqlForSqlite = $sqlPath -replace '\\','/'
    & sqlite3 $tmpDb ".read '$sqlForSqlite'"
    if ($LASTEXITCODE -ne 0) { throw 'sqlite restore import failed' }
    foreach ($t in 'source','episode','epistemic_claim','belief','memory_item','belief_revision','correction_idempotency','mutation_receipt') {
      $c = (& sqlite3 $tmpDb "SELECT COUNT(*) FROM $t").Trim()
      if ([int]$c -ne [int]$remote.$t) { throw "restore reconcile mismatch on $t`: restored=$c remote=$($remote.$t)" }
    }
    $v = (& sqlite3 $tmpDb "SELECT value FROM schema_meta WHERE key='schema_version'").Trim()
    if ($v -ne $remote.schema_version) { throw "restore schema mismatch: $v vs $($remote.schema_version)" }
    $manifest.restore_verify = [ordered]@{ ok=$true; schema_version=$v; note='sqlite3 CLI import into disposable db; counts+schema match remote' }
    Write-Host "restore verify: PASS (counts + schema $($remote.schema_version) match)"
    Remove-Item $tmpDb -Force
  }

  # 6. Optional encrypted off-device copy (7z AES-256, header encrypted).
  $pass = [Environment]::GetEnvironmentVariable($PassphraseEnv)
  if ($UploadDrive -and [string]::IsNullOrEmpty($pass)) {
    throw "missing capability: -UploadDrive needs $PassphraseEnv set (owner recovery passphrase, env only)"
  }
  if (-not [string]::IsNullOrEmpty($pass)) {
    $encPath = Join-Path $workDir "lantern-backup-$stamp.7z"
    & 7z a -t7z -mhe=on -p$pass $encPath $sqlPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw '7z encryption failed' }
    & 7z t -p$pass $encPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw '7z decrypt test failed' }
    $encHash = (Get-FileHash $encPath -Algorithm SHA256).Hash.ToLower()
    $manifest.encrypted_copy = [ordered]@{ file=(Split-Path $encPath -Leaf); bytes=(Get-Item $encPath).Length; sha256=$encHash; cipher='7z AES-256 header-encrypted'; decrypt_test='PASS' }
    Write-Host "encrypted copy: bytes=$($manifest.encrypted_copy.bytes) sha256=$encHash decrypt-test PASS"
  }

  if ($UploadDrive) {
    $remotes = (& rclone listremotes 2>$null) -join "`n"
    if ($remotes -notmatch 'gdrive:') {
      Write-Host 'MISSING CAPABILITY: no rclone remote named gdrive configured.'
      Write-Host 'Owner one-time setup: rclone config (Google Drive OAuth), remote name exactly gdrive,'
      Write-Host 'rooted at the existing private folder "Lantern Keeper Backups" (id 1WwCwSSzci1hD7pGZzTzln0X8TDyDZ_Iw).'
      $manifest.drive_upload = [ordered]@{ attempted=$true; ok=$false; blocker='rclone remote gdrive not configured (owner OAuth setup required)' }
      ($manifest | ConvertTo-Json -Depth 6) | Out-File (Join-Path $workDir 'manifest.json') -Encoding utf8
      exit 2
    }
    $remotePath = $DriveRemotePath + "/lantern-backup-$stamp.7z"
    & rclone copyto $encPath $remotePath
    if ($LASTEXITCODE -ne 0) { throw 'rclone upload failed' }
    $dlPath = Join-Path $workDir 'drive-readback.7z'
    & rclone copyto $remotePath $dlPath
    $dlHash = (Get-FileHash $dlPath -Algorithm SHA256).Hash.ToLower()
    if ($dlHash -ne $encHash) { throw "drive readback hash mismatch: $dlHash vs $encHash" }
    & 7z t -p$pass $dlPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'drive readback decrypt test failed' }
    $manifest.drive_upload = [ordered]@{ attempted=$true; ok=$true; remote=$remotePath; readback_sha256=$dlHash; decrypt_test='PASS' }
    Remove-Item $dlPath -Force
    Write-Host "drive upload: PASS readback sha256=$dlHash decrypt PASS"
  }
}
finally { Pop-Location }

$manifestPath = Join-Path $workDir 'manifest.json'
($manifest | ConvertTo-Json -Depth 6) | Out-File $manifestPath -Encoding utf8
$mh = (Get-FileHash $manifestPath -Algorithm SHA256).Hash.ToLower()
"$mh  manifest.json" | Out-File "$manifestPath.sha256" -Encoding ascii
Write-Host "manifest: $manifestPath sha256=$mh"
Write-Host "BACKUP COMPLETE: $workDir"
