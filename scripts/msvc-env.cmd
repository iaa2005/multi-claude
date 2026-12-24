@echo off
rem Loads the MSVC toolchain (vcvars64) into the calling script's environment.
rem Usage: call "%~dp0msvc-env.cmd"
rem
rem vswhere ships with the Visual Studio Installer at a fixed path and finds
rem any edition, Build Tools included, on any drive. No setlocal here: the
rem caller needs the variables.
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VCVARS="
if not exist "%VSWHERE%" goto notfound
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find VC\Auxiliary\Build\vcvars64.bat`) do set "VCVARS=%%i"
if not defined VCVARS goto notfound
call "%VCVARS%" >nul 2>&1
if errorlevel 1 (
  echo [msvc-env] "%VCVARS%" failed to load 1>&2
  exit /b 1
)
exit /b 0

:notfound
echo [msvc-env] Visual Studio with the C++ build tools was not found 1>&2
exit /b 1
