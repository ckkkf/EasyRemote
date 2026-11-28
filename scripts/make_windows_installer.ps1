# Build the Windows installer on a Windows machine.
#
# Produces, in <repo>\dist\windows:
#   EasyRemote-Setup-0.1.0.exe      self-extracting installer (IExpress)
#   EasyRemote-0.1.0-windows.zip    the same payload as a plain zip
#
# Requires: Rust toolchain with the MSVC environment, ffmpeg, and the built web
# console. Run from the repository root in a Developer PowerShell.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\make_windows_installer.ps1

param(
    [string]$Repo = (Resolve-Path "$PSScriptRoot\..").Path,
    [string]$Ffmpeg = "C:\EasyRemote\ffmpeg\bin\ffmpeg.exe"
)

$ErrorActionPreference = 'Stop'
$dist = Join-Path $Repo 'dist\windows'
$pkg = Join-Path $Repo 'build\windows-pkg'
$stage = Join-Path $Repo 'build\windows-stage'

Write-Host '==> building release binaries'
Push-Location $Repo
try {
    cargo build --release -p er-hostd -p er-server -p er-control
} finally {
    Pop-Location
}

Write-Host '==> assembling payload'
Remove-Item -Recurse -Force $pkg -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path "$pkg\bin", "$pkg\web" | Out-Null
$rel = Join-Path $Repo 'target\release'
foreach ($exe in 'er-hostd.exe', 'er-server.exe', 'er-control.exe') {
    Copy-Item (Join-Path $rel $exe) "$pkg\bin\" -Force
}
if (Test-Path $Ffmpeg) {
    Copy-Item $Ffmpeg "$pkg\bin\" -Force
} else {
    Write-Warning "ffmpeg not found at $Ffmpeg; capture will not work until it is installed"
}
Copy-Item (Join-Path $Repo 'apps\web\dist\*') "$pkg\web\" -Recurse -Force
foreach ($file in 'install.ps1', 'uninstall.ps1', 'EasyRemote.cmd', 'server.json', 'README.txt') {
    Copy-Item (Join-Path $Repo "deploy\windows\$file") $pkg -Force
}

New-Item -ItemType Directory -Force -Path $dist | Out-Null
$payloadZip = Join-Path $dist 'payload.zip'
Remove-Item -Force $payloadZip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $pkg '*') -DestinationPath $payloadZip -CompressionLevel Optimal

$userZip = Join-Path $dist 'EasyRemote-0.1.0-windows.zip'
Copy-Item $payloadZip $userZip -Force
Write-Host ("    zip: " + [math]::Round((Get-Item $userZip).Length / 1MB, 1) + " MB")

Write-Host '==> building the self-extracting installer'
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item (Join-Path $Repo 'deploy\windows\setup.cmd') $stage -Force
Copy-Item $payloadZip $stage -Force

$sed = Join-Path $Repo 'build\easyremote.sed'
$lines = @(
    '[Version]', 'Class=IEXPRESS', 'SEDVersion=3', '[Options]',
    'PackagePurpose=InstallApp', 'ShowInstallProgramWindow=0', 'HideExtractAnimation=1',
    'UseLongFileName=1', 'InsideCompressed=0', 'CAB_FixedSize=0', 'CAB_ResvCodeSigning=0',
    'RebootMode=N', 'InstallPrompt=', 'DisplayLicense=', 'FinishMessage=',
    ('TargetName=' + (Join-Path $dist 'EasyRemote-Setup-0.1.0.exe')),
    'FriendlyName=EasyRemote 0.1.0', 'AppLaunched=setup.cmd', 'PostInstallCmd=<None>',
    'AdminQuietInstCmd=', 'UserQuietInstCmd=', 'SourceFiles=SourceFiles', '[Strings]',
    'FILE0=payload.zip', 'FILE1=setup.cmd', '[SourceFiles]', ('SourceFiles0=' + $stage + '\'),
    '[SourceFiles0]', '%FILE0%=', '%FILE1%='
)
Set-Content -Path $sed -Value $lines -Encoding ASCII
& iexpress /N /Q $sed
if (-not (Test-Path (Join-Path $dist 'EasyRemote-Setup-0.1.0.exe'))) {
    throw 'iexpress did not produce an installer'
}
Write-Host ("    exe: " + [math]::Round((Get-Item (Join-Path $dist 'EasyRemote-Setup-0.1.0.exe')).Length / 1MB, 1) + " MB")
Write-Host 'done'
