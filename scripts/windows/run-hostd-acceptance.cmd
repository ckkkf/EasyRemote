@echo off
rem Launcher for the acceptance host daemon.
rem
rem A scheduled task created with /IT runs this in the interactive console
rem session, which is the only place where gdigrab, SendInput and the clipboard
rem see the user's real desktop.
setlocal
cd /d C:\EasyRemote\er-src
set HTTP_PROXY=
set HTTPS_PROXY=
set http_proxy=
set https_proxy=
set NO_PROXY=*
set RUST_LOG=info
del /q C:\EasyRemote\er-acc\hostd.log 2>nul
"C:\EasyRemote\er-src\target\debug\er-hostd.exe" --config C:\EasyRemote\er-acc\win-host.json > C:\EasyRemote\er-acc\hostd.log 2>&1
echo HOSTD_EXIT=%ERRORLEVEL% >> C:\EasyRemote\er-acc\hostd.log
