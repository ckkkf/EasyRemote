# Install ffmpeg on Windows for EasyRemote's gdigrab capture backend.
#
# Order of preference, as required by docs/operations/windows-setup.md:
#   1. winget (Gyan.FFmpeg)          - the packaged, version-tracked way;
#   2. choco / scoop                 - if the image already has one of them;
#   3. portable build from gyan.dev  - download, verify the archive expands,
#                                      and prepend bin\ to PATH.
#
# The script is idempotent: an ffmpeg already on PATH is reported and kept.
# Everything it prints is also written to the log, so the acceptance report can
# cite the method and the version that was actually installed.
param(
    [string]$Dest = 'C:\EasyRemote\ffmpeg',
    [string]$Log = 'C:\EasyRemote\ffmpeg_install.log'
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Log([string]$Message) {
    $line = ('{0} {1}' -f (Get-Date -Format 'HH:mm:ss'), $Message)
    Write-Output $line
    Add-Content -Path $Log -Value $line -Encoding UTF8
}

function Get-FfmpegVersion {
    $cmd = Get-Command ffmpeg -ErrorAction SilentlyContinue
    if (-not $cmd) { return $null }
    $first = (& $cmd.Source -hide_banner -version 2>&1 | Select-Object -First 1)
    return $first
}

Set-Content -Path $Log -Value ('install started {0}' -f (Get-Date -Format s)) -Encoding UTF8

$existing = Get-FfmpegVersion
if ($existing) {
    Log ('already installed: ' + $existing)
    Log ('path: ' + (Get-Command ffmpeg).Source)
    Log 'METHOD=existing'
    exit 0
}

# 1. winget
#
# winget downloads straight from the vendor's GitHub release, and a blocked or
# very slow GitHub makes it hang without a deadline. The step therefore runs as
# a background job with a hard timeout; on timeout the job is stopped and the
# portable path below takes over. That is exactly what happened on the
# acceptance machine (github.com unreachable, gyan.dev fine).
$method = $null
$winget = Get-Command winget -ErrorAction SilentlyContinue
if ($winget) {
    Log 'trying winget (Gyan.FFmpeg)'
    $job = Start-Job -ScriptBlock {
        param($exe)
        & $exe install --id Gyan.FFmpeg -e --source winget `
            --accept-source-agreements --accept-package-agreements `
            --disable-interactivity --silent 2>&1
    } -ArgumentList $winget.Source
    $finished = Wait-Job -Job $job -Timeout 240
    if ($finished) {
        Receive-Job -Job $job | ForEach-Object { Log ('winget: ' + $_) }
    } else {
        Log 'winget did not finish within 240s; stopping it and falling back'
        Stop-Job -Job $job -ErrorAction SilentlyContinue
        Get-Process -Name winget -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Remove-Job -Job $job -Force -ErrorAction SilentlyContinue
    # winget updates the machine PATH; pick it up for this process.
    $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'Machine') + ';' +
                [Environment]::GetEnvironmentVariable('PATH', 'User')
    $existing = Get-FfmpegVersion
    if ($existing) { $method = 'winget' }
} else {
    Log 'winget is not available'
}

# 2. choco / scoop, whichever the image already has
if (-not $method) {
    if (Get-Command choco -ErrorAction SilentlyContinue) {
        Log 'trying choco install ffmpeg'
        choco install ffmpeg -y 2>&1 | ForEach-Object { Log ('choco: ' + $_) }
        $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'Machine')
        if (Get-FfmpegVersion) { $method = 'choco' }
    } elseif (Get-Command scoop -ErrorAction SilentlyContinue) {
        Log 'trying scoop install ffmpeg'
        scoop install ffmpeg 2>&1 | ForEach-Object { Log ('scoop: ' + $_) }
        if (Get-FfmpegVersion) { $method = 'scoop' }
    } else {
        Log 'no choco or scoop on PATH'
    }
}

# 3. Portable build from gyan.dev (the upstream FFmpeg Windows build host).
if (-not $method) {
    Log 'trying the gyan.dev portable build'
    $zip = Join-Path $Dest 'ffmpeg-essentials.zip'
    New-Item -ItemType Directory -Force -Path $Dest | Out-Null
    $url = 'https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip'
    Log ('downloading ' + $url)
    $sw = [Diagnostics.Stopwatch]::StartNew()
    (New-Object Net.WebClient).DownloadFile($url, $zip)
    Log ('downloaded {0} bytes in {1}s' -f (Get-Item $zip).Length, [math]::Round($sw.Elapsed.TotalSeconds, 1))
    Expand-Archive -Path $zip -DestinationPath $Dest -Force
    $exe = Get-ChildItem -Path $Dest -Recurse -Filter ffmpeg.exe |
        Where-Object { $_.DirectoryName -like '*\bin' } |
        Select-Object -First 1
    if (-not $exe) { Log 'ERROR: the archive contained no bin\\ffmpeg.exe'; exit 1 }
    $bin = $exe.DirectoryName
    Log ('extracted to ' + $bin)
    $machinePath = [Environment]::GetEnvironmentVariable('PATH', 'Machine')
    if ($machinePath -notlike ('*' + $bin + '*')) {
        [Environment]::SetEnvironmentVariable('PATH', ($machinePath.TrimEnd(';') + ';' + $bin), 'Machine')
        Log 'added the bin directory to the machine PATH'
    }
    $env:PATH = $bin + ';' + $env:PATH
    if (Get-FfmpegVersion) { $method = 'portable-gyan' }
}

$version = Get-FfmpegVersion
if (-not $version) {
    Log 'ERROR: ffmpeg is still not available after every install method'
    exit 1
}
Log ('installed via ' + $method)
Log ('version: ' + $version)
Log ('path: ' + (Get-Command ffmpeg).Source)
Log ('METHOD=' + $method)
exit 0
