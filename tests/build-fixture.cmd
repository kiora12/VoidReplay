@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "OUT=%~f1"
if not defined OUT set "OUT=%~dp0..\build"
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
    echo Visual Studio Installer with vswhere.exe is required. 1>&2
    exit /b 1
)
set "VSROOT="
for /f "usebackq delims=" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSROOT=%%I"
if not defined VSROOT (
    echo MSVC Build Tools for x64 were not found. 1>&2
    exit /b 1
)
call "%VSROOT%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1
if not exist "%OUT%\." mkdir "%OUT%"
if not exist "%OUT%\." exit /b 1
set "TMP=%OUT%"
set "TEMP=%OUT%"
cl.exe /nologo /std:c++20 /EHsc /MD /utf-8 /permissive- /W4 /O2 /Fo"%OUT%\fixture.obj" /Fe"%OUT%\fixture.exe" "%~dp0fixture.cpp" /link /SUBSYSTEM:WINDOWS /INCREMENTAL:NO
exit /b %errorlevel%
