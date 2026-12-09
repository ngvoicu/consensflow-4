# The desktop-session agent of scripts/live/test-updater-windows.sh: starts the programs of one
# updater test run in the interactive session (session 1), where WebView2 can make its view,
# when the Mac asks. ssh lands in session 0 ("Invalid window handle"), so the Mac starts this
# agent there through a one-run scheduled task (interactive, for the signed-in account) that it
# unregisters as soon as the agent answers.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File updater-agent.ps1 -Base <run folder> -Python <python.exe>
#
# Each ask is a file <Base>\asks\start-<id>.ask, JSON: { exe, args, cwd, env, hidden }. Only a
# program inside <Base> (the run's installs, portable copies and launcher) or the given Python is
# started; `env` is set for that start only (a null value removes the variable) and put back
# after. The answer, <Base>\asks\<id>.answer, is "pid <pid> <session>" or "error <why>".
# It stops on <Base>\asks\stop, or after IdleMinutes with nothing asked. It writes only in
# <Base>\asks.
param(
    [Parameter(Mandatory = $true)][string]$Base,
    [Parameter(Mandatory = $true)][string]$Python,
    [int]$IdleMinutes = 45
)
$ErrorActionPreference = "Stop"
$asks = Join-Path $Base "asks"
$alive = Join-Path $asks "agent.alive"
$session = (Get-Process -Id $PID).SessionId
$inside = [IO.Path]::GetFullPath($Base).TrimEnd('\') + '\'
$last = Get-Date
while ($true) {
    Set-Content -Path $alive -Value "$PID $session"
    if (Test-Path (Join-Path $asks "stop")) { break }
    foreach ($ask in @(Get-ChildItem $asks -Filter "start-*.ask")) {
        $id = $ask.BaseName.Substring(6)
        $answer = Join-Path $asks "$id.answer"
        try {
            $req = Get-Content -Raw -Encoding UTF8 -LiteralPath $ask.FullName | ConvertFrom-Json
            Remove-Item -Force -LiteralPath $ask.FullName
            $exe = [IO.Path]::GetFullPath([string]$req.exe)
            $allowed = $exe.StartsWith($inside, [StringComparison]::OrdinalIgnoreCase) -and -not $exe.Contains("..")
            if (-not $allowed -and $exe -ne $Python) { throw "refused: $exe is not in the run's folder" }
            $saved = @{}
            if ($req.env) {
                foreach ($p in $req.env.PSObject.Properties) {
                    $saved[$p.Name] = [Environment]::GetEnvironmentVariable($p.Name, "Process")
                    [Environment]::SetEnvironmentVariable($p.Name, $(if ($null -eq $p.Value) { $null } else { [string]$p.Value }), "Process")
                }
            }
            try {
                $start = @{ FilePath = $exe; WorkingDirectory = [string]$req.cwd; PassThru = $true }
                if ($req.args) { $start.ArgumentList = [string]$req.args }
                if ($req.hidden) { $start.WindowStyle = "Hidden" }
                $p = Start-Process @start
            } finally {
                foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k], "Process") }
            }
            Set-Content -Path $answer -Value "pid $($p.Id) $($p.SessionId)"
        } catch {
            Set-Content -Path $answer -Value ("error " + ($_.Exception.Message -replace "[\r\n]+", " "))
        }
        $last = Get-Date
    }
    if (((Get-Date) - $last).TotalMinutes -gt $IdleMinutes) { break }
    Start-Sleep -Milliseconds 250
}
Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $asks "stop")
Remove-Item -Force -ErrorAction SilentlyContinue $alive
