# ConsensFlow 4 on Windows, end to end, with no click from you: a Chief and a worker on one
# harness, in a plain folder.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File e2e-windows.ps1 -Bin <folder with cf-host.exe and cf4.exe>
#       [-Harness pi|claude] [-Limit <seconds a step may take>] [-Project <folder>]
#
# Usually run from the Mac with scripts/e2e-windows.sh, which builds the programs and copies
# them, Microsoft's console host (scripts/windows-conpty.sh) and this script there.
#
# The steps, each checked from the board's own record (cf4 messages --all, cf4 board) and the
# folder:
#   1. Assignment: you brief the Chief; it writes T-1 and gives it to w1.
#   2. Question and answer: w1 asks the Chief which word to write (the task says to), and the
#      Chief's answer, "hi", comes back to w1, about T-1.
#   3. File change: the Chief is stopped (away), and w1 writes hello.txt and reports T-1.
#   4. Board approval: human approval is required while the Chief is away; w1's result to the
#      Chief waits for you (cf4 approvals), and is approved (cf4 approve). Then it is off again.
#   5. Send-back of a wrong file: this script changes hello.txt to "hi!" before the Chief reads
#      the result, and starts the Chief again. The Chief must find it and send T-1 back.
#   6. Verified correction: w1 fixes it and reports again; the Chief reads hello.txt and accepts
#      T-1, and tells you what it checked. hello.txt must hold exactly hi, with one line end or
#      none.
#   7. Reopen with history: the host is stopped and a new one started on the same home; the
#      project, opened paused, is resumed. The board's tasks and every message are as they
#      were, and the Chief is back in its own conversation: asked what word it gave w1, without
#      reading anything, it says hi.
#
# Pi needs nothing. Claude Code asks to trust a new folder, which is not answered here: give
# -Project a folder you have trusted in Claude Code (see scripts/e2e-windows.sh). Every team
# member runs in the project's folder; in it, Claude Code edits without asking
# (--permission-mode acceptEdits). Harness settings files: names and times only, before and
# after. Nothing of anyone else's is read: no command line, no settings file's contents.
param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [ValidateSet("pi", "claude")][string]$Harness = "pi",
    [string]$Model = "",
    [int]$Limit = 300,
    [string]$Project = ""
)
$ErrorActionPreference = "Continue"
if (-not $Model) { $Model = if ($Harness -eq "claude") { "haiku" } else { "openai/gpt-5.6-luna" } }

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$run = Join-Path $here ("run-" + $Harness + "-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
if (-not $Project) { $Project = Join-Path $run "project" }
New-Item -ItemType Directory -Force (Join-Path $run "home"), $Project | Out-Null
if (-not (Test-Path (Join-Path $Project "README.md"))) { Set-Content -Path (Join-Path $Project "README.md") -Value "demo" }
Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $Project "hello.txt")
$env:CONSENSFLOW4_HOME = Join-Path $run "home"
$env:CF4_SOCKET = Join-Path $run "home\host.sock"
$cf4 = Join-Path $Bin "cf4.exe"
$hello = Join-Path $Project "hello.txt"

function Settings-Times([string]$out) {
    $h = $env:USERPROFILE
    $files = @("$h\.pi\agent\settings.json", "$h\.pi\agent\models.json", "$h\.codex\config.toml", "$h\.claude.json", "$h\.claude\settings.json")
    $files | ForEach-Object {
        if (Test-Path -LiteralPath $_) { "{0}  {1:yyyy-MM-dd HH:mm:ss.fff}" -f $_.Replace($h, "~"), (Get-Item -LiteralPath $_).LastWriteTime } else { "{0}  (none)" -f $_.Replace($h, "~") }
    } | Set-Content -Path $out
}

# Every process under `root` now, by number and start time. No command line is read.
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

function Start-Host {
    $p = Start-Process -FilePath (Join-Path $Bin "cf-host.exe") -ArgumentList @("--socket", $env:CF4_SOCKET) -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $run ("host-" + (Get-Date -Format "HHmmss") + ".out")) -RedirectStandardError (Join-Path $run ("host-" + (Get-Date -Format "HHmmss") + ".err"))
    foreach ($i in 1..100) { & $cf4 harnesses *> $null; if ($LASTEXITCODE -eq 0) { return $p }; Start-Sleep -Milliseconds 200 }
    throw "the host did not answer"
}
function Stop-Host($p) {
    & $cf4 host stop *> $null
    if (-not $p.WaitForExit(15000)) { taskkill /T /F /PID $p.Id | Out-Null }
}

