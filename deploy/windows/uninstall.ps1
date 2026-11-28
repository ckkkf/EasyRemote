$ErrorActionPreference = 'SilentlyContinue'
$dest = Join-Path $env:LOCALAPPDATA 'Programs\EasyRemote'
Get-Process er-hostd, er-server | Stop-Process -Force
Remove-Item -Path (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\EasyRemote.lnk') -Force
$desktop = [Environment]::GetFolderPath('Desktop')
if ($desktop) { Remove-Item -Path (Join-Path $desktop 'EasyRemote.lnk') -Force }
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\EasyRemote' -Recurse -Force
Remove-Item -Path $dest -Recurse -Force
Write-Host 'EasyRemote removed. Configuration in %APPDATA%\EasyRemote was kept;'
Write-Host 'delete that folder if you also want to forget the account and device.'
