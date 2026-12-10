<#
.SYNOPSIS
  Export Lantern Keeper D1 and verify a disposable SQLite restore.

.DESCRIPTION
  -UploadDrive creates a header-encrypted 7z copy, uploads it to the root
  of the gdrive rclone remote, downloads it, checks its SHA-256, and
  restores the recovered SQL into SQLite. Configure gdrive as a Google Drive
  rclone remote. This script pins it to the private backup folder and uploads
  a separately encrypted recovery manifest after the SQL restore succeeds.
  The Drive lane covers D1. The optional native-store file copy is local-only
  and is not verified by the SQLite restore.
  Load the recovery passphrase from owner-managed secret storage into
  LANTERN_BACKUP_PASSPHRASE in the calling process. 7-Zip receives it via
  standard input. Keep a recoverable copy separate from the archive.
  Run the same command before an upgrade or in a daily scheduled task
  under an identity with the required Drive, archive, and D1 access.

.EXAMPLE
  .\scripts\lantern-backup.ps1 -UploadDrive

.EXAMPLE
  .\scripts\lantern-backup.ps1 -ExistingExport 'F:\archive\d1-export.sql' -UploadDrive
#>
[CmdletBinding()]
param(
  [string]$ArchiveRoot = 'F:\Matthew Logic Archive\Lantern Keeper',
  [string]$WorkerDir = '',
  [string]$NativeDataDir = 'D:\Projects\lantern-keeper\.lighting-data',
  [string]$PassphraseEnv = 'LANTERN_BACKUP_PASSPHRASE',
  [string]$ExistingExport,
  [switch]$UploadDrive,
  [switch]$SkipRestoreVerify
)
$ErrorActionPreference = 'Stop'
$pass = [Environment]::GetEnvironmentVariable($PassphraseEnv)
if ($UploadDrive) {
  if ($SkipRestoreVerify) { throw 'Drive backups require restore verification' }
  if ([string]::IsNullOrWhiteSpace($pass)) { throw "Load the recovery passphrase into $PassphraseEnv before using -UploadDrive" }
  $remotes = & rclone listremotes
  if ($LASTEXITCODE -ne 0 -or $remotes -cnotcontains 'gdrive:') { throw 'The gdrive rclone remote is unavailable' }
  $driveOptions = @('--drive-root-folder-id', '1WwCwSSzci1hD7pGZzTzln0X8TDyDZ_Iw')
}
$stamp = (Get-Date -Format 'yyyy-MM-dd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 12)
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
  $json = & npx @args
  if ($LASTEXITCODE -ne 0) { throw 'Remote D1 count query failed' }
  $out = $json | ConvertFrom-Json
  return $out[0].results[0]
}