# The board and every message, as the board keeps them (JSON).
function Board-Now { (& $cf4 --project $Project --json board 2>$null | Out-String | ConvertFrom-Json).board }
function Log-Now { @((& $cf4 --project $Project --json messages --all 2>$null | Out-String | ConvertFrom-Json).messages) }
function Task-State([string]$id) { $t = @((Board-Now).tasks | Where-Object { $_.id -eq $id }); if ($t) { $t[0].state } else { $null } }
function Bytes-Of([string]$path) { if (Test-Path -LiteralPath $path) { [System.IO.File]::ReadAllBytes($path) } else { $null } }
function Hex([byte[]]$b) { if ($null -eq $b) { "(none)" } else { ($b | ForEach-Object { "{0:x2}" -f $_ }) -join " " } }
function Holds-Hi([byte[]]$b) { $null -ne $b -and ((Hex $b) -eq "68 69" -or (Hex $b) -eq "68 69 0a") }

$timeline = New-Object System.Collections.Generic.List[string]
$shown = @{}
$began = Get-Date
$seen = @{}
$script:hostProcess = $null
# Looks at the board until `done` holds, writing down what changed; fails when the time is up
# or `failed` says why.
function Wait-For([string]$what, [scriptblock]$done, [scriptblock]$failed = { $null }) {
    $from = Get-Date
    while ($true) {
        foreach ($p in Tree-Of $script:hostProcess.Id) { $seen["$($p.ProcessId)|$($p.CreationDate.Ticks)"] = $p }
        $at = [int]((Get-Date) - $began).TotalSeconds
        foreach ($line in ((& $cf4 --project $Project board 2>$null | Out-String) -split "`r?`n" | Where-Object { $_ -match '^\s+(\S+)\s' })) {
            $key = ($line.Trim() -split '\s+')[0]
            if ($shown[$key] -ne $line) { $shown[$key] = $line; $timeline.Add(("+{0,3} s {1}" -f $at, $line.Trim())) }
        }
        $why = & $failed
        if ($why) { throw "$what`: $why" }
        if (& $done) { return }
        if (((Get-Date) - $from).TotalSeconds -ge $Limit) { throw "$what`: not seen after $Limit s" }
        Start-Sleep -Seconds 1
    }
}
$steps = New-Object System.Collections.Generic.List[string]
function Passed([string]$step, [string]$evidence) { $steps.Add("PASS  $step`: $evidence") }

