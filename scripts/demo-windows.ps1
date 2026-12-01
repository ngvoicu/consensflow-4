# ConsensFlow 4 on Windows: a Chief gives one task to one worker and receives its result,
# with no click from you. Both are Pi, on your own login, on a small model.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File demo-windows.ps1 -Bin <folder with cf-host.exe and cf4.exe>
#
# Usually run from the Mac with scripts/demo-windows.sh, which builds the two programs, copies
# them and this script to the Windows machine, and runs it there.
#
# You give the feature to the Chief. The Chief writes a task and gives it to the worker; the
# worker writes the file in the project's folder; the Chief checks it itself there, accepts
# the result, and tells you what was done and what it checked.
#
# It passes when T-1 is finished, hello.txt holds exactly "hi", and something from the team
# waits for you. It fails at once if T-1 was accepted with the file missing or wrong, and
# otherwise when the time is up. The exit code says which.
#
# Everything happens in a new folder under this script's own folder, named at the end. None
# of your harness settings are read or changed; their files' names and times are written down
# before and after. The board does no git: the project is a plain folder.
param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [string]$Model = "openai/gpt-5.6-luna",
    [int]$Limit = 300
)
$ErrorActionPreference = "Stop"

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$run = Join-Path $here ("run-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
$project = Join-Path $run "project"
New-Item -ItemType Directory -Force (Join-Path $run "home"), $project | Out-Null
Set-Content -Path (Join-Path $project "README.md") -Value "demo"
$env:CONSENSFLOW4_HOME = Join-Path $run "home"
$env:CF4_SOCKET = Join-Path $run "home\host.sock"
$cf4 = Join-Path $Bin "cf4.exe"

function Settings-Times([string]$out) {
    $h = $env:USERPROFILE
    $files = @("$h\.pi\agent\settings.json", "$h\.pi\agent\models.json", "$h\.codex\config.toml", "$h\.claude.json", "$h\.claude\settings.json")
    $lines = foreach ($f in $files) {
        if (Test-Path -LiteralPath $f) { "{0}  {1:yyyy-MM-dd HH:mm:ss.fff}" -f $f.Replace($h, "~"), (Get-Item -LiteralPath $f).LastWriteTime }
        else { "{0}  (none)" -f $f.Replace($h, "~") }
    }
    $lines | Set-Content -Path $out
}

# Every process under `root` now, by who started it: number and start time. No command line
# of anyone's is read.
function Tree-Of([int]$root) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, CreationDate
    $found = @($all | Where-Object { $_.ProcessId -eq $root })
    $i = 0
    while ($i -lt $found.Count) {
        $p = $found[$i]
        $found += @($all | Where-Object { $_.ParentProcessId -eq $p.ProcessId -and $_.CreationDate -ge $p.CreationDate -and $_.ProcessId -ne $p.ProcessId })
        $i++
    }
    $found
}

function Board { & $cf4 --project $project board 2>$null | Out-String }

