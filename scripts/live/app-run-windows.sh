# shellcheck shell=sh
# The Windows layer of scripts/live/app-run.sh, sourced by it when WINDOWS_HOST names a Windows
# machine in your ssh settings: the same run, in the ConsensFlow 4 window on that machine, driven
# from this Mac.
#
#   WINDOWS_HOST=zeewin2 scripts/live/app-run.sh pi
#
# It builds cf-desktop.exe (with the test door), cf-host.exe, cf4.exe and agent-desktop.exe here
# for 64-bit Windows with mingw-w64, and copies them, the manifest and third-party notices,
# WebView2Loader.dll, Microsoft's console host
# (scripts/live/windows-conpty.sh) and scripts/live/windows-app/*.ps1 into
# %LOCALAPPDATA%\Temp\cf4-win-app\bin there. Each run has a folder of its own beside it, with
# the window's home and the project.
#
# How the window is reached: ssh lands in the machine's session 0, where WebView2 cannot make the
# window's view ("Invalid window handle", HRESULT 0x80070578): the window needs the desktop. Once,
# on the Windows desktop, in PowerShell, start the agent that opens windows there when asked
# (scripts/live/windows-app/desktop-agent.ps1; it is copied there by the first run, which stops and
# says so when no agent is running):
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\cf4-win-app\bin\desktop-agent.ps1"
#
# Each window is asked of it by a file (scripts/live/windows-app/ask-open.ps1), and every press goes
# through the window's door, a named pipe (scripts/live/windows-app/door.ps1), from this Mac over ssh.
# The window is started as from Explorer, in its run's home rather than its own folder, and is
# not told where cf-host.exe is: it finds it beside itself. What differs from a double-click:
# the build has the test door, and the window is given its run's home and its door's name.
# The scripts set nothing on the machine beyond that folder: no scheduled task, no setting. The
# agent is started by the person on the desktop. In the runs of 2026-12-02 it was started from
# the Mac instead, by a one-run scheduled task (Register-ScheduledTask, interactive, for the
# signed-in account) deleted after the run; that is done only with the owner's yes.
#
# The harnesses' settings files there: names and times only, before and after the run
# (settings-before.txt, settings-after.txt in the run's out folder).

WIN=$WINDOWS_HOST
WTARGET=x86_64-pc-windows-gnu
WREL=$ROOT/target/$WTARGET/release
# A PowerShell command on the Windows machine; its output with Windows' line ends taken out, and
# its exit code kept: without pipefail a pipeline ends with its last command's code (tr's 0), and
# a host that was gone seemed to answer (scripts/live/tests/app-run-windows.sh). In a subshell, so
# pipefail holds for this pipeline only.
win() ( set -o pipefail; ssh -o BatchMode=yes "$WIN" "$1" | tr -d '\r' )

WBASE=$(win '(Join-Path $env:LOCALAPPDATA "Temp\cf4-win-app")') || true
[ -n "$WBASE" ] || { echo "$WIN does not answer over ssh" >&2; exit 2; }
WBIN=$WBASE\\bin
WRUN=$WBASE\\$(basename "$RUN")
PIPE=cf4-door-$(basename "$RUN" | tr -dc 'a-zA-Z0-9')
# printf, not echo: echo takes the \c of a Windows path as "say no more".
printf 'on %s: %s\n' "$WIN" "$WRUN"

case "$HARNESS" in
  # As scripts/live/e2e-windows.ps1 runs Pi: at low effort, picked in the form.
  pi) EFFORT=${EFFORT:-low} ;;
esac

build_all() (
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
  export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
  export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
  (cd "$ROOT" && cargo build -q --release --target "$WTARGET" -p cf-host -p cf4)
  sh "$ROOT/scripts/build-agent-desktop.sh" --target "$WTARGET" \
    --out "$WREL/agent-desktop.exe" --manifest "$WREL/agent-desktop.manifest.json"
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door \
    cargo build -q --release --target "$WTARGET" --features pages-inside,test-door)
)

