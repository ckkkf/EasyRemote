# Install ffmpeg on Windows for EasyRemote's gdigrab capture backend.
#
# Order of preference:
#   1. winget (Gyan.FFmpeg)          - the packaged, version-tracked way;
#   2. choco / scoop                 - if the image already has one of them;
#   3. portable build from gyan.dev  - download, expand, prepend bin to PATH;
#   3b. static build from npmmirror  - same kind of portable artefact, used when
#                                      the gyan.dev link is unreachable or too slow.
#
# The script is idempotent: an ffmpeg already on PATH is reported and kept.
# Everything it prints is also written to the log, so the acceptance report can
# cite the method and the version that was actually installed.
param(
    [string]$Dest = 'C:\EasyRemote\ffmpeg',
    [string]$Log = 'C:\EasyRemote\ffmpeg_install.log',
    # Skip the winget attempt. Set when winget has already been proven to fail on
    # this image (for example because github.com is unreachable) so the run does
    # not wait for the timeout again.
    [switch]$SkipWinget,
    # Allow the npmmirror ffmpeg-static mirror as the last portable source.
    [switch]$Mirror,
    # Skip the gyan.dev archive. Measured at ~14 KiB/s on the acceptance machine,
    # where the 119 MB archive would have needed hours.
    [switch]$SkipGyan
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
    return (& $cmd.Source -hide_banner -version 2>&1 | Select-Object -First 1)
}

# Publishes one directory on the machine PATH so future processes see it.
function Add-ToMachinePath([string]$Directory) {
    $machinePath = [Environment]::GetEnvironmentVariable('PATH', 'Machine')
    if ($machinePath -notlike ('*' + $Directory + '*')) {
        [Environment]::SetEnvironmentVariable('PATH', ($machinePath.TrimEnd(';') + ';' + $Directory), 'Machine')
        Log 'added the ffmpeg directory to the machine PATH'
    }
    $env:PATH = $Directory + ';' + $env:PATH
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
# very slow GitHub makes it hang without a deadline. It therefore runs as a
# background job with a hard timeout; on timeout the job is stopped and the
# portable paths below take over.
$method = $null
$winget = Get-Command winget -ErrorAction SilentlyContinue
if ($SkipWinget) {
    Log 'winget skipped on request (-SkipWinget)'
    $winget = $null
}
if ($winget) {
    Log 'trying winget (Gyan.FFmpeg)'
    $job = Start-Job -ScriptBlock {
        param($exe)
        & $exe install --id Gyan.FFmpeg -e --source winget --accept-source-agreements --accept-package-agreements --disable-interactivity --silent 2>&1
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
    $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('PATH', 'User')
    if (Get-FfmpegVersion) { $method = 'winget' }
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

# 3a. Portable build from gyan.dev (the upstream FFmpeg Windows build host).
if ($SkipGyan) {
    Log 'gyan.dev skipped on request (-SkipGyan)'
} elseif (-not $method) {
    Log 'trying the gyan.dev portable build'
    New-Item -ItemType Directory -Force -Path $Dest | Out-Null
    $zip = Join-Path $Dest 'ffmpeg-essentials.zip'
    $url = 'https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip'
    Log ('downloading ' + $url)
    try {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        (New-Object Net.WebClient).DownloadFile($url, $zip)
        Log ('downloaded {0} bytes in {1}s' -f (Get-Item $zip).Length, [math]::Round($sw.Elapsed.TotalSeconds, 1))
        Expand-Archive -Path $zip -DestinationPath $Dest -Force
        $exe = Get-ChildItem -Path $Dest -Recurse -Filter ffmpeg.exe | Where-Object { $_.DirectoryName -like ('*' + [IO.Path]::DirectorySeparatorChar + 'bin') } | Select-Object -First 1
        if (-not $exe) { throw 'the archive contained no ffmpeg.exe under bin' }
        Add-ToMachinePath $exe.DirectoryName
        if (Get-FfmpegVersion) { $method = 'portable-gyan' }
    } catch {
        Log ('gyan.dev download failed: ' + $_.Exception.Message)
    }
}

# 3b. Static portable build from the npmmirror binary mirror.
#
# The acceptance machine reached gyan.dev but its link ran at about 14 KiB/s, so
# the 119 MB essentials archive would have taken hours. The mirror serves the
# single-file ffmpeg-static build (ffmpeg 6.1.1, win32-x64, GPL): one ffmpeg.exe,
# no installer, no DLLs. The log records whichever source actually worked.
if (-not $method -and $Mirror) {
    $mirrorUrl = 'https://registry.npmmirror.com/-/binary/ffmpeg-static/b6.1.1/ffmpeg-win32-x64'
    $bin = Join-Path $Dest 'bin'
    New-Item -ItemType Directory -Force -Path $bin | Out-Null
    $exe = Join-Path $bin 'ffmpeg.exe'
    Log ('downloading the static build from the mirror: ' + $mirrorUrl)
    try {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $raw = Invoke-WebRequest -Uri ($mirrorUrl + '.gz') -UseBasicParsing -TimeoutSec 600
        $gz = Join-Path $Dest 'ffmpeg-win32-x64.gz'
        [IO.File]::WriteAllBytes($gz, $raw.Content)
        $input = [IO.File]::OpenRead($gz)
        $output = [IO.File]::Create($exe)
        try {
            $gunzip = New-Object IO.Compression.GZipStream($input, [IO.Compression.CompressionMode]::Decompress)
            $gunzip.CopyTo($output)
        } finally {
            $output.Dispose()
            $input.Dispose()
        }
        Log ('downloaded {0} bytes (gz) in {1}s; ffmpeg.exe = {2} bytes' -f (Get-Item $gz).Length, [math]::Round($sw.Elapsed.TotalSeconds, 1), (Get-Item $exe).Length)
        Add-ToMachinePath $bin
        if (Get-FfmpegVersion) { $method = 'portable-npmmirror-static' }
    } catch {
        Log ('mirror download failed: ' + $_.Exception.Message)
    }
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
