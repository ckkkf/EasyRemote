param([switch]$Silent)
$ErrorActionPreference = 'Stop'
$src = Split-Path -Parent $MyInvocation.MyCommand.Definition
$dest = Join-Path $env:LOCALAPPDATA 'Programs\EasyRemote'

Write-Host "Installing EasyRemote to $dest"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item -Path (Join-Path $src '*') -Destination $dest -Recurse -Force

$shell = New-Object -ComObject WScript.Shell
$startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
New-Item -ItemType Directory -Force -Path $startMenu | Out-Null

function New-Shortcut([string]$path) {
    $lnk = $shell.CreateShortcut($path)
    $lnk.TargetPath = Join-Path $dest 'EasyRemote.cmd'
    $lnk.WorkingDirectory = $dest
    $lnk.Description = 'EasyRemote remote desktop'
    $lnk.IconLocation = "$env:SystemRoot\System32\shell32.dll,13"
    $lnk.Save()
}

New-Shortcut (Join-Path $startMenu 'EasyRemote.lnk')
$desktop = [Environment]::GetFolderPath('Desktop')
if ($desktop) { New-Shortcut (Join-Path $desktop 'EasyRemote.lnk') }

$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\EasyRemote'
New-Item -Path $key -Force | Out-Null
Set-ItemProperty -Path $key -Name DisplayName -Value 'EasyRemote'
Set-ItemProperty -Path $key -Name DisplayVersion -Value '0.1.0'
Set-ItemProperty -Path $key -Name Publisher -Value 'EasyRemote'
Set-ItemProperty -Path $key -Name InstallLocation -Value $dest
Set-ItemProperty -Path $key -Name DisplayIcon -Value (Join-Path $dest 'EasyRemote.cmd')
Set-ItemProperty -Path $key -Name UninstallString -Value ('powershell -ExecutionPolicy Bypass -File "' + (Join-Path $dest 'uninstall.ps1') + '"')
Set-ItemProperty -Path $key -Name NoModify -Value 1 -Type DWord
Set-ItemProperty -Path $key -Name NoRepair -Value 1 -Type DWord

Write-Host ''
Write-Host 'Done. Launch EasyRemote from the Start Menu or the desktop shortcut.'
Write-Host 'The first run asks for the control-plane address; the host service is'
Write-Host 'started from the EasyRemote.cmd menu (option 2).'
