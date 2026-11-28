@echo off
REM Build a standard setup package when a compiler is available, otherwise
REM fall back to the built-in per-user PowerShell installer.
setlocal
set "HERE=%~dp0"
set "NSIS=C:\Program Files (x86)\NSIS\makensis.exe"
set "INNO=C:\Program Files\Inno Setup 6\ISCC.exe"

if exist "%NSIS%" (
  echo NSIS found - building ZenFile-Setup.exe
  pushd "%HERE%"
  "%NSIS%" ZenFile.nsi
  popd
  goto :done
)

if exist "%INNO%" (
  echo Inno Setup found - building ZenFile-Setup.exe
  pushd "%HERE%"
  "%INNO%" ZenFile.iss
  popd
  goto :done
)

echo No NSIS/Inno Setup compiler found.
echo Using the zero-dependency per-user installer instead.
call "%HERE%install.bat" -NonInteractive

:done
echo.
echo Installer artefacts are in: %HERE%
exit /b %ERRORLEVEL%
