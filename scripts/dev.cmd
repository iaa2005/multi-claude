@echo off
rem Runs `pnpm tauri dev` with the MSVC toolchain loaded.
rem
rem Without vcvars64, cc-rs cannot find cl.exe and Git's /usr/bin/link.exe
rem shadows the MSVC linker, so the Rust build fails with exit code 101.
call "%~dp0msvc-env.cmd"
if errorlevel 1 exit /b 1
cd /d "%~dp0.."
pnpm tauri dev %*