# The harnesses' settings files on the machine: names and times only.
settings_times() {
  win '$h = $env:USERPROFILE; @("$h\.pi\agent\settings.json", "$h\.pi\agent\models.json", "$h\.codex\config.toml", "$h\.claude.json", "$h\.claude\settings.json") | ForEach-Object { if (Test-Path -LiteralPath $_) { "{0}  {1:yyyy-MM-dd HH:mm:ss.fff}" -f $_.Replace($h, "~"), (Get-Item -LiteralPath $_).LastWriteTime } else { "{0}  (none)" -f $_.Replace($h, "~") } }'
}

# The programs copied over, the run's folder made, and the project in it.
make_project() {
  win "New-Item -ItemType Directory -Force '$WBIN', '$WRUN\\home', '$WRUN\\project' | Out-Null"
  wbin=$(printf '%s' "$WBIN" | tr '\\' '/')
  scp -q "$WREL/cf-host.exe" "$WREL/cf4.exe" \
    "$WREL/agent-desktop.exe" "$WREL/agent-desktop.manifest.json" "$ROOT/THIRD_PARTY_NOTICES.md" \
    "$ROOT/apps/desktop/target/test-door/$WTARGET/release/cf-desktop.exe" \
    "$ROOT/apps/desktop/target/test-door/$WTARGET/release/WebView2Loader.dll" \
    "$ROOT/scripts/live/windows-app/door.ps1" "$ROOT/scripts/live/windows-app/ask-open.ps1" "$ROOT/scripts/live/windows-app/desktop-agent.ps1" "$WIN:$wbin/"
  . "$ROOT/scripts/live/windows-conpty.sh"
  put_conpty "$WIN" "$wbin" > /dev/null
  PROJECT=$WRUN\\project
  win "Set-Content -NoNewline -Path '$PROJECT\\README.md' -Value 'demo'"
  settings_times > "$OUT/settings-before.txt"
  win "(Get-Process -Id \$PID).SessionId" | sed 's/^/ssh session: /' >> "$OUT/where.txt"
  # Nothing names the host's program for the window: not the agent, nor the account's settings.
  win "'CF4_HOST_BIN for the account: ' + [string][Environment]::GetEnvironmentVariable('CF4_HOST_BIN', 'User') + '; for the machine: ' + [string][Environment]::GetEnvironmentVariable('CF4_HOST_BIN', 'Machine')" >> "$OUT/where.txt"
}
remove_project() {
  # The run's folder is kept there; what the team made in the project is brought here too (not a
  # dot folder, nor Python's caches); the settings' times are taken once.
  if [ ! -d "$OUT/project-at-end" ]; then
    scp -r -q "$WIN:$(printf '%s' "$PROJECT" | tr '\\' '/')" "$OUT/project-at-end" 2> /dev/null || true
    find "$OUT/project-at-end" -mindepth 1 \( -name '.*' -o -name __pycache__ \) -prune -exec rm -rf {} + 2> /dev/null || true
  fi
  [ -f "$OUT/settings-after.txt" ] || settings_times > "$OUT/settings-after.txt" 2> /dev/null || true
}

door() {
  line64=$(python3 -c 'import base64, json, sys; print(base64.b64encode(json.dumps({"js": sys.argv[1]}).encode()).decode())' "$1")
  ssh -o BatchMode=yes "$WIN" "powershell -NoProfile -ExecutionPolicy Bypass -File '$WBIN\\door.ps1' -Pipe $PIPE -Line64 $line64" \
    | tr -d '\r' | python3 -c 'import json, sys
text = sys.stdin.read().strip()
said = json.loads(text) if text else {"ok": False, "value": "no answer from the door"}
print(said["value"] if said.get("ok") else "FAILED: " + said.get("value", ""))
sys.exit(0 if said.get("ok") else 1)'
}

