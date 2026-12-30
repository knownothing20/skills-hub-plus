@echo off
setlocal
set "APP_EXE=%~dp0..\dist-app\skills-hub.exe"
if not exist "%APP_EXE%" (
    echo Missing dist-app\skills-hub.exe. Install the GitHub Actions artifact. 1>&2
    exit /b 1
)
start "" "%APP_EXE%"
