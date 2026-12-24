@echo off
rem Runs cargo with the MSVC toolchain on PATH.
rem
rem Git Bash puts GNU coreutils ahead of MSVC in PATH, so plain `cargo check`
rem links with /usr/bin/link (the hardlink tool) and fails with
rem "link: extra operand". This wrapper loads vcvars64 first so link.exe
rem resolves to the real MSVC linker.
call "%~dp0msvc-env.cmd"
if errorlevel 1 exit /b 1
cd /d "%~dp0..\src-tauri"
cargo %*