Settings-Times (Join-Path $run "settings-before.txt")
$hostProcess = Start-Process -FilePath (Join-Path $Bin "cf-host.exe") -ArgumentList @("--socket", $env:CF4_SOCKET) -PassThru -NoNewWindow `
    -RedirectStandardOutput (Join-Path $run "host.out") -RedirectStandardError (Join-Path $run "host.err")
$seen = @{}
$verdict = 1
$reason = ""
try {
    $up = $false
    foreach ($i in 1..100) { & $cf4 harnesses *> $null; if ($LASTEXITCODE -eq 0) { $up = $true; break }; Start-Sleep -Milliseconds 200 }
    if (-not $up) { throw "the host did not answer" }

    Push-Location $project
    & $cf4 project add | Out-Null
    # Pi's own arguments come after `--`, passed as they are.
    $own = @("--", "--no-session", "--thinking", "low")
    $worker = @("team", "add", "w1", "--harness", "pi", "--model", $Model) + $own
    $chief = @("team", "add", "chief", "--role", "chief", "--harness", "pi", "--model", $Model) + $own
    & $cf4 @worker | Out-Null
    & $cf4 @chief | Out-Null
    & $cf4 say chief ("This is yours from start to end; I will not click or approve anything. Please get a file named hello.txt " +
        "added to this project, containing the single word hi. Write one task for it and give it to w1; say in the task that the " +
        "file is to be written directly, with no shell command and no git command. When w1 reports, check it yourself: read " +
        "hello.txt in this folder, and confirm it holds exactly the word hi. If it is right, accept the result with " +
        "cf4 task accept T-1. If it is not, send it back with what to change. When it is accepted, tell me with cf4 say you: " +
        "what was done, and what you checked yourself.") | Out-Null
    Pop-Location
    "The Chief has the feature. Waiting up to $Limit s for T-1 to be accepted and the Chief to tell you..."

    $began = Get-Date
    $finished = $false
    while ($true) {
        foreach ($p in Tree-Of $hostProcess.Id) { $seen["$($p.ProcessId)|$($p.CreationDate.Ticks)"] = $p }
        $now = Board
        if (-not $finished -and $now -match "(?m)^  T-1  finished  ") {
            $finished = $true
            $file = Join-Path $project "hello.txt"
            if (-not (Test-Path $file)) { $reason = "T-1 was accepted, but there is no hello.txt in the project's folder."; break }
            $got = [IO.File]::ReadAllText($file)
            if ($got -ne "hi" -and $got -ne "hi`n" -and $got -ne "hi`r`n") { $reason = "T-1 was accepted, but hello.txt holds `"$got`" and not `"hi`"."; break }
        }
        if ($finished -and $now -match "(?m)^For you: ") { $verdict = 0; break }
        if (((Get-Date) - $began).TotalSeconds -ge $Limit) {
            if ($finished) { $reason = "after $Limit s, T-1 is finished, but nothing from the team waits for you." }
            else { $reason = "after $Limit s, T-1 is not finished." }
            break
        }
        Start-Sleep -Seconds 1
    }
    ""
    "After $([int]((Get-Date) - $began).TotalSeconds) s:"
    if ($verdict -eq 0) { "DEMO PASSED: T-1 is finished, hello.txt holds hi, and the Chief wrote to you." }
    else { "DEMO FAILED: $reason" }
    ""
    Board
    "What the Chief wrote to you:"
    & $cf4 --project $project inbox 2>&1 | Out-String
    "What is in the project's folder now:"
    Get-ChildItem $project | Select-Object Name, Length | Format-Table -AutoSize | Out-String
}
catch {
    "DEMO FAILED: $_"
    $verdict = 1
}
finally {
    & $cf4 host stop *> $null
    if (-not $hostProcess.WaitForExit(15000)) { taskkill /T /F /PID $hostProcess.Id | Out-Null }
    Start-Sleep -Seconds 1
    # What the run started and is still there: each by its number and its start time.
    $left = @($seen.Values | Where-Object {
        $p = Get-CimInstance Win32_Process -Filter "ProcessId = $($_.ProcessId)" -ErrorAction SilentlyContinue
        $p -and $p.CreationDate -eq $_.CreationDate
    })
    foreach ($p in $left) { taskkill /T /F /PID $p.ProcessId | Out-Null }
    Settings-Times (Join-Path $run "settings-after.txt")
    "Processes the run started: $($seen.Count); still running after the host stopped: $($left.Count)" +
        $(if ($left.Count) { " (ended now: " + (($left | ForEach-Object { $_.ProcessId }) -join ", ") + ")" } else { "" })
    "Settings files, names and times only:"
    $before = Get-Content (Join-Path $run "settings-before.txt"); $after = Get-Content (Join-Path $run "settings-after.txt")
    for ($i = 0; $i -lt $before.Count; $i++) { if ($before[$i] -ne $after[$i]) { "  changed: $($after[$i]) (was $($before[$i]))" } else { "  same:    $($after[$i])" } }
    "The scratch folder is $run"
}
exit $verdict
