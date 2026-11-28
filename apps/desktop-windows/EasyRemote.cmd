@echo off
rem EasyRemote launcher for Windows.
rem
rem Opens the console in Edge's app mode (a chromeless window that behaves like a
rem desktop app) and falls back to the default browser when Edge is missing.
rem
rem Why not a native shell yet: a real WinUI/WPF window needs the .NET desktop
rem workload or a WebView2 wrapper; this launcher gives the same result for a
rem fraction of the moving parts, and the console is the same UI everywhere.
rem
rem Override the server with:  set EASYREMOTE_SERVER=http://host:8787

setlocal
set "SERVER=%EASYREMOTE_SERVER%"
if "%SERVER%"=="" set "SERVER=http://127.0.0.1:8787"

set "EDGE=%ProgramFiles(x86)%\Microsoft\Edge\Application\msedge.exe"
if not exist "%EDGE%" set "EDGE=%ProgramFiles%\Microsoft\Edge\Application\msedge.exe"

if exist "%EDGE%" (
  start "" "%EDGE%" --app="%SERVER%" --window-size=1280,840
) else (
  echo Edge not found; opening in the default browser instead.
  start "" "%SERVER%"
)
endlocal