# cf4 there, on the run's home, in the project. Each argument goes over in single quotes.
cf() {
  args=""
  for a in "$@"; do args="$args '$(printf '%s' "$a" | sed "s/'/''/g")'"; done
  win "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \$env:CF4_SOCKET = '$WRUN\\home\\host.sock'; & '$WBIN\\cf4.exe' --project '$PROJECT'$args; exit \$LASTEXITCODE"
}

DESKTOP_AGENT='powershell -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\cf4-win-app\bin\desktop-agent.ps1"'
# The window, opened on the desktop by the agent there, with its door up.
open_window() {
  said=$(win "powershell -NoProfile -ExecutionPolicy Bypass -File '$WBIN\\ask-open.ps1' -HomeDir '$WRUN\\home' -Pipe $PIPE")
  case "$said" in
    "no agent"*) fail "no desktop agent runs on $WIN: once, on its desktop, in PowerShell: $DESKTOP_AGENT" ;;
  esac
  APP=$(printf '%s\n' "$said" | sed -n 's/^pid //p')
  log "window opened on the desktop: $(printf '%s' "$said" | tr '\n' ' ')"
  printf '%s\n' "$said" | sed -n 's/^session /window session: /p' >> "$OUT/where.txt"
  [ -n "$APP" ] || fail "the window opened no door: $said"
  # The host the window started, found by the window beside itself: its program's path.
  started=$(win "foreach (\$i in 1..40) { \$h = @(Get-CimInstance Win32_Process -Filter \"Name = 'cf-host.exe'\" | Where-Object { \$_.ParentProcessId -eq $APP }); if (\$h) { \$h | ForEach-Object { 'host ' + \$_.ProcessId + ' ' + \$_.ExecutablePath }; break }; Start-Sleep -Milliseconds 500 }")
  log "the window's host: ${started:-none seen}"
  printf 'window %s %s\n' "$APP" "${started:-started no host of its own (one was running)}" >> "$OUT/where.txt"
}
quit_window() {
  if [ -n "$APP" ]; then
    win "Stop-Process -Id $APP -Force -ErrorAction SilentlyContinue; foreach (\$i in 1..30) { if (-not (Get-Process -Id $APP -ErrorAction SilentlyContinue)) { break }; Start-Sleep -Milliseconds 300 }" > /dev/null || true
  fi
  APP=
}
stop_host() {
  win "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \$env:CONSENSFLOW4_HOME = '$WRUN\\home'; & '$WBIN\\cf4.exe' host stop; exit \$LASTEXITCODE"
}
# The host processes of this machine's bin folder, by the program's path (no command line read):
# a run's hosts, one at a time.
host_pids() {
  win "Get-CimInstance Win32_Process -Filter \"Name = 'cf-host.exe'\" | Where-Object { \$_.ExecutablePath -eq '$WBIN\\cf-host.exe' } | ForEach-Object { \$_.ProcessId }"
}
host_alive() { [ -n "$(win "if (Get-Process -Id $1 -ErrorAction SilentlyContinue) { 'yes' }")" ]; }
put_file() {
  b64=$(printf "$2" | base64)
  win "[IO.File]::WriteAllBytes('$PROJECT\\$1', [Convert]::FromBase64String('$b64'))"
}
# Python there is python: python3 is the Store's stand-in, which only says to install it.
PY=python
py_in_project() { win "Set-Location -LiteralPath '$PROJECT'; & $PY $*; exit \$LASTEXITCODE"; }
py_file_in_project() {
  b64=$(base64 < "$1" | tr -d '\n')
  win "[IO.File]::WriteAllBytes('$WRUN\\$(basename "$1")', [Convert]::FromBase64String('$b64'))" || return 1
  win "Set-Location -LiteralPath '$PROJECT'; & $PY -I '$WRUN\\$(basename "$1")'; exit \$LASTEXITCODE"
}
get_file() {
  win "[Convert]::ToBase64String([IO.File]::ReadAllBytes('$PROJECT\\$1'))" | tr -d '\n' | base64 -d
}
