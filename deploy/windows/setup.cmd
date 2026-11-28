@echo off
rem EasyRemote installer bootstrap.
rem
rem The payload keeps its directory layout inside payload.zip, which a plain
rem self-extractor would flatten. This script unpacks it to a temp folder and
rem runs the real installer from there.
rem
rem No blocking "pause": an unattended install (CI, remote shell) must not hang,
rem so the window closes itself after a few seconds.
setlocal
set "T=%TEMP%\EasyRemoteSetup"
if exist "%T%" rd /s /q "%T%"
mkdir "%T%"
echo Installing EasyRemote...
powershell -NoProfile -ExecutionPolicy Bypass -Command "Expand-Archive -LiteralPath '%~dp0payload.zip' -DestinationPath '%T%' -Force"
if errorlevel 1 goto fail
powershell -NoProfile -ExecutionPolicy Bypass -File "%T%\install.ps1"
if errorlevel 1 goto fail
rd /s /q "%T%" 2>nul
echo.
echo Installation finished. Look for EasyRemote in the Start Menu.
timeout /t 8 >nul 2>&1
exit /b 0
:fail
echo.
echo Installation failed. See the messages above.
timeout /t 20 >nul 2>&1
exit /b 1
