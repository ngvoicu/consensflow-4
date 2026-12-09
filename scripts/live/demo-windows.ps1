# ConsensFlow 4 on Windows: a Chief gives one task to one worker and receives its result,
# with no click from you. Both are Pi, or both are Codex, on your own login, on a small model.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File demo-windows.ps1 -Bin <folder with cf-host.exe and cf4.exe> [-Harness pi|codex]
#
# Usually run from the Mac with scripts/live/demo-windows.sh, which builds the two programs, copies
# them and this script to the Windows machine, and runs it there.
#
# Codex runs with its own sandbox on (-s workspace-write) and asks nothing (-a never), the
# project's folder trusted for this launch only. Its Windows sandbox starts its programs on a
# desktop of its own, which a logon with no desktop (an SSH logon, Windows' session 0) cannot
# give them: there PowerShell and Codex's own file writer end before they start (0xC0000142),
# and its elevated sandbox never hears from its runner. So with Codex this script is run in a
# PowerShell window on the Windows desktop; from a logon with no desktop it stops at once and
# says so, unless -AnySession is given (to see that failure through the board).
#
# You give the feature to the Chief. The Chief writes a task and gives it to the worker; the
# worker writes the file in the project's folder; the Chief checks it itself there, accepts
# the result, and tells you what was done and what it checked.
#
# The verdict is cf4-demo-verdict.exe, with the same rules as on the Mac: it passes when T-1
# is finished, hello.txt holds exactly the bytes of the word hi (one line end after it or
# none), and the Chief wrote to you after it accepted T-1 (an earlier line of the Chief's does
# not count). It fails at once if T-1 was accepted with the file missing or wrong, and
# otherwise when the time is up. The exit code says which.
#
# Everything happens in a new folder under this script's own folder, named at the end. None
# of your harness settings are read or changed; their files' names and times are written down
# before and after. The board does no git: the project is a plain folder.
param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [ValidateSet("pi", "codex")][string]$Harness = "pi",
    [string]$Model = "",
    [int]$Limit = 300,
    [switch]$AnySession
)
$ErrorActionPreference = "Stop"

if (-not $Model) { $Model = if ($Harness -eq "codex") { "gpt-5.6-luna" } else { "openai/gpt-5.6-luna" } }
$session = (Get-Process -Id $PID).SessionId
if ($Harness -eq "codex" -and $session -eq 0 -and -not $AnySession) {
    "This logon has no desktop (Windows session 0, as an SSH logon has), and Codex's Windows sandbox"
    "cannot start its programs here: PowerShell and Codex's own file writer end before they start."
    "Run this in a PowerShell window on the Windows desktop instead:"
    ""
    "  powershell -NoProfile -ExecutionPolicy Bypass -File `"$($MyInvocation.MyCommand.Path)`" -Bin `"$Bin`" -Harness codex -Limit $Limit"
    exit 3
}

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
try {
    $up = $false
    foreach ($i in 1..100) { & $cf4 harnesses *> $null; if ($LASTEXITCODE -eq 0) { $up = $true; break }; Start-Sleep -Milliseconds 200 }
    if (-not $up) { throw "the host did not answer" }

    Push-Location $project
    & $cf4 project add | Out-Null
    # The harness's own arguments come after `--`, passed as they are. Codex's: its sandbox on,
    # no question asked, and this folder trusted for this launch only, as a TOML literal
    # string (single quotes: a Windows path holds backslashes, which a TOML basic string reads
    # as escapes). Its effort is a bare word: Codex reads a value that is not TOML as text.
    $own = if ($Harness -eq "codex") {
        @("--", "-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=low",
            "-c", ("projects={'" + (Get-Location).Path + "'={trust_level='trusted'}}"))
    } else {
        @("--", "--no-session", "--thinking", "low")
    }
    $worker = @("team", "add", "w1", "--harness", $Harness, "--model", $Model) + $own
    $chief = @("team", "add", "chief", "--role", "chief", "--harness", $Harness, "--model", $Model) + $own
    "Session $session; $Harness, $Model; their own arguments: $($own[1..($own.Count - 1)] -join ' ')"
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
    # The verdict runs beside this loop, which writes down what the run starts meanwhile.
    $verdictOut = Join-Path $run "verdict.txt"
    $judge = Start-Process -FilePath (Join-Path $Bin "cf4-demo-verdict.exe") -ArgumentList @("`"$project`"", "$Limit") `
        -PassThru -NoNewWindow -RedirectStandardOutput $verdictOut -RedirectStandardError (Join-Path $run "verdict.err")
    $null = $judge.Handle
    # What the board shows, each time it changes: each team member's status as its terminal
    # reports it (working, idle, idle once its turn ended), and each task's state.
    $timeline = New-Object System.Collections.Generic.List[string]
    $shown = @{}
    while (-not $judge.HasExited) {
        foreach ($p in Tree-Of $hostProcess.Id) { $seen["$($p.ProcessId)|$($p.CreationDate.Ticks)"] = $p }
        $at = [int]((Get-Date) - $began).TotalSeconds
        foreach ($line in ((Board) -split "`r?`n" | Where-Object { $_ -match '^\s+(\S+)\s' })) {
            $key = ($line.Trim() -split '\s+')[0]
            if ($shown[$key] -ne $line) { $shown[$key] = $line; $timeline.Add(("+{0,3} s {1}" -f $at, $line.Trim())) }
        }
        Start-Sleep -Seconds 1
    }
    $judge.WaitForExit()
    $verdict = $judge.ExitCode
    ""
    "After $([int]((Get-Date) - $began).TotalSeconds) s:"
    Get-Content $verdictOut
    ""
    "What was written to you (nothing is marked read):"
    & $cf4 --project $project messages 2>&1 | Out-String
    "What the board showed, each time it changed:"
    $timeline
    ""
    "What is in the project's folder now:"
    Get-ChildItem $project | Select-Object Name, Length | Format-Table -AutoSize | Out-String
    $hello = Join-Path $project "hello.txt"
    if (Test-Path -LiteralPath $hello) { "hello.txt, its bytes: " + (([System.IO.File]::ReadAllBytes($hello) | ForEach-Object { "{0:x2}" -f $_ }) -join " ") }
    # What each terminal still running shows. A worker's terminal ends when its task is
    # accepted: it has nothing to show then.
    foreach ($name in @("w1", "chief")) {
        ""
        "What ${name}'s terminal shows now:"
        $screen = try { & $cf4 --project $project screen $name 2>$null | Out-String } catch { $null }
        if ($LASTEXITCODE -eq 0 -and $screen) { $screen } else { "  (no terminal is running)" }
    }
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
