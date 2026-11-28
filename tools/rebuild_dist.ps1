$ErrorActionPreference = 'Stop'
# ---------------------------------------------------------------------------
# HARD RULE (user directive 2026-11-10, reasserted 2026-11-12):
#   The ONLY permitted shippable output is
#     C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile
#   The directory <workspace>\target MUST NEVER EXIST. Cargo intermediate
#   artefacts live OUTSIDE the workspace at the absolute path in
#   .cargo/config.toml (single source of truth - never hard-code a 2nd path).
# ---------------------------------------------------------------------------
$DESIGNATED = [System.IO.Path]::GetFullPath('C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile')
$ROOT  = 'C:/Users/Administrator/Desktop/project/ZenFile'
$PROFILE = 'release'
if (Test-Path (Join-Path $ROOT 'target')) {
    throw "rebuild_dist: FORBIDDEN directory <workspace>\target exists -- delete it immediately; the ONLY build directory is $DESIGNATED"
}
$cfgLine = Select-String -Path (Join-Path $ROOT '.cargo' 'config.toml') -Pattern '^\s*target-dir\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $cfgLine) { throw "rebuild_dist: no absolute target-dir in .cargo/config.toml" }
$targetDir = $cfgLine.Matches[0].Groups[1].Value
if (-not [System.IO.Path]::IsPathRooted($targetDir)) {
    throw "rebuild_dist: target-dir must be an ABSOLUTE path (no relative target/)"
}
$targetFull = [System.IO.Path]::GetFullPath($targetDir)
$rootFull   = [System.IO.Path]::GetFullPath($ROOT)
if ($targetFull.StartsWith($rootFull, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "rebuild_dist: target-dir points INSIDE the workspace -- forbidden"
}
$BUILD = Join-Path $targetFull $PROFILE
$DIST  = [System.IO.Path]::GetFullPath((Join-Path $ROOT 'dist' 'ZenFile'))
if ($DIST -ne $DESIGNATED) {
    throw "rebuild_dist: FORBIDDEN output '$DIST'; only '$DESIGNATED' is allowed"
}
$ROOT_BUILD_FILES = @('ZenFile.exe','zenfile_shell.dll','zenfile_core.dll','zenfile_media.dll','zenfile_plugins.dll','manifest.json')
foreach ($n in $ROOT_BUILD_FILES) {
    if (Test-Path (Join-Path $ROOT $n)) {
        throw "rebuild_dist: FORBIDDEN build artefact at workspace root: $n -- delete it; the only build directory is $DESIGNATED"
    }
}
$BINARIES = @('ZenFile.exe','zenfile_shell.dll','zenfile_core.dll','zenfile_media.dll','zenfile_plugins.dll')
$ASSET_DIRS = @('fonts','fluent-color','fluent-mono','themes','layout-preview')

$FONT_NOTICE = @"
Font resources in assets/fonts are generated LOCALLY from the Microsoft
fonts installed on this machine by tools/build_fonts.py (GB2312 + UI subset).

They are a build artefact for this installation only. Microsoft font files and
derivative subsets are NOT redistributable. Do not include assets/fonts in a
public installer or third-party distribution. If the directory is absent,
ZenFile loads the licensed system fonts directly at startup (larger resident
size, identical behaviour).
"@

$THIRD_PARTY = @"
ZenFile third-party components
==============================

Fluent UI System Icons (Color variant) - MIT
  Copyright (c) 2020 Microsoft Corporation
  Full text: licenses/FLUENT-ICONS-LICENSE.txt
  Source:    https://github.com/microsoft/fluentui-system-icons

Rust crates used by this build are listed in Cargo.lock. Their licenses are
MIT / Apache-2.0 / Zlib / OFL as declared by each crate. This distribution
contains no statically embedded font data from those crates.
"@

foreach ($b in $BINARIES) {
  if (-not (Test-Path (Join-Path $BUILD $b))) { Write-Host "missing build artefact: $b"; Write-Host "run: cargo build --workspace --release"; exit 1 }
}

if (Test-Path $DIST) { Remove-Item $DIST -Recurse -Force }
New-Item -ItemType Directory -Path $DIST | Out-Null

foreach ($b in $BINARIES) { Copy-Item (Join-Path $BUILD $b) (Join-Path $DIST $b) }

foreach ($sub in $ASSET_DIRS) {
  $src = Join-Path $ROOT 'assets' $sub
  if (Test-Path $src) { Copy-Item $src (Join-Path $DIST 'assets' $sub) -Recurse -Force }
}

$ico = Join-Path $ROOT 'assets' 'zenfile.ico'
if (Test-Path $ico) { Copy-Item $ico (Join-Path $DIST 'zenfile.ico') }
$rgba = Join-Path $ROOT 'assets' 'zenfile_icon.rgba'
if (Test-Path $rgba) { Copy-Item $rgba (Join-Path $DIST 'assets' 'zenfile_icon.rgba') }

New-Item -ItemType Directory -Path (Join-Path $DIST 'config') | Out-Null
$DEFAULTS = @{
  shell = @{ dark=$true; navigation_pane=$true; preview_pane=$true; view_mode='Details'; sort='Name'; descending=$false }
  limits = @{ max_directory_entries=20000; icon_texture_budget_bytes=1572864; preview_budget_bytes=8388608; plugin_memory_quota_bytes=67108864; operation_concurrency=4; media_dll_idle_timeout_seconds=45; enumeration_batch_items=100; enumeration_batch_ms=16 }
  components = @{ shell='zenfile_shell.dll'; core='zenfile_core.dll'; media='zenfile_media.dll'; plugins='zenfile_plugins.dll' }
}
Set-Content -Encoding UTF8 (Join-Path $DIST 'config' 'defaults.json') (ConvertTo-Json $DEFAULTS -Depth 10)

New-Item -ItemType Directory -Path (Join-Path $DIST 'licenses') | Out-Null
Set-Content -Encoding UTF8 (Join-Path $DIST 'licenses' 'FONTS.txt') $FONT_NOTICE
Set-Content -Encoding UTF8 (Join-Path $DIST 'licenses' 'THIRD-PARTY.txt') $THIRD_PARTY
$srcLicense = Join-Path $ROOT 'assets' 'fluent-color' 'LICENSE.txt'
if (Test-Path $srcLicense) { Copy-Item $srcLicense (Join-Path $DIST 'licenses' 'FLUENT-ICONS-LICENSE.txt') }

function Get-Sha256($p) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  $bytes = [System.IO.File]::ReadAllBytes($p)
  $h = $sha.ComputeHash($bytes)
  $sb = New-Object System.Text.StringBuilder
  foreach ($x in $h) { [void]$sb.Append($x.ToString('x2')) }
  return $sb.ToString()
}

$files = @()
foreach ($f in (Get-ChildItem $DIST -Recurse -File | Sort-Object FullName)) {
  $rel = $f.FullName.Substring($DIST.Length + 1).Replace('\','/')
  $files += @{ path=$rel; size=$f.Length; sha256=(Get-Sha256 $f.FullName) }
}
# Measure-Object returns a Double; cast so total_bytes serialises as a JSON
# integer rather than "13428317.0" (updaters parse it as an integer).
$total = [long](($files | Measure-Object -Property size -Sum).Sum)
$manifest = @{
  product='ZenFile'; version='0.1.0'; profile=$PROFILE; entry='ZenFile.exe'
  components=$BINARIES[1..4]; files=$files; total_files=$files.Count; total_bytes=$total
}
Set-Content -Encoding UTF8 (Join-Path $DIST 'manifest.json') (ConvertTo-Json $manifest -Depth 10)

Write-Host "dist ready: $DIST"
Write-Host ("  {0} files, {1:N2} MiB" -f $files.Count, ($total/1048576))
foreach ($b in $BINARIES) { Write-Host ("  {0,-24} {1:N2} MiB" -f $b, ((Get-Item (Join-Path $DIST $b)).Length/1048576)) }
