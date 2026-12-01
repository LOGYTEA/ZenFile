# ZenFile per-user installer. No external tooling required (PowerShell 5.1+).
# Copies the dist tree, creates a Start Menu shortcut and registers an
# uninstall entry under HKCU. Run install.bat or: powershell -File install.ps1
param(
    [string]$Source = (Join-Path $PSScriptRoot "..\dist\ZenFile"),
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Programs\ZenFile"),
    [switch]$Uninstall,
    [switch]$NonInteractive,
    [switch]$NoShortcut,
    [switch]$NoRegistry
)

$ErrorActionPreference = "Stop"
$RegKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFile"
$StartMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$Lnk = Join-Path $StartMenu "ZenFile.lnk"

function Remove-Installation {
    if (Test-Path $Lnk) { Remove-Item $Lnk -Force }
    if (Test-Path $RegKey) { Remove-Item $RegKey -Recurse -Force }
    if (Test-Path $InstallDir) { Remove-Item $InstallDir -Recurse -Force }
    Write-Host "ZenFile removed."
}

if ($Uninstall) {
    Remove-Installation
    if (-not $NonInteractive) { Read-Host "Press Enter to close" }
    exit 0
}

$Source = (Resolve-Path $Source).Path
if (-not (Test-Path (Join-Path $Source "ZenFile.exe"))) {
    Write-Error "dist tree incomplete. Run: python tools\build_dist.py"
    exit 1
}

if (Test-Path $InstallDir) { Remove-Item $InstallDir -Recurse -Force }
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -Path (Join-Path $Source "*") -Destination $InstallDir -Recurse -Force

if (-not $NoShortcut) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($Lnk)
    $shortcut.TargetPath = Join-Path $InstallDir "ZenFile.exe"
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = Join-Path $InstallDir "zenfile.ico"
    $shortcut.Description = "ZenFile - bounded-memory file explorer"
    $shortcut.Save()
}

$uninstallScript = Join-Path $InstallDir "uninstall.ps1"
@"
param([switch]`$NonInteractive)
`$ErrorActionPreference = 'Stop'
`$RegKey = '$RegKey'
`$Lnk = '$Lnk'
`$InstallDir = '$InstallDir'
if (Test-Path `$Lnk) { Remove-Item `$Lnk -Force }
if (Test-Path `$RegKey) { Remove-Item `$RegKey -Recurse -Force }
if (Test-Path `$InstallDir) { Remove-Item `$InstallDir -Recurse -Force }
Write-Host 'ZenFile removed.'
"@ | Set-Content -Path $uninstallScript -Encoding ASCII

if (-not $NoRegistry) {
    New-Item -Path $RegKey -Force | Out-Null
    Set-ItemProperty -Path $RegKey -Name "DisplayName" -Value "ZenFile"
    Set-ItemProperty -Path $RegKey -Name "DisplayVersion" -Value "0.1.0"
    Set-ItemProperty -Path $RegKey -Name "Publisher" -Value "ZenFile"
    Set-ItemProperty -Path $RegKey -Name "InstallLocation" -Value $InstallDir
    Set-ItemProperty -Path $RegKey -Name "DisplayIcon" -Value (Join-Path $InstallDir "ZenFile.exe")
    Set-ItemProperty -Path $RegKey -Name "UninstallString" -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScript`""
    Set-ItemProperty -Path $RegKey -Name "NoModify" -Value 1 -Type DWord
    Set-ItemProperty -Path $RegKey -Name "NoRepair" -Value 1 -Type DWord
    Set-ItemProperty -Path $RegKey -Name "EstimatedSize" -Value ([int]((Get-ChildItem $InstallDir -Recurse -File | Measure-Object Length -Sum).Sum / 1024)) -Type DWord
}

Write-Host "Installed to: $InstallDir"
Write-Host "Shortcut:     $Lnk"
Write-Host ""
Write-Host "Component diagnostics:"
$diag = Join-Path $env:TEMP "zenfile-diagnose.txt"
Remove-Item $diag -ErrorAction SilentlyContinue
& (Join-Path $InstallDir "ZenFile.exe") --diagnose
Start-Sleep -Milliseconds 500
if (Test-Path $diag) {
    Get-Content $diag | ForEach-Object { Write-Host "  $_" }
} else {
    Write-Host "  (diagnostics file not produced - check zenfile_core.dll)"
}

if (-not $NonInteractive) { Read-Host "Press Enter to close" }
