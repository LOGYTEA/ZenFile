$ErrorActionPreference = 'Stop'
# ---------------------------------------------------------------------------
# HARD RULE (user directive 2026-11-10; path corrected 2026-12-01):
#   The ONLY permitted shippable output is
#     D:\project\ZenFile\dist\ZenFile
#   (derived from the script's own location below, never hard-coded, so it
#   cannot drift from the tree actually being built)
#   The directory <workspace>\target MUST NEVER EXIST. Cargo intermediate
#   artefacts live OUTSIDE the workspace at the absolute path in
#   .cargo/config.toml (single source of truth - never hard-code a 2nd path).
# ---------------------------------------------------------------------------
# RUNTIME COMPATIBILITY SELF-CHECK (2026-11-12)
# This script must run on BOTH shells shipped with the Windows toolchain:
#   * Windows PowerShell 5.1 (powershell.exe, .NET Framework) - the default
#   * PowerShell 7           (pwsh.exe, .NET)
# It therefore contains NO PowerShell-7-only syntax or behaviour anywhere:
#   - no 3-positional-arg Join-Path / -AdditionalChildPath  (7.0+ only)
#   - no '??' / '?:' null-coalescing operators              (7.0+ only)
#   - no ForEach-Object -Parallel                           (7.0+ only)
#   - no Get-Content -AsByteStream                          (6.0+ only)
#   - no ConvertFrom-Json -AsHashtable                     (6.0+ only)
#   - no [System.IO.Path]::GetRelativePath()               (.NET Core only)
#   - no 'Set-Content -Encoding UTF8' BOM assumption (5.1 writes a BOM, 7 does
#     not), so every text file goes through Write-Utf8 below
# Multi-part paths are joined by Join-PathParts (chained two-arg Join-Path).
# If a required capability is missing the script stops HERE with a readable
# message instead of the opaque "A positional parameter cannot be found".
# ---------------------------------------------------------------------------
$script:PSVersionString = 'unknown'
if ($null -ne $PSVersionTable -and $null -ne $PSVersionTable.PSVersion) {
    $script:PSVersionString = $PSVersionTable.PSVersion.ToString()
}
$script:ShellEdition = 'Desktop'
if ($null -ne $PSVersionTable -and $PSVersionTable.ContainsKey('PSEdition')) {
    # NB: $PSEdition itself is a read-only automatic variable, so it is only read here.
    $script:ShellEdition = $PSVersionTable.PSEdition
}
if ($null -eq $PSVersionTable -or $null -eq $PSVersionTable.PSVersion -or $PSVersionTable.PSVersion -lt [version]'5.1') {
    throw ("rebuild_dist: unsupported PowerShell version '{0}'. 需要 PowerShell 5.1 或 7; 请用 PowerShell 7 (pwsh.exe) 重新运行, 或改用本脚本已兼容的 Windows PowerShell 5.1 路径。" -f $script:PSVersionString)
}

function Join-PathParts {
    # Same result as PowerShell 7's
    #   Join-Path -Path a -ChildPath b -AdditionalChildPath c,...
    # but valid on Windows PowerShell 5.1, which only accepts two arguments.
    param(
        [Parameter(Mandatory=$true, Position=0)][string]$Path,
        [Parameter(Position=1, ValueFromRemainingArguments=$true)][string[]]$ChildPath
    )
    $joined = $Path
    foreach ($part in @($ChildPath)) {
        if ($null -eq $part -or $part -eq '') { continue }
        $joined = Join-Path $joined $part
    }
    return $joined
}

function Write-Utf8 {
    # Deterministic text output on both shells: UTF-8 WITHOUT BOM, CRLF line
    # endings, exactly one trailing newline. 'Set-Content -Encoding UTF8' would
    # emit a 3-byte BOM on 5.1 and none on 7, so manifest.json / defaults.json
    # would differ between the two shells for no good reason.
    param(
        [Parameter(Mandatory=$true, Position=0)][string]$Path,
        [Parameter(Mandatory=$true, Position=1)][AllowEmptyString()][string]$Text
    )
    $normalized = (($Text -replace "`r`n", "`n") -replace "`n+$", '') -split "`n"
    $normalized = $normalized -join "`r`n"
    $encoder = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $normalized + "`r`n", $encoder)
}

$script:RequiredCapabilities = @(
    @{ Cmdlet = 'Join-Path';      Parameter = 'ChildPath' },
    @{ Cmdlet = 'Get-ChildItem';  Parameter = 'File' },
    @{ Cmdlet = 'ConvertTo-Json'; Parameter = 'Depth' },
    @{ Cmdlet = 'Copy-Item';      Parameter = 'Recurse' },
    @{ Cmdlet = 'Select-String';  Parameter = 'Pattern' }
)
foreach ($cap in $script:RequiredCapabilities) {
    $cmd = Get-Command -Name $cap.Cmdlet -CommandType Cmdlet -ErrorAction SilentlyContinue
    if ($null -eq $cmd) {
        throw ("rebuild_dist: required cmdlet '{0}' is missing on PowerShell '{1}'. 缺失该能力; 请用 PowerShell 7 (pwsh.exe) 或改用本脚本已兼容的 Windows PowerShell 5.1 路径。" -f $cap.Cmdlet, $script:PSVersionString)
    }
    if (-not $cmd.Parameters.ContainsKey($cap.Parameter)) {
        throw ("rebuild_dist: cmdlet '{0}' has no -{1} parameter on PowerShell '{2}'. 缺失该能力; 请用 PowerShell 7 (pwsh.exe) 或改用本脚本已兼容的 Windows PowerShell 5.1 路径。" -f $cap.Cmdlet, $cap.Parameter, $script:PSVersionString)
    }
}
$script:JoinProbe = Join-PathParts ([System.IO.Path]::GetTempPath()) 'zenfile_probe' 'manifest.json'
if (-not [System.IO.Path]::IsPathRooted($script:JoinProbe) -or -not $script:JoinProbe.EndsWith('manifest.json')) {
    throw ("rebuild_dist: multi-part path join is broken on PowerShell '{0}' (probe returned '{1}'). 请用 PowerShell 7 (pwsh.exe) 或改用本脚本已兼容的 Windows PowerShell 5.1 路径。" -f $script:PSVersionString, $script:JoinProbe)
}
Write-Host ("rebuild_dist: PowerShell {0} ({1}) - 5.1/7 compatible path active (no -AdditionalChildPath, no PS7-only syntax)" -f $script:PSVersionString, $script:ShellEdition)

