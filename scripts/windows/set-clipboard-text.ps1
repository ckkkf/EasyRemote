# Replaces the Windows clipboard text after an optional delay.
#
# The clipboard is session scoped, so this must run in the console session (a
# scheduled task created with /IT) to be visible to the host daemon that shares
# that desktop.
param(
    [Parameter(Mandatory = $true)][string]$Text,
    [int]$DelaySeconds = 0,
    [string]$Out = 'C:\EasyRemote\er-acc\clip-inject.log'
)
if ($DelaySeconds -gt 0) { Start-Sleep -Seconds $DelaySeconds }
Set-Clipboard -Value $Text
$readback = (Get-Clipboard -Raw)
$line = ('{0} set={1} readback={2}' -f (Get-Date -Format 'HH:mm:ss.fff'), $Text, $readback)
Add-Content -Path $Out -Value $line -Encoding UTF8
