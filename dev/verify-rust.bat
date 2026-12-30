@echo off
setlocal
cd /d "%~dp0.." || exit /b 1
echo [FORMAT ONLY] GitHub Actions handles Rust compilation and tests.
call npm.cmd run rust:fmt:check
exit /b %errorlevel%
