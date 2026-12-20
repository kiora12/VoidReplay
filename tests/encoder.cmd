@echo off
setlocal EnableExtensions DisableDelayedExpansion
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0encoder.ps1" -Interactive
set "Result=%ErrorLevel%"
echo.
pause
exit /b %Result%
