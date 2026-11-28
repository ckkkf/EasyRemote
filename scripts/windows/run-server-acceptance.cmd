@echo off
rem Acceptance control plane: er-server on the Windows machine.
rem Started through a scheduled task (ERAccServer) so it keeps running after the
rem SSH session that created it ends.
setlocal
cd /d C:\EasyRemote\er-src
set HTTP_PROXY=
set HTTPS_PROXY=
set http_proxy=
set https_proxy=
set NO_PROXY=*
set RUST_LOG=info
del /q C:\EasyRemote\er-acc\server.log 2>nul
"C:\EasyRemote\er-src\target\debug\er-server.exe" --config C:\EasyRemote\er-acc\win-server.json > C:\EasyRemote\er-acc\server.log 2>&1
echo SERVER_EXIT=%ERRORLEVEL% >> C:\EasyRemote\er-acc\server.log
