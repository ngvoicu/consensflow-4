# ConsensFlow 4 on Windows: does a harness's status reach the terminal layer through ConPTY?
# One harness in one terminal (cf-panes, crates/cf-panes/examples/conpty_probe.rs), in a new
# scratch folder; when it reports idle, one line is typed to it (as the board types its line):
# "Write a file named hi.txt containing the single word hi, then stop." What it reported, in
# order, is printed, and whether hi.txt was written.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File status-check-windows.ps1 -Harness agy|claude|grok|muse
#     [-Conpty system]   use Windows' own ConPTY instead of the newer one beside the probe
#
# Usually set up from the Mac with scripts/live/status-check-windows.sh, which builds the probe and
# copies it, Microsoft's newer ConPTY and this script to the Windows machine.
#
# The folder is trusted for this launch only: agy by a settings file of this launch's
# (--settings, never saved), Muse Code by --trust-workspace, Grok Build by GROK_FOLDER_TRUST=0 in
# this launch's environment (its --trust is saved). Claude Code has no such flag: in a
# new folder its first report is its own question, "trust this folder", which is not answered
# here. agy, Muse Code and Grok Build run without asking before each step (agy
# --dangerously-skip-permissions, Muse Code --approval-mode never, Grok Build --permission-mode
# bypassPermissions), in the scratch folder only. Grok Build reports its status to a terminal it
# takes for Rex, and its effort goes by GROK_CONFIG, as its --effort is saved.
# Harness settings files: names and times only, before and after.
param(
    [Parameter(Mandatory = $true)][ValidateSet("agy", "claude", "grok", "muse")][string]$Harness,
    [ValidateSet("beside", "system")][string]$Conpty = "beside",
    [int]$Seconds = 120
)
$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$probeDir = if ($Conpty -eq "beside") { Join-Path $here "beside" } else { Join-Path $here "system" }
$run = Join-Path $here ("run-" + $Harness + "-" + $Conpty + "-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
$work = Join-Path $run "work"
New-Item -ItemType Directory -Force $work | Out-Null

function Settings-Times {
    $h = $env:USERPROFILE
    $roots = @("$h\.gemini", "$h\.agy", "$env:APPDATA\agy", "$env:LOCALAPPDATA\agy", "$h\.claude", "$h\.codex", "$h\.pi", "$h\.grok", "$h\.muse", "$env:APPDATA\muse", "$env:LOCALAPPDATA\muse")
    $files = foreach ($r in $roots) { if (Test-Path $r) { Get-ChildItem $r -Recurse -Depth 2 -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -match '^(settings|config).*\.(json|toml|yaml|yml)$' } } }
    $files += Get-Item "$h\.claude.json" -ErrorAction SilentlyContinue
    $files | Sort-Object FullName | ForEach-Object { "{0:yyyy-MM-dd HH:mm:ss.fff}  {1}" -f $_.LastWriteTime, $_.FullName.Replace($h, "~") }
}

$program, $harnessArgs = switch ($Harness) {
    "agy" {
        $settings = Join-Path $run "agy.settings.json"
        @{ trustedWorkspaces = @($work) } | ConvertTo-Json -Compress | Set-Content -Encoding ascii $settings
        (Get-Command agy -ErrorAction Stop).Source, @("--settings", $settings, "--dangerously-skip-permissions", "--model", "gemini-4-hydrogen-low")
    }
    "claude" { (Get-Command claude -ErrorAction Stop).Source, @("--model", "haiku") }
    "grok" {
        $env:GROK_FOLDER_TRUST = "0"; $env:REX_SESSION = "cf4"; $env:REX_BLOCK = "cf4"
        $env:GROK_CONFIG = '{"models":{"default_reasoning_effort":"low"}}'
        (Get-Command grok -ErrorAction Stop).Source, @("--no-auto-update", "--no-leader", "--permission-mode", "bypassPermissions")
    }
    "muse" {
        $bin = Get-ChildItem (Split-Path -Parent (Get-Command muse -ErrorAction Stop).Source) -Filter "muse-bin-*.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        $bin.FullName, @("--trust-workspace", "--approval-mode", "never")
    }
}

$before = Settings-Times
Set-Location $work
"Session $((Get-Process -Id $PID).SessionId); $Harness ($program); ConPTY: $Conpty"
& (Join-Path $probeDir "conpty_probe.exe") (Join-Path $run "probe") $Seconds --say-after-idle "Write a file named hi.txt containing the single word hi, then stop." --stop-on-done -- $program @harnessArgs *> (Join-Path $run "probe.console.txt")
$after = Settings-Times
""
Get-Content (Join-Path $run "probe\summary.txt")
""
"What it reported, with the time from its start:"
Get-Content (Join-Path $run "probe\status.log") | Select-Object -Skip 1
""
$hi = Join-Path $work "hi.txt"
if (Test-Path $hi) { "hi.txt, its bytes: " + (([System.IO.File]::ReadAllBytes($hi) | ForEach-Object { "{0:x2}" -f $_ }) -join " ") } else { "hi.txt: not written" }
"Settings files, names and times only:"
for ($i = 0; $i -lt [Math]::Max($before.Count, $after.Count); $i++) { if ($before[$i] -ne $after[$i]) { "  changed: $($after[$i]) (was $($before[$i]))" } else { "  same:    $($after[$i])" } }
"The run's folder: $run"
