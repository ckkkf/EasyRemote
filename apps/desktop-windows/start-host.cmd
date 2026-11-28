@echo off
rem Starts the EasyRemote host daemon on Windows.
rem
rem The daemon needs a JSON config with the account it should enrol with. On the
rem first run this script writes a template to %APPDATA%\EasyRemote\host.json
rem and opens it in Notepad so the user can fill in email/password.
rem
rem Usage: start-host.cmd [config-path]

setlocal enabledelayedexpansion
set "BIN=%~dp0bin\er-hostd.exe"
set "CFG=%~1"
if "%CFG%"=="" set "CFG=%APPDATA%\EasyRemote\host.json"

if not exist "%BIN%" (
  echo er-hostd.exe not found at "%BIN%"
  echo Build it with:  cargo build --release -p er-hostd  and copy it into bin\
  exit /b 1
)

if not exist "%CFG%" (
  if not exist "%APPDATA%\EasyRemote" mkdir "%APPDATA%\EasyRemote"
  > "%CFG%" echo {
  >> "%CFG%" echo   "server_url": "http://127.0.0.1:8787",
  >> "%CFG%" echo   "email": "",
  >> "%CFG%" echo   "password": "",
  >> "%CFG%" echo   "device_name": "%COMPUTERNAME%",
  >> "%CFG%" echo   "data_dir": "%APPDATA%\EasyRemote\host-data",
  >> "%CFG%" echo   "receive_dir": "%USERPROFILE%\Downloads\EasyRemote",
  >> "%CFG%" echo   "sidecar_enabled": true,
  >> "%CFG%" echo   "sidecar": { "network_name": "easyremote", "network_secret": "CHANGE-ME-AT-LEAST-8-CHARS", "reuse_existing": true }
  >> "%CFG%" echo }
  echo Wrote a template config to "%CFG%".
  echo Fill in email and password, then run this script again.
  notepad "%CFG%"
  exit /b 0
)

echo Starting EasyRemote host daemon with "%CFG%"
"%BIN%" --config "%CFG%"
endlocal