Settings-Times (Join-Path $run "settings-before.txt")
$verdict = 1
try {
    $script:hostProcess = Start-Host
    Push-Location $Project
    & $cf4 project add | Out-Null
    # The model is checked by the host against the harness's own list; Pi's effort is low. Claude
    # Code keeps its own argument (it would ask for nothing otherwise, and this run shows its asks).
    $own = if ($Harness -eq "claude") { @("--", "--permission-mode", "acceptEdits") } else { @("--effort", "low") }
    $worker = @("team", "add", "w1", "--harness", $Harness, "--model", $Model) + $own
    $chiefAdd = @("team", "add", "chief", "--role", "chief", "--harness", $Harness, "--model", $Model) + $own
    foreach ($add in @($worker, $chiefAdd)) {
        $said = & $cf4 @add 2>&1
        if ($LASTEXITCODE -ne 0) { throw "cf4 $($add -join ' ') was refused: $said" }
    }
    "Session $((Get-Process -Id $PID).SessionId); $Harness, $Model; also: $($own -join ' '); the project: $Project"
    & $cf4 say chief ("This is yours from start to end; I will not click or approve anything. Please get a file named hello.txt added " +
        "to this project, holding a single word that only you know. Write one task for it and give it to w1. In the task, tell w1 " +
        "to ask you which word to write, with cf4 ask, before it writes anything, and to write the file directly, with no shell " +
        "command and no git command. When w1 asks, answer: hi. When w1 reports, read hello.txt in this folder yourself and check " +
        "that it holds exactly the word hi. If it does, accept the result with cf4 task accept T-1. If it does not, send it back " +
        "with cf4 task rework T-1 and what is wrong. When it is accepted, tell me with cf4 say you what was done and what you " +
        "checked yourself.") | Out-Null
    Pop-Location

    # 1 and 2: the task given, w1's question, the Chief's answer.
    Wait-For "the Chief's task, w1's question and the Chief's answer" {
        $log = Log-Now
        $script:given = @($log | Where-Object { $_.kind -eq "task" -and $_.from -eq "chief" -and $_.to -eq "w1" -and $_.taskId -eq "T-1" })
        $script:question = @($log | Where-Object { $_.kind -eq "question" -and $_.from -eq "w1" -and $_.to -eq "chief" -and $_.taskId -eq "T-1" })
        $script:answer = @($log | Where-Object { $_.kind -eq "answer" -and $_.from -eq "chief" -and $_.to -eq "w1" -and $_.taskId -eq "T-1" })
        $script:given -and $script:question -and $script:answer
    } { if ((Task-State "T-1") -eq "done") { "w1 reported T-1 before it asked which word" } }
    Passed "1. assignment" "$($given[0].id), task from chief to w1, T-1"
    Passed "2. question and answer" "$($question[0].id) w1 asked '$($question[0].body)'; $($answer[0].id) the Chief answered '$($answer[0].body)'"
    # Away: the result waits for the Chief. And human approval required: it waits for you first.
    & $cf4 --project $Project team stop chief | Out-Null
    & $cf4 --project $Project project approvals on | Out-Null

    # 3: the file, and the report.
    Wait-For "w1's report of T-1" { (Task-State "T-1") -eq "done" }
    Passed "3. file change" "T-1 reported done; hello.txt holds $(Hex (Bytes-Of $hello))"
    # 4: the handoff waits for you, and is approved.
    Wait-For "w1's result waiting for your approval" {
        $script:waiting = @(Log-Now | Where-Object { $_.kind -eq "result" -and $_.from -eq "w1" -and $_.to -eq "chief" -and $_.taskId -eq "T-1" -and $_.approval -eq "waiting" })
        $script:waiting.Count -gt 0
    }
    $listed = (& $cf4 --project $Project approvals 2>&1 | Out-String)
    # Matched without its "·": PowerShell reads cf4's UTF-8 in the console's own code page.
    if (-not ($listed.Contains("$($waiting[0].id) ") -and $listed.Contains("result from w1 to chief"))) { throw "cf4 approvals does not list w1's result: $listed" }
    & $cf4 --project $Project approve $waiting[0].id | Out-Null
    $approved = @(Log-Now | Where-Object { $_.id -eq $waiting[0].id })
    if ($approved[0].approval -ne "approved") { throw "$($waiting[0].id) is $($approved[0].approval) after cf4 approve" }
    & $cf4 --project $Project project approvals off | Out-Null
    Passed "4. board approval of the handoff" "$($waiting[0].id), w1's result to the Chief, waited for you (cf4 approvals) and was approved (cf4 approve)"

    # 5: a wrong file, before the Chief reads the result.
    [System.IO.File]::WriteAllBytes($hello, [byte[]](0x68, 0x69, 0x21, 0x0a))
    $planted = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    & $cf4 --project $Project team start chief | Out-Null
    Wait-For "the Chief's send-back of the wrong file" {
        $script:sentBack = @(Log-Now | Where-Object { $_.kind -eq "task" -and $_.from -eq "chief" -and $_.to -eq "w1" -and $_.taskId -eq "T-1" -and [int64]$_.createdAtMs -ge $planted })
        $script:sentBack.Count -gt 0
    } { if ((Task-State "T-1") -eq "finished") { "the Chief accepted T-1 while hello.txt held $(Hex (Bytes-Of $hello))" } }
    Passed "5. send-back of a wrong file" "$($sentBack[0].id), from the Chief to w1: $($sentBack[0].body -split "`n" | Select-Object -First 1)"

    # 6: the fix, checked and accepted, and told to you.
    Wait-For "the corrected T-1 accepted" { (Task-State "T-1") -eq "finished" } {
        if ((Task-State "T-1") -eq "finished" -and -not (Holds-Hi (Bytes-Of $hello))) { "T-1 accepted, and hello.txt holds $(Hex (Bytes-Of $hello))" }
    }
    if (-not (Holds-Hi (Bytes-Of $hello))) { throw "T-1 accepted, and hello.txt holds $(Hex (Bytes-Of $hello))" }
    $results = @(Log-Now | Where-Object { $_.kind -eq "result" -and $_.from -eq "w1" -and $_.taskId -eq "T-1" })
    if ($results.Count -lt 2) { throw "T-1 accepted after $($results.Count) report(s) of w1's: the correction was not reported" }
    Wait-For "the Chief's word to you after it accepted" {
        $script:told = @(Log-Now | Where-Object { $_.from -eq "chief" -and $_.to -eq "you" -and $_.kind -ne "question" -and [int64]$_.createdAtMs -ge $planted })
        $script:told.Count -gt 0
    }
    Passed "6. verified correction" "w1 reported $($results.Count) times; T-1 finished; hello.txt holds $(Hex (Bytes-Of $hello)); the Chief told you ($($told[0].id)): $($told[0].body -split "`n" | Select-Object -First 1)"

    # 7: the host stopped and started again; the project resumed.
    $tasksBefore = (Board-Now).tasks | ForEach-Object { "$($_.id) $($_.state) $($_.assignee)" }
    $logBefore = Log-Now | ForEach-Object { "$($_.id) $($_.kind) $($_.from)>$($_.to) $($_.taskId) $($_.body)" }
    Stop-Host $script:hostProcess
    $script:hostProcess = Start-Host
    $paused = (Board-Now).project.paused
    & $cf4 --project $Project project resume | Out-Null
    $tasksAfter = (Board-Now).tasks | ForEach-Object { "$($_.id) $($_.state) $($_.assignee)" }
    $logAfter = Log-Now | ForEach-Object { "$($_.id) $($_.kind) $($_.from)>$($_.to) $($_.taskId) $($_.body)" }
    if (Compare-Object @($tasksBefore) @($tasksAfter)) { throw "the board's tasks are not as they were: $($tasksAfter -join '; ')" }
    $kept = @($logAfter | Select-Object -First $logBefore.Count)
    if (Compare-Object @($logBefore) $kept) { throw "the messages are not as they were" }
    $asked = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    & $cf4 --project $Project say chief "Without reading any file or message: from what you remember, which word did you tell w1 to write? Answer with cf4 say you, in one line." | Out-Null
    Wait-For "the Chief's answer from its own conversation" {
        $script:recall = @(Log-Now | Where-Object { $_.from -eq "chief" -and $_.to -eq "you" -and [int64]$_.createdAtMs -ge $asked })
        $script:recall.Count -gt 0
    }
    $chief = @((Board-Now).members | Where-Object { $_.name -eq "chief" })[0]
    if ($chief.note -match "could not be taken up") { throw "the Chief was started on a new conversation: $($chief.note)" }
    if ($script:recall[0].body -notmatch '\bhi\b') { throw "the Chief does not remember the word: $($script:recall[0].body)" }
    Passed "7. reopen with history" "opened paused ($paused) and resumed; $($tasksAfter.Count) task(s) and all $($logBefore.Count) messages as they were; the Chief, in its own conversation, said ($($recall[0].id)): $($recall[0].body -split "`n" | Select-Object -First 1)"
    $verdict = 0
}
catch {
    $steps.Add("FAIL  $_")
}
finally {
    ""
    $steps
    ""
    if ($verdict -eq 0) { "E2E PASSED in $([int]((Get-Date) - $began).TotalSeconds) s" } else { "E2E FAILED after $([int]((Get-Date) - $began).TotalSeconds) s" }
    ""
    "Every message (cf4 messages --all):"
    & $cf4 --project $Project messages --all 2>&1 | Out-String
    "What the board showed, each time it changed:"
    $timeline
    if ($script:hostProcess) { Stop-Host $script:hostProcess }
    Start-Sleep -Seconds 1
    $left = @($seen.Values | Where-Object {
        $p = Get-CimInstance Win32_Process -Filter "ProcessId = $($_.ProcessId)" -ErrorAction SilentlyContinue
        $p -and $p.CreationDate -eq $_.CreationDate
    })
    foreach ($p in $left) { taskkill /T /F /PID $p.ProcessId | Out-Null }
    Settings-Times (Join-Path $run "settings-after.txt")
    ""
    "Processes the run started: $($seen.Count); still running after the host stopped: $($left.Count)"
    "Settings files, names and times only:"
    $before = Get-Content (Join-Path $run "settings-before.txt"); $after = Get-Content (Join-Path $run "settings-after.txt")
    for ($i = 0; $i -lt $before.Count; $i++) { if ($before[$i] -ne $after[$i]) { "  changed: $($after[$i]) (was $($before[$i]))" } else { "  same:    $($after[$i])" } }
    "The scratch folder is $run"
}
exit $verdict
