# Records the Windows cursor position so a remote input event can be proven to
# have moved the real pointer.
#
# Clipboard, capture and SendInput are all session scoped: a process started
# from an SSH session runs in session 0 and never touches the interactive
# desktop. This script is therefore launched through a scheduled task created
# with /IT (see docs/operations/acceptance-report.md), which runs it in the
# console session.
param(
    [int]$Seconds = 180,
    [string]$Out = 'C:\EasyRemote\er-acc\cursor.log',
    [int]$IntervalMs = 200
)

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public struct ERPOINT { public int X; public int Y; }
public class ERCursor {
    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out ERPOINT point);
}
"@

$deadline = (Get-Date).AddSeconds($Seconds)
$lines = New-Object System.Collections.Generic.List[string]
$lines.Add(('start ' + (Get-Date -Format 'HH:mm:ss.fff')))
while ((Get-Date) -lt $deadline) {
    $point = New-Object ERPOINT
    $ok = [ERCursor]::GetCursorPos([ref]$point)
    $stamp = Get-Date -Format 'HH:mm:ss.fff'
    if ($ok) {
        $lines.Add(($stamp + ' ' + $point.X + ',' + $point.Y))
    } else {
        $lines.Add(($stamp + ' GetCursorPos failed'))
    }
    Start-Sleep -Milliseconds $IntervalMs
}
$lines.Add(('end ' + (Get-Date -Format 'HH:mm:ss.fff')))
Set-Content -Path $Out -Value $lines -Encoding UTF8
