@echo off
REM ZenFile per-user installer (no external tools required).
REM Usage: install.bat [-NonInteractive] [-Uninstall] [-InstallDir PATH]
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
exit /b %ERRORLEVEL%
