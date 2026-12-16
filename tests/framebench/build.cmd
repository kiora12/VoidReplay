@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" exit /b 1
set "VSROOT="
for /f "usebackq delims=" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSROOT=%%I"
if not defined VSROOT exit /b 1
call "%VSROOT%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1
set "TEMP=%~dp0"
set "TMP=%~dp0"
cl.exe /nologo /std:c++20 /EHsc /MD /utf-8 /permissive- /W4 /O2 /Fo"%~dp0fixture.obj" /Fe"%~dp0fixture.exe" "%~dp0fixture.cpp" /link /SUBSYSTEM:WINDOWS /INCREMENTAL:NO
exit /b %errorlevel%
