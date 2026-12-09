# Asks the desktop agent (desktop-agent.ps1, started by the person on the Windows desktop) to open
# a ConsensFlow 4 window with the test door, and waits for it and its door. Run by the Mac's
# scripts/live/app-run-windows.sh over ssh. Writes "pid <n>" and "session <n>" when the window's door is
# up; "no agent" when none is running on the desktop; "refused" or "no door" otherwise.
#
#   powershell -NoProfile -File ask-open.ps1 -HomeDir <home> -Pipe <pipe name>
param(
    [Parameter(Mandatory = $true)][string]$HomeDir,
    [Parameter(Mandatory = $true)][string]$Pipe
)
$asks = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-app\asks"
$alive = Join-Path $asks "agent.alive"
if (-not (Test-Path $alive) -or ((Get-Date) - (Get-Item $alive).LastWriteTime).TotalSeconds -gt 10) { "no agent"; exit 0 }
$id = "{0}{1}" -f (Get-Date -Format "HHmmssfff"), $PID
$answer = Join-Path $asks "$id.answer"
# Written whole, then named so the agent sees it.
Set-Content -Path (Join-Path $asks "open-$id.tmp") -Value @($HomeDir, $Pipe)
Rename-Item -Path (Join-Path $asks "open-$id.tmp") -NewName "open-$id.ask"
foreach ($i in 1..40) { if (Test-Path $answer) { break }; Start-Sleep -Milliseconds 500 }
if (-not (Test-Path $answer)) { "no answer from the agent"; exit 0 }
$said = (Get-Content $answer -TotalCount 1).Trim()
Remove-Item -Force $answer
if ($said -eq "refused") { "refused"; exit 0 }
$appPid, $session = $said -split " "
foreach ($i in 1..60) {
    if ([IO.Directory]::GetFiles("\\.\pipe\") -contains "\\.\pipe\$Pipe") { "pid $appPid"; "session $session"; exit 0 }
    if (-not (Get-Process -Id $appPid -ErrorAction SilentlyContinue)) { "no door: the window ended"; exit 0 }
    Start-Sleep 1
}
"no door"
