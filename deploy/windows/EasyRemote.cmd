@echo off
rem EasyRemote launcher.
rem
rem Opens the console in Edge's app mode (a chromeless window that behaves like a
rem desktop app) and offers to start the host service. The console is the same UI
rem every other platform uses.
rem
rem Override the server with:  set EASYREMOTE_SERVER=http://host:8787

setlocal
set "ROOT=%~dp0"
set "SERVER=%EASYREMOTE_SERVER%"
if "%SERVER%"=="" set "SERVER=http://127.0.0.1:8787"

if /i "%~1"=="host" goto host
if /i "%~1"=="server" goto server

echo EasyRemote
echo   1. Open the console
echo   2. Start the host service (this machine becomes controllable)
echo   3. Start a local control plane
echo   4. Quit
choice /c 1234 /n /m "Choose: "
if errorlevel 4 exit /b 0
if errorlevel 3 goto server
if errorlevel 2 goto host
goto open

:open
set "EDGE=%ProgramFiles(x86)%\Microsoft\Edge\Application\msedge.exe"
if not exist "%EDGE%" set "EDGE=%ProgramFiles%\Microsoft\Edge\Application\msedge.exe"
if exist "%EDGE%" (
  start "" "%EDGE%" --app="%SERVER%" --window-size=1280,840
) else (
  start "" "%SERVER%"
)
exit /b 0

:host
set "CFG=%APPDATA%\EasyRemote\host.json"
if not exist "%CFG%" (
  if not exist "%APPDATA%\EasyRemote" mkdir "%APPDATA%\EasyRemote"
  > "%CFG%" echo {
  >> "%CFG%" echo   "server_url": "%SERVER%",
  >> "%CFG%" echo   "email": "",
  >> "%CFG%" echo   "password": "",
  >> "%CFG%" echo   "device_name": "%COMPUTERNAME%",
  >> "%CFG%" echo   "data_dir": "%APPDATA%\EasyRemote\host-data",
  >> "%CFG%" echo   "receive_dir": "%USERPROFILE%\Downloads\EasyRemote",
  >> "%CFG%" echo   "sidecar_enabled": true,
  >> "%CFG%" echo   "sidecar": { "network_name": "easyremote", "network_secret": "CHANGE-ME-AT-LEAST-8-CHARS", "reuse_existing": true }
  >> "%CFG%" echo }
  echo Wrote a template config to "%CFG%".
  echo Fill in email, password and network_secret, then run this again.
  notepad "%CFG%"
  exit /b 0
)
echo Starting the host service. Close this window to stop it.
"%ROOT%bin\er-hostd.exe" --config "%CFG%"
exit /b 0

:server
echo Starting a local control plane on %SERVER%
"%ROOT%bin\er-server.exe" --config "%ROOT%server.json"
exit /b 0