function Invoke-RestoreCheck([string]$SqlPath, [string]$Database, $Expected) {
  try {
    $sqlitePath = $SqlPath.Replace('\', '/')
    & sqlite3 -bail $Database ".read '$sqlitePath'"
    if ($LASTEXITCODE -ne 0) { throw 'SQLite restore import failed' }
    $integrity = & sqlite3 -bail $Database 'PRAGMA integrity_check;'
    if ($LASTEXITCODE -ne 0 -or $integrity -cne 'ok') { throw 'SQLite integrity check failed' }
    $actual = & sqlite3 -bail -json $Database $countQuery
    if ($LASTEXITCODE -ne 0 -or -not $actual) { throw 'SQLite restore count query failed' }
    $row = ($actual | ConvertFrom-Json)[0]
    if ($Expected) {
      foreach ($field in $Expected.PSObject.Properties.Name) {
        if ($row.$field -cne $Expected.$field) { throw "Restore mismatch on $field" }
      }
    }
    return $row
  }
  finally {
    if (Test-Path -LiteralPath $Database) { Remove-Item -LiteralPath $Database }
  }
}

if ([string]::IsNullOrEmpty($WorkerDir)) { $WorkerDir = Join-Path $PSScriptRoot '..\apps\lighting-worker' }
Push-Location $WorkerDir
try {
  # 1. Remote aggregate counts (read-only) captured BEFORE export.
  $countQuery = "SELECT (SELECT value FROM schema_meta WHERE key='schema_version') AS schema_version, (SELECT COUNT(*) FROM source) AS source, (SELECT COUNT(*) FROM episode) AS episode, (SELECT COUNT(*) FROM epistemic_claim) AS epistemic_claim, (SELECT COUNT(*) FROM belief) AS belief, (SELECT COUNT(*) FROM memory_item) AS memory_item, (SELECT COUNT(*) FROM belief_revision) AS belief_revision, (SELECT COUNT(*) FROM correction_idempotency) AS correction_idempotency, (SELECT COUNT(*) FROM mutation_receipt) AS mutation_receipt"
  $sqlPath = Join-Path $workDir 'd1-export.sql'
  $remote = $null
  if ($ExistingExport) {
    Copy-Item -LiteralPath $ExistingExport -Destination $sqlPath
  } else {
    $remote = Invoke-WranglerD1Json $null $countQuery
    if (-not $remote.schema_version) { throw 'Remote schema and counts are unavailable' }
    & npx wrangler@4.168.0 d1 export lantern-keeper --remote --output $sqlPath -y | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'D1 export failed' }
  }
  $manifest.remote_counts = $remote
  if (-not (Test-Path $sqlPath) -or (Get-Item $sqlPath).Length -eq 0) { throw 'D1 export produced no file' }
  $sqlHash = (Get-FileHash $sqlPath -Algorithm SHA256).Hash.ToLower()
  $manifest.export = [ordered]@{ file='d1-export.sql'; bytes=(Get-Item $sqlPath).Length; sha256=$sqlHash }
  Write-Host "export: bytes=$($manifest.export.bytes) sha256=$sqlHash"

  # 3. Optional native-store snapshot (file copy; absent is recorded, not fatal).
  $manifest.native_store = [ordered]@{ included=$false }
  if ($NativeDataDir -and -not $UploadDrive -and -not $ExistingExport -and (Test-Path $NativeDataDir)) {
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
    $restored = Invoke-RestoreCheck $sqlPath (Join-Path $workDir 'restore-verify.sqlite') $remote
    $manifest.restore_verify = [ordered]@{ ok=$true; counts=$restored }
    Write-Host "Local restore verified against SQLite integrity and schema $($restored.schema_version)"
  }

  if (-not [string]::IsNullOrEmpty($pass)) {
    $encPath = Join-Path $workDir "lantern-backup-$stamp.7z"
    $pass | & 7z a -t7z -mhe=on -p $encPath $sqlPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw '7z encryption failed' }
    $pass | & 7z t $encPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw '7z decrypt test failed' }
    $encHash = (Get-FileHash $encPath -Algorithm SHA256).Hash.ToLower()
    $manifest.encrypted_copy = [ordered]@{ file=(Split-Path $encPath -Leaf); bytes=(Get-Item $encPath).Length; sha256=$encHash; cipher='7z AES-256 header-encrypted'; decrypt_test='PASS' }
    Write-Host "encrypted copy: bytes=$($manifest.encrypted_copy.bytes) sha256=$encHash decrypt-test PASS"
  }

  if ($UploadDrive) {
    $remotePath = "gdrive:lantern-backup-$stamp.7z"
    & rclone copyto @driveOptions --immutable $encPath $remotePath
    if ($LASTEXITCODE -ne 0) { throw 'rclone upload failed' }
    $dlPath = Join-Path $workDir 'drive-readback.7z'
    $restoreDir = Join-Path $workDir 'drive-restore'
    New-Item -ItemType Directory -Path $restoreDir | Out-Null
    $recoveredSql = Join-Path $restoreDir 'd1-export.sql'
    try {
      & rclone copyto @driveOptions $remotePath $dlPath
      if ($LASTEXITCODE -ne 0) { throw 'rclone download failed' }
      $dlHash = (Get-FileHash $dlPath -Algorithm SHA256).Hash.ToLower()
      if ($dlHash -ne $encHash) { throw 'Drive encrypted archive SHA-256 mismatch' }
      $pass | & 7z e $dlPath "-o$restoreDir" d1-export.sql | Out-Null
      if ($LASTEXITCODE -ne 0) { throw 'Drive archive decryption failed' }
      if ((Get-FileHash $recoveredSql -Algorithm SHA256).Hash.ToLower() -ne $sqlHash) {
        throw 'Recovered SQL SHA-256 mismatch'
      }
      $cloudRestore = Invoke-RestoreCheck $recoveredSql (Join-Path $workDir 'restore-verify.sqlite') $restored
      $manifest.drive_upload = [ordered]@{
        ok=$true; remote=$remotePath; readback_sha256=$dlHash; restored_counts=$cloudRestore
      }
    }
    finally {
      foreach ($tempPath in $recoveredSql, $dlPath, $restoreDir) {
        if (Test-Path -LiteralPath $tempPath) { Remove-Item -LiteralPath $tempPath }
      }
    }
    Write-Host "drive upload: PASS readback sha256=$dlHash decrypt PASS"
  }
}
finally { Pop-Location }

$manifestPath = Join-Path $workDir 'manifest.json'
if ($UploadDrive) { $manifest.drive_upload.recovery_manifest = "gdrive:lantern-backup-$stamp.manifest.7z" }
($manifest | ConvertTo-Json -Depth 6) | Out-File $manifestPath -Encoding utf8
$mh = (Get-FileHash $manifestPath -Algorithm SHA256).Hash.ToLower()
"$mh  manifest.json" | Out-File "$manifestPath.sha256" -Encoding ascii
Write-Host "manifest: $manifestPath sha256=$mh"
if ($UploadDrive) {
  $sealedManifest = Join-Path $workDir "lantern-backup-$stamp.manifest.7z"
  $pass | & 7z a -t7z -mhe=on -p $sealedManifest $manifestPath | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'Recovery manifest encryption failed' }
  $pass | & 7z t $sealedManifest | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'Recovery manifest decrypt test failed' }
  $sealedHash = (Get-FileHash -LiteralPath $sealedManifest -Algorithm SHA256).Hash
  $manifestRemote = $manifest.drive_upload.recovery_manifest
  & rclone copyto @driveOptions --immutable $sealedManifest $manifestRemote
  if ($LASTEXITCODE -ne 0) { throw 'Recovery manifest upload failed' }
  $manifestReadback = Join-Path $workDir 'manifest-readback.7z'
  try {
    & rclone copyto @driveOptions $manifestRemote $manifestReadback
    if ($LASTEXITCODE -ne 0) { throw 'Recovery manifest download failed' }
    if ((Get-FileHash -LiteralPath $manifestReadback -Algorithm SHA256).Hash -cne $sealedHash) {
      throw 'Recovery manifest SHA-256 mismatch'
    }
  }
  finally {
    if (Test-Path -LiteralPath $manifestReadback) { Remove-Item -LiteralPath $manifestReadback }
  }
  Write-Host "drive recovery manifest: PASS readback sha256=$sealedHash"
}
Write-Host "BACKUP COMPLETE: $workDir"
