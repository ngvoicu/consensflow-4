# Opens ConsensFlow 4 windows (the build with the test door, apps/desktop/src/test_door.rs) on
# this Windows desktop, when the Mac's scripts/live/app-run-windows.sh asks. The person starts it once,
# in PowerShell on the desktop, because a window needs the desktop session: ssh lands in session
# 0, where WebView2 cannot make its view ("Invalid window handle"), and nothing that runs there may
# start a program on the desktop without a scheduled task or a setting, which this does not make
# (a one-run scheduled task that starts this agent is the one exception, made only with the
# owner's yes, and deleted after the run: scripts/live/app-run-windows.sh).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\cf4-win-app\bin\desktop-agent.ps1"
#
# It starts only cf-desktop.exe from its own folder, only on a home inside
# %LOCALAPPDATA%\Temp\cf4-win-app, and only with a door named cf4-door-<letters and digits>. It
# stops when this window is closed, on Ctrl+C, when the Mac asks it to, or after two hours with
# nothing asked. It saves nothing: what it reads and writes is in that folder.
param([int]$IdleMinutes = 120)
$ErrorActionPreference = "Stop"
$base = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-app"
$bin = Join-Path $base "bin"
$asks = Join-Path $base "asks"
New-Item -ItemType Directory -Force $asks | Out-Null
$alive = Join-Path $asks "agent.alive"
$session = (Get-Process -Id $PID).SessionId
"ConsensFlow 4 test windows open here, in session $session, when the Mac asks. Close this window to stop."
$last = Get-Date
while ($true) {
    Set-Content -Path $alive -Value "$PID $session"
    $stop = Join-Path $asks "stop"
    if (Test-Path $stop) { Remove-Item -Force $stop; "asked to stop"; break }
    foreach ($ask in @(Get-ChildItem $asks -Filter "open-*.ask")) {
        $lines = @(Get-Content $ask.FullName)
        Remove-Item -Force $ask.FullName
        $id = $ask.BaseName.Substring(5)
        $answer = Join-Path $asks "$id.answer"
        $homeDir = if ($lines.Count -ge 1) { $lines[0] } else { "" }
        $pipe = if ($lines.Count -ge 2) { $lines[1] } else { "" }
        if (-not $homeDir.StartsWith($base + "\") -or $homeDir.Contains("..") -or $pipe -notmatch '^cf4-door-[A-Za-z0-9]+$') {
            Set-Content -Path $answer -Value "refused"
            "refused an ask: $($ask.Name)"
            continue
        }
        # As a window started from Explorer: it finds cf-host.exe beside itself (no CF4_HOST_BIN),
        # and starts in another folder than its own. Only its home and its door are given.
        $env:CONSENSFLOW4_HOME = $homeDir
        Remove-Item Env:CF4_HOST_BIN -ErrorAction SilentlyContinue
        $env:CF4_TEST_DOOR = "\\.\pipe\$pipe"
        $p = Start-Process -FilePath (Join-Path $bin "cf-desktop.exe") -WorkingDirectory $homeDir -PassThru
        Set-Content -Path $answer -Value "$($p.Id) $($p.SessionId)"
        "$(Get-Date -Format HH:mm:ss) opened a window, process $($p.Id)"
        $last = Get-Date
    }
    if (((Get-Date) - $last).TotalMinutes -gt $IdleMinutes) { "nothing asked for $IdleMinutes minutes: stopping"; break }
    Start-Sleep -Milliseconds 500
}
Remove-Item -Force -ErrorAction SilentlyContinue $alive