# 工作区根由脚本自身位置推导（本文件在 <workspace>/tools 下），发布目录再由
# 它派生。两者都不写死：曾经写死过 C: 桌面副本，产物写进了用户看不到的那份。
$ROOT = [System.IO.Path]::GetFullPath((Join-PathParts $PSScriptRoot '..'))
$DESIGNATED = [System.IO.Path]::GetFullPath((Join-PathParts $ROOT 'dist' 'ZenFile'))
$PROFILE = 'release'
if (Test-Path (Join-Path $ROOT 'target')) {
    throw "rebuild_dist: FORBIDDEN directory <workspace>\target exists -- delete it immediately; the ONLY build directory is $DESIGNATED"
}
$cfgLine = Select-String -Path (Join-PathParts $ROOT '.cargo' 'config.toml') -Pattern '^\s*target-dir\s*=\s*"([^"]+)"' | Select-Object -First 1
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
$DIST  = [System.IO.Path]::GetFullPath((Join-PathParts $ROOT 'dist' 'ZenFile'))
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
$ASSET_DIRS = @('fonts','fluent-color','fluent-mono','filetypes','themes','layout-preview')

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

if (-not (Test-Path (Join-PathParts $ROOT 'assets' 'filetypes'))) {
  Write-Host 'missing required icon assets: assets/filetypes'; exit 1
}

if (Test-Path $DIST) { Remove-Item $DIST -Recurse -Force }
New-Item -ItemType Directory -Path $DIST | Out-Null

foreach ($b in $BINARIES) { Copy-Item (Join-Path $BUILD $b) (Join-Path $DIST $b) }

foreach ($sub in $ASSET_DIRS) {
  $src = Join-PathParts $ROOT 'assets' $sub
  if (Test-Path $src) { Copy-Item $src (Join-PathParts $DIST 'assets' $sub) -Recurse -Force }
}

$ico = Join-PathParts $ROOT 'assets' 'zenfile.ico'
if (Test-Path $ico) { Copy-Item $ico (Join-Path $DIST 'zenfile.ico') }
$rgba = Join-PathParts $ROOT 'assets' 'zenfile_icon.rgba'
if (Test-Path $rgba) { Copy-Item $rgba (Join-PathParts $DIST 'assets' 'zenfile_icon.rgba') }

New-Item -ItemType Directory -Path (Join-Path $DIST 'config') | Out-Null
$DEFAULTS = @{
  shell = @{ dark=$true; navigation_pane=$true; preview_pane=$true; view_mode='Details'; sort='Name'; descending=$false }
  limits = @{ max_directory_entries=20000; icon_texture_budget_bytes=1572864; preview_budget_bytes=8388608; plugin_memory_quota_bytes=67108864; operation_concurrency=4; media_dll_idle_timeout_seconds=45; enumeration_batch_items=100; enumeration_batch_ms=16 }
  components = @{ shell='zenfile_shell.dll'; core='zenfile_core.dll'; media='zenfile_media.dll'; plugins='zenfile_plugins.dll' }
}
Write-Utf8 (Join-PathParts $DIST 'config' 'defaults.json') (ConvertTo-Json $DEFAULTS -Depth 10)

New-Item -ItemType Directory -Path (Join-Path $DIST 'licenses') | Out-Null
Write-Utf8 (Join-PathParts $DIST 'licenses' 'FONTS.txt') $FONT_NOTICE
Write-Utf8 (Join-PathParts $DIST 'licenses' 'THIRD-PARTY.txt') $THIRD_PARTY
$srcLicense = Join-PathParts $ROOT 'assets' 'fluent-color' 'LICENSE.txt'
if (Test-Path $srcLicense) { Copy-Item $srcLicense (Join-PathParts $DIST 'licenses' 'FLUENT-ICONS-LICENSE.txt') }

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
# The total is accumulated as Int64 by hand: 'Measure-Object -Property size'
# only reaches hashtable KEYS on PowerShell 6+ ("The property size cannot be
# found in the input for any objects" on 5.1), and summing manually keeps
# total_bytes a JSON integer rather than "13428317.0" (updaters parse it as an
# integer).
$total = [long]0
foreach ($entry in $files) { $total = $total + [long]$entry['size'] }
$manifest = @{
  product='ZenFile'; version='0.1.0'; profile=$PROFILE; entry='ZenFile.exe'
  components=$BINARIES[1..4]; files=$files; total_files=$files.Count; total_bytes=$total
}
Write-Utf8 (Join-PathParts $DIST 'manifest.json') (ConvertTo-Json $manifest -Depth 10)

Write-Host "dist ready: $DIST"
Write-Host ("  {0} files, {1:N2} MiB" -f $files.Count, ($total/1048576))
foreach ($b in $BINARIES) { Write-Host ("  {0,-24} {1:N2} MiB" -f $b, ((Get-Item (Join-Path $DIST $b)).Length/1048576)) }
