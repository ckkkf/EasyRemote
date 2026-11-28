# Prints the console session clipboard to a file.
#
# The Windows clipboard is session scoped: a process started over SSH runs in
# session 0 and cannot see the interactive desktop's clipboard, so this script
# is launched through a scheduled task created with /IT.
param([string]$Out = 'C:\EasyRemote\er-acc\clipboard-readback.txt')
$text = Get-Clipboard -Raw
Set-Content -Path $Out -Value $text -Encoding UTF8
Write-Output ('readback=' + $text)
