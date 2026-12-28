#!/bin/sh
# The in-app updater of the Windows app, end to end (UPD-22), live on a Windows machine reached
# over ssh: a real per-user NSIS setup (scripts/windows-installer.nsi), the single-file
# portable.exe (scripts/windows-portable.nsi) and portable.zip, all built here with the
# `test-door` feature, run in the machine's interactive session (session 1, where WebView2 makes
# its view), fed by a loopback HTTPS server on that machine with a throwaway TLS root and a
# throwaway Ed25519 feed key, and driven through the windows' own doors and buttons.
#
#   WINDOWS_HOST=zeewin2 scripts/live/test-updater-windows.sh [--keep]
#
#   --keep        keep the run's folders here and there (they are kept anyway when a scenario
#                 fails); processes, the scheduled task, registry and shortcuts are always restored
#   BUILD=0       use what target/updater-e2e-win already holds
#   WINDOWS_HOST  the ssh name of the Windows machine (default zeewin2)
#   PYTHON_WIN    Python there (default C:\Python314\python.exe)
#   MAKENSIS / NSISDIR  a makensis to use; without one on PATH, Homebrew's bottle is unpacked
#                 into target/updater-e2e-win/nsis (nothing is installed)
#
# Scenarios, each PASS or the run stops:
#   r   (bonus) a feed whose signature was tampered with, then a setup whose bytes differ from
#       the feed's SHA-256: both refused, no .part left, the install folder untouched
#   a   a protocol-compatible update through the window's banner buttons: setup.exe
#       /S /KEEP_HOST /RELAUNCH /D=<folder with spaces>; the old window ends, the new marker is
#       in place, a new window (new pid, session 1), and the host started before the update
#       still runs, from <home>\runtime\4.0.0-alpha.6-<12 hex>\cf-host.exe
#   c   a portable.zip window on its own home, started before (a), still runs after (a) and (b)
#   b   a protocol-incompatible update through "Pause projects, update & restart": the open
#       project paused and the host stopped, the setup run without /KEEP_HOST, a new window and
#       a new host from a new runtime slot (a cf-host.exe with other bytes), the old slot pruned,
#       the project resumed, the resume marker consumed, its conversation row unchanged
#   d   portable.zip and portable.exe offer only the download page ("Portable", "Open download
#       page", no "Download update"); portable.exe names itself (CF4_PORTABLE_EXE), prunes a
#       stale extract folder of its own and leaves a foreign one alone
#
# Isolation there: everything lives in %LOCALAPPDATA%\Temp\cf4-upd-win-<random>. The windows run
# with CONSENSFLOW4_HOME, HOME and their door inside it, are built with
# CF4_HOME_FOLDER=.consensflow4-updater-e2e and bundle ID dev.ngvoicu.consensflow4.updater-e2e,
# so %USERPROFILE%\.consensflow4 and the harnesses' settings are not used. What the setup writes
# outside that folder (HKCU\Software\ConsensFlow4, its Uninstall key, the Start menu folder and
# the desktop shortcut) is saved first and put back as it was; portable.exe's
# %LOCALAPPDATA%\ConsensFlow4\portable keeps whatever it held before. The windows are started in
# session 1 by scripts/live/windows-app/updater-agent.ps1, started by a one-run scheduled task that is
# unregistered as soon as the agent answers. No team member is ever started: no model is called.
#
# On exit, whatever the outcome: the agent is told to stop, every process run from the run's
# folder or its portable extract folder is ended (never by name alone), the task is removed if
# it is still there, the registry and shortcuts are restored, the run's portable folders and the
# window's WebView2 folders removed, and the run's folder removed unless kept.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
KEEP=0
for arg in "$@"; do
  case "$arg" in
    --keep) KEEP=1 ;;
    -h|--help) sed -n '2,50p' "$0"; exit 0 ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

WIN=${WINDOWS_HOST:-zeewin2}
PYTHON_WIN=${PYTHON_WIN:-'C:\Python314\python.exe'}
BUNDLE_ID=dev.ngvoicu.consensflow4.updater-e2e
APP_NAME="ConsensFlow 4"
HOME_FOLDER=.consensflow4-updater-e2e
BUILD_DIR="$ROOT/target/updater-e2e-win"
WTARGET=x86_64-pc-windows-gnu
REL="$BUILD_DIR/$WTARGET/release"
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
[ -n "$VERSION" ] || { echo "no workspace version in Cargo.toml" >&2; exit 2; }
DESKTOP_VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/apps/desktop/Cargo.toml" | head -1)
V_A=4.0.0-alpha.98   # scenario a: compatible
V_B=4.0.0-alpha.99   # scenario b: incompatible, another cf-host.exe
V_R=4.0.0-alpha.96   # scenario r: bytes that do not match the feed
REV_SHORT=e2e1234    # portable.exe's revision
STALE=4.0.0-alpha.0-deadbeef
FOREIGN=keep-me-foreign

T=$(mktemp -d /tmp/cf4-upd-win.XXXXXX)
T=$(cd "$T" && pwd -P)
LOGS="$T/logs"
mkdir -p "$LOGS" "$T/keys" "$T/tls" "$T/stage" "$T/pkg" "$T/feeds" "$T/www" "$T/bin"
STEPS="$LOGS/steps.log"
STARTED=$(date +%s)
FAILED=0
SUMMARY=""
RAND=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
TASK_NAME="cf4-upd-win-$RAND"
W=""             # the run's folder there, once known
REMOTE_READY=0   # the folder exists there
SSH_CTL="$T/ssh"

say() { printf '%s\n' "$*" | tee -a "$STEPS"; }
fail() {
  FAILED=1
  printf 'FAIL: %s\n' "$*" >> "$STEPS"
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}
pass() { say "PASS: $*"; }
elapsed() { echo $(($(date +%s) - $1)); }
record() { SUMMARY="$SUMMARY
$1"; }

# ---- ssh and PowerShell there. ----------------------------------------------------------------
# One connection for the whole run. PowerShell 5.1 is the machine's ssh shell: every script goes
# over as -EncodedCommand (UTF-16LE, base64), so no quoting between here, ssh and PowerShell
# changes it.
ssh_w() { ssh -n -o BatchMode=yes -o ConnectTimeout=15 -o ControlMaster=auto -o ControlPath="$SSH_CTL" -o ControlPersist=600 "$WIN" "$@"; }
scp_w() { scp -q -o BatchMode=yes -o ControlMaster=auto -o ControlPath="$SSH_CTL" -o ControlPersist=600 "$@"; }
psq() { printf '%s' "$1" | sed "s/'/''/g"; }
# A Windows path as scp names it there.
fwd() { printf '%s' "$1" | tr '\\' '/'; }
PS_GLOBALS=""
# rps [NAME=value]... <<'PS' ... PS: the script read from stdin, run there, with $NAME set to each
# value (as a PowerShell string) and the run's paths ($W, $INSTDIR, ...) set. Its output, with
# Windows' line ends taken out; its exit code kept (3 for an error it did not catch).
# A script whose output is captured is put in a function of its own (ps_*), never in a
# heredoc inside $( ): macOS's /bin/sh (bash 3.2) parses such a heredoc's backticks and quotes.
rps() {
  script='$ProgressPreference = "SilentlyContinue"
$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
'"$PS_GLOBALS"
  for kv in "$@"; do
    script="$script
\$${kv%%=*} = '$(psq "${kv#*=}")'"
  done
  script="$script
try {
$(cat)
} catch {
  [Console]::Out.WriteLine('PSERROR: ' + (\$_ | Out-String).Trim())
  exit 3
}"
  enc=$(printf '%s' "$script" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')
  # shellcheck disable=SC3040
  ( set -o pipefail; ssh_w "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $enc" | tr -d '\r' )
}

# ---- Cleanup. ---------------------------------------------------------------------------------
remote_cleanup() {
  rps KEEPW="$1" <<'PS'
$asks = Join-Path $W "asks"
if (Test-Path -LiteralPath $asks) { Set-Content -Path (Join-Path $asks "stop") -Value "stop" }
# Only processes run from the run's folder or its portable extract folder, never by name alone.
$prefixes = @(($W.TrimEnd('\') + '\'), ($EXTRACT.TrimEnd('\') + '\'))
function Ours {
  @(Get-CimInstance Win32_Process | Where-Object {
    $path = [string]$_.ExecutablePath
    $path -and @($prefixes | Where-Object { $path.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
  })
}
# The windows first: a window would start its host again.
foreach ($p in @(Ours | Where-Object { $_.Name -eq "cf-desktop.exe" })) { "ending " + $p.ProcessId + " " + $p.Name; Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep -Milliseconds 800
# Then the hosts of the run's homes, asked to stop by their own cf4.
$cf4 = Join-Path $W "bin\cf4.exe"
if (Test-Path -LiteralPath $cf4) {
  foreach ($h in @($HN, $HZ, $HE)) {
    if (Test-Path -LiteralPath $h) {
      $env:CONSENSFLOW4_HOME = $h; $env:HOME = Join-Path $W "userhome"
      $ErrorActionPreference = "Continue"
      $null = & $cf4 host stop 2>&1
      $ErrorActionPreference = "Stop"
    }
  }
}
# Whatever of the run still runs (a host that did not answer, its consoles).
foreach ($round in 1..3) {
  $ours = Ours
  if ($ours.Count -eq 0) { break }
  foreach ($p in $ours) { "ending " + $p.ProcessId + " " + $p.Name; Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 800
}
# The HTTPS server and the agent: by the pids they wrote, checked to be Python and PowerShell.
foreach ($f in @("server.pid", "asks\agent.alive")) {
  $pf = Join-Path $W $f
  if (Test-Path -LiteralPath $pf) {
    $n = [int](((Get-Content -LiteralPath $pf -TotalCount 1) -split " ")[0])
    $p = Get-Process -Id $n -ErrorAction SilentlyContinue
    if ($p -and ($p.ProcessName -eq "python" -or $p.ProcessName -eq "powershell")) {
      if ($f -like "asks*") { foreach ($i in 1..20) { if (-not (Get-Process -Id $n -ErrorAction SilentlyContinue)) { break }; Start-Sleep -Milliseconds 250 } }
      if (Get-Process -Id $n -ErrorAction SilentlyContinue) { "ending " + $n + " " + $p.ProcessName; Stop-Process -Id $n -Force -ErrorAction SilentlyContinue }
    }
  }
}
if (Get-ScheduledTask -TaskName $TASK -ErrorAction SilentlyContinue) { Unregister-ScheduledTask -TaskName $TASK -Confirm:$false; "task removed: $TASK" }
# The registry and the shortcuts, as they were.
$taken = Test-Path -LiteralPath (Join-Path $BK "taken")
if ($taken) {
  foreach ($k in @(@("app", "HKCU\Software\ConsensFlow4"), @("uninst", "HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4"))) {
    $file = Join-Path $BK ($k[0] + ".reg")
    if (Test-Path -LiteralPath ("Registry::" + $k[1])) { Remove-Item -Recurse -Force -LiteralPath ("Registry::" + $k[1]) }
    if (Test-Path -LiteralPath $file) {
      $ErrorActionPreference = "Continue"; $null = & reg.exe import $file 2>&1; $ErrorActionPreference = "Stop"
      "restored " + $k[1] + " (reg import exit " + $LASTEXITCODE + ")"
    }
  }
  $sm = Join-Path ([Environment]::GetFolderPath("Programs")) "ConsensFlow 4"
  if (Test-Path -LiteralPath $sm) { Remove-Item -Recurse -Force -LiteralPath $sm }
  if (Test-Path -LiteralPath (Join-Path $BK "startmenu")) { Copy-Item -Recurse -LiteralPath (Join-Path $BK "startmenu") -Destination $sm; "restored $sm" }
  $dk = Join-Path ([Environment]::GetFolderPath("Desktop")) "ConsensFlow 4.lnk"
  if (Test-Path -LiteralPath $dk) { Remove-Item -Force -LiteralPath $dk }
  if (Test-Path -LiteralPath (Join-Path $BK "desktop.lnk")) { Copy-Item -LiteralPath (Join-Path $BK "desktop.lnk") -Destination $dk; "restored $dk" }
  # portable.exe's folder: only what this run put there.
  $before = @(Get-Content -LiteralPath (Join-Path $BK "portable-before.txt"))
  foreach ($name in @((Split-Path -Leaf $EXTRACT), $STALE, ($STALE + ".pruning"), $FOREIGN)) {
    $p = Join-Path $PROOT $name
    if (($before -notcontains $name) -and (Test-Path -LiteralPath $p)) {
      foreach ($i in 1..20) { try { Remove-Item -Recurse -Force -LiteralPath $p; break } catch { Start-Sleep -Milliseconds 500 } }
    }
  }
  if ($before -contains "<no portable folder>") {
    $cf = Split-Path -Parent $PROOT
    if ((Test-Path -LiteralPath $PROOT) -and @(Get-ChildItem -Force -LiteralPath $PROOT).Count -eq 0) { Remove-Item -Force -LiteralPath $PROOT }
    if ((Test-Path -LiteralPath $cf) -and @(Get-ChildItem -Force -LiteralPath $cf).Count -eq 0) { Remove-Item -Force -LiteralPath $cf }
  }
  # The window's WebView2 data, under this test's own bundle ID, when this run made it.
  foreach ($r in @(@("local", $env:LOCALAPPDATA), @("roaming", $env:APPDATA))) {
    $d = Join-Path $r[1] $BUNDLE
    if ((Test-Path -LiteralPath $d) -and -not (Test-Path -LiteralPath (Join-Path $BK ("had-" + $r[0])))) {
      foreach ($i in 1..30) { try { Remove-Item -Recurse -Force -LiteralPath $d; break } catch { Start-Sleep -Milliseconds 500 } }
    }
  }
}
Start-Sleep -Milliseconds 500
$left = @(Ours | ForEach-Object { "" + $_.ProcessId + " " + $_.Name })
if ($KEEPW -ne "1") {
  foreach ($i in 1..30) { try { Remove-Item -Recurse -Force -LiteralPath $W; break } catch { Start-Sleep -Milliseconds 500 } }
  if (Test-Path -LiteralPath $W) { "WARNING: could not remove $W" }
}
if ($left.Count -gt 0) { "WARNING: processes still running: " + ($left -join ", ") }
PS
}
cleanup() {
  status=$?
  set +e
  if [ "$REMOTE_READY" = 1 ]; then
    keepw=0
    { [ "$status" -ne 0 ] || [ "$FAILED" -ne 0 ] || [ "$KEEP" -eq 1 ]; } && keepw=1
    say "cleanup on $WIN"
    remote_cleanup "$keepw" 2>&1 | tee -a "$STEPS"
    [ "$keepw" = 1 ] && printf 'kept there: %s\n' "$W"
  fi
  ssh -o ControlPath="$SSH_CTL" -O exit "$WIN" > /dev/null 2>&1
  if [ "$status" -ne 0 ] || [ "$FAILED" -ne 0 ]; then
    echo "FAILED (exit $status) after $(elapsed "$STARTED")s; the run's folder is kept: $T" >&2
  elif [ "$KEEP" -eq 1 ]; then
    echo "kept: $T"
  else
    rm -rf "${T:?}"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

say "run: $T on $WIN"
say "version installed: $VERSION (cf-desktop $DESKTOP_VERSION)"
[ "$DESKTOP_VERSION" = "$VERSION" ] || fail "apps/desktop is $DESKTOP_VERSION, the workspace $VERSION"

# ---- makensis. ---------------------------------------------------------------------------------
if [ -n "${MAKENSIS:-}" ]; then
  :
elif command -v makensis > /dev/null 2>&1; then
  MAKENSIS=$(command -v makensis)
else
  NSIS_ROOT="$BUILD_DIR/nsis"
  MAKENSIS=$(find "$NSIS_ROOT" -path '*/bin/makensis' -type f 2> /dev/null | head -1)
  if [ -z "$MAKENSIS" ]; then
    command -v brew > /dev/null 2>&1 || fail "no makensis, and no Homebrew to fetch its bottle (set MAKENSIS=)"
    say "unpacking Homebrew's makensis bottle into $NSIS_ROOT"
    HOMEBREW_NO_AUTO_UPDATE=1 brew fetch --force-bottle makensis > "$LOGS/brew-fetch.log" 2>&1 || fail "brew fetch makensis (see $LOGS/brew-fetch.log)"
    mkdir -p "$NSIS_ROOT"
    tar -xzf "$(brew --cache --force-bottle makensis)" -C "$NSIS_ROOT"
    MAKENSIS=$(find "$NSIS_ROOT" -path '*/bin/makensis' -type f | head -1)
  fi
  [ -n "$MAKENSIS" ] || fail "no makensis in $NSIS_ROOT"
  : "${NSISDIR:=$(cd "$(dirname "$MAKENSIS")/../share/nsis" && pwd)}"
fi
[ -n "${NSISDIR:-}" ] && export NSISDIR
"$MAKENSIS" -VERSION > /dev/null 2>&1 || fail "$MAKENSIS does not run"
say "makensis: $MAKENSIS ($("$MAKENSIS" -VERSION))"

# ---- Build. -----------------------------------------------------------------------------------
if [ "${BUILD:-1}" != 0 ]; then
  command -v x86_64-w64-mingw32-gcc > /dev/null 2>&1 || fail "x86_64-w64-mingw32-gcc not found (install mingw-w64)"
  say "building for $WTARGET (CARGO_TARGET_DIR=$BUILD_DIR, release, features pages-inside,test-door)"
  t0=$(date +%s)
  export CF4_HOME_FOLDER="$HOME_FOLDER"
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"
  export CC_x86_64_pc_windows_gnu="${CC_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-gcc}"
  export AR_x86_64_pc_windows_gnu="${AR_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-ar}"
  (cd "$ROOT" && CARGO_TARGET_DIR="$BUILD_DIR" cargo build -q --release --target "$WTARGET" -p cf-host -p cf4 --bin cf-host --bin cf4)
  # This Mac's cf-host, for the feed key and the feeds.
  (cd "$ROOT" && CARGO_TARGET_DIR="$BUILD_DIR" cargo build -q -p cf-host --bin cf-host)
  (cd "$ROOT/apps/ui" && pnpm build > "$LOGS/ui-build.log" 2>&1) || fail "pnpm build (see $LOGS/ui-build.log)"
  TAURI_CONFIG=$(python3 - "$ROOT/apps/desktop/tauri.conf.json" "$APP_NAME" "$BUNDLE_ID" <<'EOF'
import json, sys
conf = json.load(open(sys.argv[1]))
windows = conf["app"]["windows"]
for w in windows:
    w["title"] = sys.argv[2]
print(json.dumps({"productName": sys.argv[2], "identifier": sys.argv[3], "app": {"windows": windows}}))
EOF
)
  export TAURI_CONFIG
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR="$BUILD_DIR" cargo build -q --release --target "$WTARGET" --features pages-inside,test-door)
  unset TAURI_CONFIG CF4_HOME_FOLDER
  sh "$ROOT/scripts/build-agent-desktop.sh" --target "$WTARGET" --target-dir "$BUILD_DIR/agent-desktop" \
    --out "$REL/agent-desktop.exe" --manifest "$REL/agent-desktop.manifest.json"
  say "built in $(elapsed "$t0")s"
fi
for bin in cf-desktop.exe cf-host.exe cf4.exe WebView2Loader.dll agent-desktop.exe agent-desktop.manifest.json; do
  [ -f "$REL/$bin" ] || fail "no $REL/$bin (run without BUILD=0)"
done
[ -x "$BUILD_DIR/debug/cf-host" ] || fail "no $BUILD_DIR/debug/cf-host (run without BUILD=0)"
CFHOST="$BUILD_DIR/debug/cf-host"
for program in cf-desktop.exe cf-host.exe cf4.exe; do
  strings "$REL/$program" | grep -q "$HOME_FOLDER" || fail "$program was not built with CF4_HOME_FOLDER=$HOME_FOLDER"
done
strings "$REL/cf-desktop.exe" | grep -q "$BUNDLE_ID" || fail "cf-desktop.exe does not carry $BUNDLE_ID"

# ---- What is installed: the stages, the setups, portable.exe and portable.zip. ----------------
BASE="$T/stage/base"
mkdir -p "$BASE"
cp "$REL/cf-desktop.exe" "$REL/cf-host.exe" "$REL/cf4.exe" "$REL/WebView2Loader.dll" "$BASE/"
cp "$REL/agent-desktop.exe" "$REL/agent-desktop.manifest.json" "$ROOT/THIRD_PARTY_NOTICES.md" "$BASE/"
(cd "$ROOT" && cargo build -q -p cf-conpty) || fail "cargo build -p cf-conpty"
"$ROOT/target/debug/cf-conpty" --cache "$ROOT/.cache/conpty" --into "$BASE" \
  --seed "${CONPTY_SEED:-$ROOT/../consensflow/app/.cache/microsoft.windows.console.conpty.1.25.260930003.nupkg}" \
  > "$LOGS/conpty.log" 2>&1 || fail "cf-conpty (see $LOGS/conpty.log)"
REVISION=$(git -C "$ROOT" rev-parse HEAD)
COUNT=$(git -C "$ROOT" rev-list --count HEAD)
# make_stage <version> [overlay]: the base files, a cf-host.exe with bytes appended when asked
# (a PE file ignores what follows its sections: another SHA-256, the same program), a marker
# naming the version, and RELEASE-INFO.json.
make_stage() {
  dir="$T/stage/$1"
  rm -rf "$dir"; cp -R "$BASE" "$dir"
  if [ -n "${2:-}" ]; then printf '%s\n' "$2" >> "$dir/cf-host.exe"; fi
  printf '%s\n' "$1" > "$dir/e2e-marker.txt"
  python3 - "$dir" "$1" "$COUNT" "$REVISION" "$HOME_FOLDER" "$BUNDLE_ID" <<'EOF'
import hashlib, json, os, sys
d, version, count, revision, home_folder, bundle_id = sys.argv[1:]
files = []
for name in sorted(os.listdir(d)):
    p = os.path.join(d, name)
    if os.path.isfile(p) and name != "RELEASE-INFO.json":
        data = open(p, "rb").read()
        files.append({"name": name, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)})
json.dump({"product": "ConsensFlow 4", "bundleId": bundle_id, "version": version, "commitCount": int(count),
           "revision": revision, "target": "windows-x64", "homeFolder": home_folder, "files": files},
          open(os.path.join(d, "RELEASE-INFO.json"), "w"), indent=2)
EOF
}
# Matches apps/desktop/src/machines.rs (runtime_file_names + format_runtime_slot_name):
# first 12 hex chars of SHA-256 over "<name>\0<len>\0<sha256>\n" for all 8 staged runtime files.
slot_sha12() {
  python3 - "$1" <<'PY'
import hashlib, os, sys
stage_dir = sys.argv[1]
names = ("cf-host.exe", "cf4.exe", "agent-desktop.exe", "agent-desktop.manifest.json",
         "THIRD_PARTY_NOTICES.md", "conpty.dll", "OpenConsole.exe", "OpenConsole-LICENSE.txt")
lines = []
for name in names:
    path = os.path.join(stage_dir, name)
    if not os.path.isfile(path):
        sys.exit(f"missing required runtime payload file: {path}")
    h = hashlib.sha256()
    size = 0
    with open(path, "rb") as fh:
        while True:
            chunk = fh.read(32 * 1024)
            if not chunk:
                break
            h.update(chunk)
            size += len(chunk)
    lines.append(f"{name}\0{size}\0{h.hexdigest()}\n")
print(hashlib.sha256("".join(lines).encode("utf-8")).hexdigest()[:12])
PY
}
# The setup of the real installer, with one section after it that puts the marker in place.
cat > "$T/stage/e2e-installer.nsi" <<EOF
; scripts/live/test-updater-windows.sh: scripts/windows-installer.nsi as it is, and the run's marker.
!include "$ROOT/scripts/windows-installer.nsi"
Section "-e2e marker"
  SetOutPath "\$INSTDIR"
  File "\${STAGE_DIR}/e2e-marker.txt"
SectionEnd
EOF
make_setup() {
  out="$T/pkg/ConsensFlow4-$1-x64-setup.exe"
  "$MAKENSIS" -V2 -DVERSION="$1" -DSTAGE_DIR="$T/stage/$1" -DOUT_FILE="$out" \
    -DICON_FILE="$ROOT/apps/desktop/icons/icon.ico" "$T/stage/e2e-installer.nsi" >> "$LOGS/makensis.log" 2>&1 ||
    fail "makensis setup $1 (see $LOGS/makensis.log)"
  printf '%s\n' "$out"
}
say "assembling the stages, setups, portable.exe and portable.zip"
t0=$(date +%s)
make_stage "$VERSION"
make_stage "$V_A"
make_stage "$V_B" "CF4-UPDATER-E2E-OVERLAY $V_B $RAND"
HEX_OLD=$(slot_sha12 "$T/stage/$VERSION")
HEX_NEW=$(slot_sha12 "$T/stage/$V_B")
[ "$HEX_OLD" != "$HEX_NEW" ] || fail "the overlaid runtime payload has the same slot SHA-256 prefix"
[ "$(slot_sha12 "$T/stage/$V_A")" = "$HEX_OLD" ] || fail "$V_A's runtime payload differs from $VERSION's"
SETUP_BASE=$(make_setup "$VERSION")
SETUP_A=$(make_setup "$V_A")
SETUP_B=$(make_setup "$V_B")
# r: a setup named for its own version; the feed pins these bytes, the server sends others.
SETUP_R="$T/pkg/ConsensFlow4-$V_R-x64-setup.exe"
cp "$SETUP_A" "$SETUP_R"
PORTABLE_EXE_NAME="ConsensFlow4-$VERSION-x64-portable.exe"
"$MAKENSIS" -V2 -DVERSION="$VERSION" -DREV_SHORT="$REV_SHORT" -DSTAGE_DIR="$T/stage/$VERSION" \
  -DOUT_FILE="$T/pkg/$PORTABLE_EXE_NAME" -DICON_FILE="$ROOT/apps/desktop/icons/icon.ico" \
  "$ROOT/scripts/windows-portable.nsi" >> "$LOGS/makensis.log" 2>&1 || fail "makensis portable (see $LOGS/makensis.log)"
mkdir -p "$T/stage/zip/ConsensFlow4"
cp "$T/stage/$VERSION/"* "$T/stage/zip/ConsensFlow4/"
rm -f "$T/stage/zip/ConsensFlow4/e2e-marker.txt"
PORTABLE_ZIP_NAME="ConsensFlow4-$VERSION-x64-portable.zip"
(cd "$T/stage/zip" && zip -q -r "$T/pkg/$PORTABLE_ZIP_NAME" ConsensFlow4)
say "stages and packages in $(elapsed "$t0")s: runtime slots $VERSION-$HEX_OLD (base, $V_A) and $VERSION-$HEX_NEW ($V_B)"
ls -l "$T/pkg" >> "$LOGS/packages.txt"

# ---- Keys and TLS. ----------------------------------------------------------------------------
"$CFHOST" release keygen --out "$T/keys" > /dev/null
OPENSSL=/usr/bin/openssl
cat > "$T/tls/ca.cnf" <<'EOF'
[req]
distinguished_name = dn
prompt = no
[dn]
CN = cf4 updater e2e throwaway root
[v3_ca]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign,digitalSignature
subjectKeyIdentifier = hash
EOF
cat > "$T/tls/leaf.cnf" <<'EOF'
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = IP:127.0.0.1,DNS:localhost
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
EOF
(
  cd "$T/tls"
  $OPENSSL ecparam -name prime256v1 -genkey -noout -out ca.key 2> /dev/null
  $OPENSSL req -new -x509 -sha256 -key ca.key -days 2 -config ca.cnf -extensions v3_ca -out ca.pem 2> /dev/null
  $OPENSSL ecparam -name prime256v1 -genkey -noout -out leaf.key 2> /dev/null
  $OPENSSL req -new -key leaf.key -subj "/CN=127.0.0.1" -out leaf.csr 2> /dev/null
  $OPENSSL x509 -req -sha256 -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile leaf.cnf -out leaf.pem 2> /dev/null
  cat leaf.pem ca.pem > chain.pem
) || fail "could not make the TLS root and leaf"

# ---- The run's folder there. -------------------------------------------------------------------
ssh -n -o BatchMode=yes -o ConnectTimeout=15 -o ControlMaster=yes -o ControlPath="$SSH_CTL" -o ControlPersist=900 -fN "$WIN" > /dev/null 2>&1 ||
  fail "$WIN does not answer over ssh"
ps_localappdata() {
  rps <<'PS'
$env:LOCALAPPDATA
PS
}
LA=$(ps_localappdata) || fail "$WIN does not answer over ssh"
LA=$(printf '%s' "$LA" | tail -1)
case "$LA" in [A-Za-z]:\\*) ;; *) fail "no %LOCALAPPDATA% from $WIN: $LA" ;; esac
W="$LA\\Temp\\cf4-upd-win-$RAND"
INSTDIR="$W\\Install With Space\\ConsensFlow 4"
PROOT="$LA\\ConsensFlow4\\portable"
EXTRACT="$PROOT\\$VERSION-$REV_SHORT"
HN="$W\\home-nsis"; HZ="$W\\home-zip"; HE="$W\\home-exe"
ZIPAPP="$W\\portable-zip\\ConsensFlow4"
PIPE_N="cf4-door-upd${RAND}n"; PIPE_Z="cf4-door-upd${RAND}z"; PIPE_E="cf4-door-upd${RAND}e"
for name in W INSTDIR PROOT EXTRACT HN HZ HE ZIPAPP LA; do
  val=""
  eval "val=\$$name"
  PS_GLOBALS="$PS_GLOBALS\$$name = '$(psq "$val")'
"
done
PS_GLOBALS="$PS_GLOBALS\$BK = '$(psq "$W\\backup")'
\$PY = '$(psq "$PYTHON_WIN")'
\$TASK = '$TASK_NAME'
\$BUNDLE = '$BUNDLE_ID'
\$STALE = '$STALE'
\$FOREIGN = '$FOREIGN'
"
printf 'there: %s\n' "$W" | tee -a "$STEPS"

# Names and times only (never contents) of what must stay as it was.
person_state() {
  rps <<'PS'
$h = $env:USERPROFILE
"~\.consensflow4:"
if (Test-Path -LiteralPath "$h\.consensflow4") {
  Get-ChildItem -Force -LiteralPath "$h\.consensflow4" | Sort-Object Name | ForEach-Object { "  {0} {1} {2:yyyy-MM-dd HH:mm:ss.fff}" -f $_.Name, $(if ($_.PSIsContainer) { "dir" } else { $_.Length }), $_.LastWriteTime }
} else { "  (none)" }
foreach ($k in @("HKCU\Software\ConsensFlow4", "HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4")) {
  if (Test-Path -LiteralPath ("Registry::" + $k)) {
    "${k}:"; (Get-ItemProperty -LiteralPath ("Registry::" + $k)).PSObject.Properties | Where-Object { $_.Name -notlike "PS*" } | Sort-Object Name | ForEach-Object { "  " + $_.Name + " = " + $_.Value }
  } else { "${k}: (none)" }
}
$sm = Join-Path ([Environment]::GetFolderPath("Programs")) "ConsensFlow 4"
"start menu: " + $(if (Test-Path -LiteralPath $sm) { (@(Get-ChildItem -LiteralPath $sm | ForEach-Object { $_.Name + " " + $_.Length }) -join ", ") } else { "(none)" })
$dk = Join-Path ([Environment]::GetFolderPath("Desktop")) "ConsensFlow 4.lnk"
"desktop shortcut: " + $(if (Test-Path -LiteralPath $dk) { (Get-Item -LiteralPath $dk).Length } else { "(none)" })
"portable folder: " + $(if (Test-Path -LiteralPath $PROOT) { (@(Get-ChildItem -Force -LiteralPath $PROOT | ForEach-Object { $_.Name }) -join ", ") } else { "(none)" })
foreach ($root in @($env:LOCALAPPDATA, $env:APPDATA)) { "webview data under " + (Split-Path -Leaf $root) + ": " + (Test-Path -LiteralPath (Join-Path $root $BUNDLE)) }
"scheduled tasks named cf4-upd-win-*: " + @(Get-ScheduledTask | Where-Object { $_.TaskName -like "cf4-upd-win-*" }).Count
PS
}
harness_state() {
  rps <<'PS'
$h = $env:USERPROFILE
foreach ($f in @(".claude\settings.json", ".claude.json", ".codex\config.toml", ".pi\agent\settings.json", ".pi\agent\models.json", ".gemini\settings.json", ".config\muse\settings.json", ".config\devin\config.json")) {
  $p = Join-Path $h $f
  if (Test-Path -LiteralPath $p) { "~\{0}  {1:yyyy-MM-dd HH:mm:ss.fff}" -f $f, (Get-Item -LiteralPath $p).LastWriteTime } else { "~\$f  (none)" }
}
PS
}
person_state > "$LOGS/person-before.txt" || fail "could not read the machine's state: $(cat "$LOGS/person-before.txt")"
harness_state > "$LOGS/harness-before.txt" || true
sed 's/^/  /' "$LOGS/person-before.txt" >> "$STEPS"

# The folder, and what the setup and portable.exe may change, saved before anything is run.
REMOTE_READY=1
rps <<'PS' >> "$STEPS" || fail "could not make $W"
foreach ($d in @("bin", "asks", "backup", "www", "feeds", "logs", "pkg", "userhome", "project", "home-nsis", "home-zip", "home-exe", "Install With Space")) { New-Item -ItemType Directory -Force (Join-Path $W $d) | Out-Null }
foreach ($k in @(@("app", "HKCU\Software\ConsensFlow4"), @("uninst", "HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4"))) {
  if (Test-Path -LiteralPath ("Registry::" + $k[1])) {
    $ErrorActionPreference = "Continue"; $null = & reg.exe export $k[1] (Join-Path $BK ($k[0] + ".reg")) /y 2>&1; $ErrorActionPreference = "Stop"
    if ($LASTEXITCODE -ne 0) { throw ("reg export " + $k[1] + " failed") }
    "saved " + $k[1]
  }
}
$sm = Join-Path ([Environment]::GetFolderPath("Programs")) "ConsensFlow 4"
if (Test-Path -LiteralPath $sm) { Copy-Item -Recurse -LiteralPath $sm -Destination (Join-Path $BK "startmenu"); "saved $sm" }
$dk = Join-Path ([Environment]::GetFolderPath("Desktop")) "ConsensFlow 4.lnk"
if (Test-Path -LiteralPath $dk) { Copy-Item -LiteralPath $dk -Destination (Join-Path $BK "desktop.lnk"); "saved $dk" }
if (Test-Path -LiteralPath $PROOT) {
  $names = @(Get-ChildItem -Force -LiteralPath $PROOT | ForEach-Object { $_.Name })
  foreach ($n in @((Split-Path -Leaf $EXTRACT), $STALE, $FOREIGN)) { if ($names -contains $n) { throw ("$PROOT already holds " + $n + ", left as it is: move it away or run elsewhere") } }
  Set-Content -LiteralPath (Join-Path $BK "portable-before.txt") -Value $names
} else { Set-Content -LiteralPath (Join-Path $BK "portable-before.txt") -Value "<no portable folder>" }
foreach ($r in @(@("local", $env:LOCALAPPDATA), @("roaming", $env:APPDATA))) {
  if (Test-Path -LiteralPath (Join-Path $r[1] $BUNDLE)) { Set-Content -LiteralPath (Join-Path $BK ("had-" + $r[0])) -Value $r[1] }
}
Set-Content -LiteralPath (Join-Path $BK "taken") -Value (Get-Date -Format o)
"saved the registry, shortcuts and portable folder's state in $BK"
PS

# ---- Files over. ------------------------------------------------------------------------------
cat > "$T/bin/server.py" <<'EOF'
import http.server, os, ssl, sys, traceback
root, chain, key, portfile, hits, pidfile = sys.argv[1:7]
try:
    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **k):
            super().__init__(*a, directory=root, **k)
        def log_request(self, code="-", size="-"):
            with open(hits, "a") as f:
                f.write("%s %s %s\n" % (self.command, self.path, code))
        def log_message(self, *a):
            pass
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(chain, key)
    httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)
    with open(pidfile, "w") as f:
        f.write(str(os.getpid()))
    with open(portfile + ".tmp", "w") as f:
        f.write(str(httpd.server_address[1]))
    os.replace(portfile + ".tmp", portfile)
    httpd.serve_forever()
except Exception:
    with open(hits + ".error", "w") as f:
        f.write(traceback.format_exc())
    raise
EOF
cat > "$T/bin/board.py" <<'EOF'
# board.py seed <db> <slug> <conversation> <harness> | row <db> <member id>
import sqlite3, sys, time
cmd, db = sys.argv[1], sys.argv[2]
c = sqlite3.connect(db, timeout=5)
if cmd == "seed":
    slug, conv, harness = sys.argv[3:6]
    mid = c.execute("SELECT m.id FROM members m JOIN projects p ON p.id = m.project_id WHERE p.slug = ? AND m.name = 'w1'", (slug,)).fetchone()[0]
    c.execute("INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms) VALUES (?, 0, ?, ?, ?)",
              (mid, harness, conv, int(time.time() * 1000)))
    c.commit()
    print(mid)
else:
    for row in c.execute("SELECT member_id, task_id, harness, name, began_at_ms, launched_model, launched_effort, launched_at_ms FROM conversations WHERE member_id = ?", (int(sys.argv[3]),)):
        print("|".join("" if v is None else str(v) for v in row))
EOF
cp "$ROOT/scripts/live/windows-app/updater-agent.ps1" "$ROOT/scripts/live/mac-app/page-helpers.js" "$T/bin/"
cp "$T/stage/$VERSION/cf4.exe" "$T/bin/"
mkdir -p "$T/up/tls" "$T/up/keys"
cp "$T/tls/ca.pem" "$T/tls/chain.pem" "$T/tls/leaf.key" "$T/up/tls/"
cp "$T/keys/public.key" "$T/up/keys/"
WF=$(fwd "$W")
t0=$(date +%s)
scp_w "$T/bin/"* "$WIN:$WF/bin/" || fail "scp bin"
scp_w -r "$T/up/tls" "$T/up/keys" "$WIN:$WF/" || fail "scp tls, keys"
scp_w "$SETUP_BASE" "$T/stage/$V_B/cf-host.exe" "$T/pkg/$PORTABLE_EXE_NAME" "$T/pkg/$PORTABLE_ZIP_NAME" "$WIN:$WF/pkg/" || fail "scp packages"
say "files copied to $WIN in $(elapsed "$t0")s"

# ---- The desktop agent, in session 1, by a one-run scheduled task. ------------------------------
ps_start_agent() {
  rps <<'PS'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$agent = Join-Path $W "bin\updater-agent.ps1"
$a = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$agent`" -Base `"$W`" -Python `"$PY`""
$pr = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited
$s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 2)
Register-ScheduledTask -TaskName $TASK -Action $a -Principal $pr -Settings $s | Out-Null
try {
  Start-ScheduledTask -TaskName $TASK
  $alive = Join-Path $W "asks\agent.alive"
  foreach ($i in 1..80) { if (Test-Path -LiteralPath $alive) { break }; Start-Sleep -Milliseconds 250 }
} finally {
  Unregister-ScheduledTask -TaskName $TASK -Confirm:$false
}
if (-not (Test-Path -LiteralPath $alive)) { "no agent"; exit 1 }
"agent " + (Get-Content -LiteralPath $alive -TotalCount 1) + "; task left: " + [bool](Get-ScheduledTask -TaskName $TASK -ErrorAction SilentlyContinue)
PS
}
SAID=$(ps_start_agent) || fail "the desktop agent did not start: $SAID"
AGENT_SESSION=$(printf '%s' "$SAID" | awk '/^agent/ {print $3}' | tr -d ';')
say "$SAID"
[ "$AGENT_SESSION" != 0 ] && [ -n "$AGENT_SESSION" ] || fail "the agent runs in session '$AGENT_SESSION', not the desktop's"
printf '%s' "$SAID" | grep -q 'task left: False' || fail "the scheduled task $TASK_NAME is still registered"

# agent_start <JSON ask>: prints "pid <pid> <session>".
agent_start() {
  b64=$(printf '%s' "$1" | base64 | tr -d '\n')
  rps REQ64="$b64" <<'PS'
$asks = Join-Path $W "asks"
$id = "{0}{1}" -f (Get-Date -Format "HHmmssfff"), $PID
[IO.File]::WriteAllBytes((Join-Path $asks "start-$id.tmp"), [Convert]::FromBase64String($REQ64))
Rename-Item -LiteralPath (Join-Path $asks "start-$id.tmp") -NewName "start-$id.ask"
$answer = Join-Path $asks "$id.answer"
foreach ($i in 1..80) { if (Test-Path -LiteralPath $answer) { break }; Start-Sleep -Milliseconds 250 }
if (-not (Test-Path -LiteralPath $answer)) { "no answer from the agent"; exit 1 }
$said = (Get-Content -LiteralPath $answer -TotalCount 1).Trim()
Remove-Item -Force -LiteralPath $answer
$said
PS
}
# ask_json <exe> <cwd> <args or ""> <hidden 0/1> [home pipe]: an ask; with a home and a door,
# the window's environment (its home, HOME, its door and the fixture) and nothing else of ours.
ask_json() {
  python3 - "$W" "${BASE_URL:-}" "$@" <<'EOF'
import json, sys
w, url, exe, cwd, args, hidden = sys.argv[1:7]
ask = {"exe": exe, "cwd": cwd, "args": args or None, "hidden": hidden == "1", "env": {}}
if len(sys.argv) > 7:
    home, pipe = sys.argv[7:9]
    ask["env"] = {
        "CONSENSFLOW4_HOME": home, "HOME": w + "\\userhome", "CF4_TEST_DOOR": "\\\\.\\pipe\\" + pipe,
        "CF4_TEST_UPDATER_URL": url, "CF4_TEST_UPDATER_CERT": w + "\\tls\\ca.pem",
        "CF4_TEST_UPDATER_KEY": w + "\\keys\\public.key", "CF4_TEST_UPDATER_OS": None,
        "CF4_HOST_BIN": None, "CF4_SOCKET": None, "CF4_PORTABLE_EXE": None, "CF4_LOG": None,
    }
print(json.dumps(ask))
EOF
}

# ---- The loopback HTTPS server there. -----------------------------------------------------------
SAID=$(agent_start "$(ask_json "$PYTHON_WIN" "$W" "-I \"$W\\bin\\server.py\" \"$W\\www\" \"$W\\tls\\chain.pem\" \"$W\\tls\\leaf.key\" \"$W\\port\" \"$W\\logs\\server-hits.log\" \"$W\\server.pid\"" 1)") ||
  fail "the agent did not start the server: $SAID"
case "$SAID" in pid*) ;; *) fail "the agent did not start the server: $SAID" ;; esac
ps_server_port() {
  rps <<'PS'
$pf = Join-Path $W "port"
foreach ($i in 1..80) { if (Test-Path -LiteralPath $pf) { break }; Start-Sleep -Milliseconds 250 }
if (-not (Test-Path -LiteralPath $pf)) { "no port: " + (Get-Content -Raw -ErrorAction SilentlyContinue -LiteralPath (Join-Path $W "logs\server-hits.log.error")); exit 1 }
Get-Content -LiteralPath $pf -TotalCount 1
PS
}
PORT=$(ps_server_port) || fail "the HTTPS server did not start: $PORT"
BASE_URL="https://127.0.0.1:$PORT"
ps_server_answers() {
  rps URL="$BASE_URL" <<'PS'
$ErrorActionPreference = "Continue"
$out = & $PY -I -c "import ssl, sys, urllib.request; ctx = ssl.create_default_context(cafile=sys.argv[2]); print(urllib.request.urlopen(sys.argv[1] + '/', context=ctx).status)" $URL (Join-Path $W "tls\ca.pem") 2>&1
"$out"
PS
}
SAID=$(ps_server_answers)
[ "$SAID" = 200 ] || fail "the HTTPS server does not answer with the throwaway root: $SAID"
ps_server_pid() {
  rps <<'PS'
Get-Content -LiteralPath (Join-Path $W "server.pid")
PS
}
say "HTTPS server on $BASE_URL there (python pid $(ps_server_pid))"

# ---- Feeds, each signed with the throwaway key, and their files. --------------------------------
WWW="$T/www"
make_feed() {
  "$CFHOST" release make-feed --channel alpha --version "$2" --pub-date 2026-12-07T10:00:00Z \
    --min-protocol "$3" --max-protocol "$4" --key "$T/keys/signing.pkcs8" --out "$T/feeds/$1.json" \
    --target "windows-x64=windows-nsis-setup:$5" \
    --download-prefix "$BASE_URL/releases/download" >> "$LOGS/make-feed.log" 2>&1 || fail "make-feed $1 (see $LOGS/make-feed.log)"
  mkdir -p "$WWW/releases/download/v$2"
}
PROTOCOL_MIN=$(sed -n 's/^pub const MIN_PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);/\1/p' "$ROOT/crates/cf-proto/src/host.rs" | head -1)
PROTOCOL_MAX=$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);/\1/p' "$ROOT/crates/cf-proto/src/host.rs" | head -1)
[ -n "$PROTOCOL_MIN" ] && [ -n "$PROTOCOL_MAX" ] || { echo "no protocol version in cf-proto/src/host.rs" >&2; exit 2; }
make_feed a "$V_A" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$SETUP_A"
make_feed b "$V_B" 99 99 "$SETUP_B"
make_feed r2 "$V_R" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$SETUP_R"
python3 - "$T/feeds/a.json" "$T/feeds/r1.json" <<'EOF'
import base64, json, sys
doc = json.load(open(sys.argv[1]))
sig = bytearray(base64.b64decode(doc["signature"]))
sig[0] ^= 0x01
doc["signature"] = base64.b64encode(bytes(sig)).decode()
json.dump(doc, open(sys.argv[2], "w"), indent=2)
EOF
cp "$SETUP_A" "$WWW/releases/download/v$V_A/"
cp "$SETUP_B" "$WWW/releases/download/v$V_B/"
python3 - "$SETUP_R" "$WWW/releases/download/v$V_R/$(basename "$SETUP_R")" <<'EOF'
import sys
b = bytearray(open(sys.argv[1], "rb").read())
b[len(b) // 2] ^= 0xFF
open(sys.argv[2], "wb").write(bytes(b))
EOF
t0=$(date +%s)
scp_w -r "$WWW/releases" "$WIN:$WF/www/" || fail "scp the release files"
scp_w "$T/feeds/"*.json "$WIN:$WF/feeds/" || fail "scp the feeds"
say "feeds a ($V_A, protocol $PROTOCOL_MIN..$PROTOCOL_MAX), b ($V_B, protocol 99), r1 (signature flipped), r2 ($V_R, bytes changed) served in $(elapsed "$t0")s"
serve_feed() {
  rps F="$1" <<'PS'
Copy-Item -Force -LiteralPath (Join-Path $W "feeds\$F.json") -Destination (Join-Path $W "www\alpha.json.tmp")
Move-Item -Force -LiteralPath (Join-Path $W "www\alpha.json.tmp") -Destination (Join-Path $W "www\alpha.json")
PS
}
hit_count() {
  rps V="$1" <<'PS'
$f = Join-Path $W "logs\server-hits.log"
if (Test-Path -LiteralPath $f) { @(Select-String -SimpleMatch -LiteralPath $f -Pattern "GET /releases/download/v$V/").Count } else { 0 }
PS
}

# ---- The window's door. -------------------------------------------------------------------------
# door_line <pipe> <script> | door_line <pipe> "" <file there>: one line to the window's door,
# its one-line answer.
door_line() {
  l64=$(python3 -c 'import base64, json, sys; print(base64.b64encode(json.dumps({"js": sys.argv[1]}).encode()).decode())' "$2")
  rps PIPE="$1" L64="$l64" JSF="${3:-}" <<'PS'
$exists = $true
try { $exists = [IO.Directory]::GetFiles("\\.\pipe\") -contains "\\.\pipe\$PIPE" } catch { $exists = $true }
if (-not $exists) { [Console]::Out.WriteLine('{"ok":false,"value":"no door"}'); exit 0 }
$utf8 = New-Object System.Text.UTF8Encoding($false)
if ($JSF) { $line = @{ js = [IO.File]::ReadAllText($JSF) } | ConvertTo-Json -Compress } else { $line = $utf8.GetString([Convert]::FromBase64String($L64)) }
$client = New-Object System.IO.Pipes.NamedPipeClientStream(".", $PIPE, [System.IO.Pipes.PipeDirection]::InOut)
try {
  $client.Connect(5000)
  $writer = New-Object System.IO.StreamWriter($client, $utf8)
  $writer.AutoFlush = $true
  $reader = New-Object System.IO.StreamReader($client, $utf8)
  $writer.Write($line + "`n")
  $read = $reader.ReadLineAsync()
  if (-not $read.Wait(90000)) { [Console]::Out.WriteLine('{"ok":false,"value":"no answer in 90 s"}'); exit 0 }
  $answer = $read.Result
  if ($null -eq $answer) { $answer = '{"ok":false,"value":"the door closed"}' }
  [Console]::Out.WriteLine($answer)
} catch {
  [Console]::Out.WriteLine('{"ok":false,"value":"door: ' + ($_.Exception.Message -replace '["\\\r\n]', ' ') + '"}')
} finally { $client.Dispose() }
PS
}
said_value() {
  python3 -c 'import json, sys
lines = sys.stdin.read().strip().splitlines()
t = lines[-1] if lines else ""
try:
    said = json.loads(t)
except Exception:
    print("FAILED: " + t); sys.exit(1)
if not said.get("ok"):
    print("FAILED: " + str(said.get("value"))); sys.exit(1)
v = json.loads(said["value"])
print(v if isinstance(v, str) else json.dumps(v))'
}
# js <pipe> <script body>: its value (with I = invoke), a string as it is, anything else as JSON.
js() {
  ans=$(door_line "$1" "const I = (c, a) => window.__TAURI_INTERNALS__.invoke(c, a || {}); $2") || { echo "FAILED: ssh"; return 1; }
  printf '%s\n' "$ans" | said_value
}
inv() {
  a=${3:-}
  [ -n "$a" ] || a='{}'
  js "$1" "return JSON.stringify(await I('$2', $a));"
}
get() { printf '%s' "$1" | python3 -c 'import json, sys
s = json.loads(sys.stdin.read())
v = eval(sys.argv[1])
print(v if isinstance(v, str) else json.dumps(v))' "$2"; }
snap() { inv "$1" updates_snapshot; }
phase() { get "$(snap "$1")" 's["phase"]["kind"]'; }
host_pid() { get "$(inv "$1" local_host_status)" 's["pid"] if s["running"] else ""'; }
projects() { js "$1" "return JSON.stringify(await I('host_request', { request: { op: 'board', member: null, project: null, call: { call: 'projectList' }, session: null } }));"; }
# Waits until the door answers a page not marked as an old one, connected to its local host,
# and gives it the page helpers.
wait_door() {
  n=0
  until [ "$(js "$1" 'return window.__e2eOld ? "old" : "new";' 2> /dev/null || true)" = new ]; do
    n=$((n + 1)); [ $n -lt 120 ] || fail "the door $1 did not open"; sleep 0.5
  done
  n=0
  until js "$1" "await I('host_request', { request: { op: 'board', member: null, project: null, call: { call: 'projectList' }, session: null } }); return 'ok';" > /dev/null 2>&1; do
    n=$((n + 1)); [ $n -lt 120 ] || fail "the window behind $1 did not connect to its local host"; sleep 0.5
  done
  ans=$(door_line "$1" "" "$W\\bin\\page-helpers.js") && printf '%s\n' "$ans" | said_value > /dev/null || fail "the page helpers did not load in $1: $ans"
}
mark_old() { js "$1" 'window.__e2eOld = true; return "marked";' > /dev/null || fail "could not mark the page behind $1"; }
press() { js "$1" "return window.__t.btn('$2', '$3');"; }

# ---- Processes there. ----------------------------------------------------------------------------
# procs_at <program path>: "pid session" of each process run from it.
procs_at() {
  rps EXE="$1" <<'PS'
$name = [IO.Path]::GetFileName($EXE)
Get-CimInstance Win32_Process -Filter "Name = '$name'" | Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -ieq $EXE) } | ForEach-Object { "" + $_.ProcessId + " " + $_.SessionId }
PS
}
# proc <pid>: "session|path" when it runs, nothing otherwise.
proc() {
  rps Q="$1" <<'PS'
$p = Get-CimInstance Win32_Process -Filter "ProcessId = $Q"
if ($p) { "" + $p.SessionId + "|" + $p.ExecutablePath }
PS
}
alive() { [ -n "$(proc "$1")" ]; }
wait_gone() {
  rps Q="$1" S="$2" <<'PS'
foreach ($i in 1..([int]$S * 4)) { if (-not (Get-Process -Id ([int]$Q) -ErrorAction SilentlyContinue)) { "gone"; exit 0 }; Start-Sleep -Milliseconds 250 }
"alive"
PS
}
# The install folder: its marker and a hash of every file's name and bytes.
inst_print() {
  rps <<'PS'
$files = @(Get-ChildItem -File -LiteralPath $INSTDIR | Sort-Object Name)
$text = ($files | ForEach-Object { $_.Name + " " + (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash }) -join "`n"
$sha = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($text))).Replace("-", "").ToLower()
$m = Join-Path $INSTDIR "e2e-marker.txt"
"marker=" + $(if (Test-Path -LiteralPath $m) { (Get-Content -LiteralPath $m -TotalCount 1).Trim() } else { "none" }) + " files=" + $files.Count + " tree=" + $sha
PS
}
marker() { inst_print | sed -n 's/^marker=\([^ ]*\).*/\1/p'; }
wait_marker() {
  rps V="$1" <<'PS'
$m = Join-Path $INSTDIR "e2e-marker.txt"
foreach ($i in 1..240) { if ((Test-Path -LiteralPath $m) -and ((Get-Content -LiteralPath $m -TotalCount 1).Trim() -eq $V)) { $V; exit 0 }; Start-Sleep -Milliseconds 250 }
if (Test-Path -LiteralPath $m) { (Get-Content -LiteralPath $m -TotalCount 1).Trim() } else { "none" }
PS
}
# The setups started from the window's downloads: waited for until none runs.
wait_setups_done() {
  rps <<'PS'
$dir = (Join-Path $HN "app\updates").TrimEnd('\') + '\'
foreach ($i in 1..240) {
  $s = @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) })
  if ($s.Count -eq 0) { "done"; exit 0 }
  Start-Sleep -Milliseconds 250
}
"still running"
PS
}
no_part_left() {
  ps_part_files() {
    rps <<'PS'
$d = Join-Path $HN "app\updates"
if (Test-Path -LiteralPath $d) { Get-ChildItem -LiteralPath $d -Filter "*.part" | ForEach-Object { $_.Name } }
PS
  }
  left=$(ps_part_files)
  [ -z "$left" ] || fail ".part left: $left"
}
# cf4 there, on a home, with HOME inside the run's folder; each argument as it is.
cf() {
  cfhome=$1; shift
  a64=$(python3 -c 'import base64, json, sys; print(base64.b64encode(json.dumps(sys.argv[1:]).encode()).decode())' "$@")
  rps CH="$cfhome" A64="$a64" <<'PS'
$env:CONSENSFLOW4_HOME = $CH
$env:HOME = Join-Path $W "userhome"
$a = @([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($A64)) | ConvertFrom-Json)
$ErrorActionPreference = "Continue"
& (Join-Path $W "bin\cf4.exe") @a 2>&1 | ForEach-Object { "$_" }
exit $LASTEXITCODE
PS
}
board() {
  rps A1="$1" A2="$2" A3="${3:-}" A4="${4:-}" A5="${5:-}" <<'PS'
$ErrorActionPreference = "Continue"
$a = @($A1, (Join-Path $HN "board.sqlite3"), $A2, $A3, $A4, $A5) | Where-Object { $_ -ne "" }
& $PY -I (Join-Path $W "bin\board.py") @a 2>&1 | ForEach-Object { "$_" }
exit $LASTEXITCODE
PS
}
norm() { printf '%s' "$1" | tr 'A-Z' 'a-z'; }

# ======================================================================================
# The installed app: setup.exe /S /D=<a folder with spaces>, from ssh.
# ======================================================================================
say "== installing $VERSION: setup.exe /S /D=$INSTDIR"
t0=$(date +%s)
ps_run_setup() {
  rps SETUP="$W\\pkg\\$(basename "$SETUP_BASE")" <<'PS'
$p = Start-Process -FilePath $SETUP -ArgumentList "/S /D=$INSTDIR" -Wait -PassThru
"exit " + $p.ExitCode
PS
}
SAID=$(ps_run_setup) || fail "the setup did not run: $SAID"
[ "$SAID" = "exit 0" ] || fail "the setup ended with $SAID"
INST_BEFORE=$(inst_print)
case "$INST_BEFORE" in "marker=$VERSION files=10 "*) ;; *) fail "the install folder after the setup: $INST_BEFORE" ;; esac
say "installed in $(elapsed "$t0")s: $INST_BEFORE"
rps <<'PS' | sed 's/^/  /' >> "$STEPS"
"InstallDir = " + (Get-ItemProperty -LiteralPath "Registry::HKCU\Software\ConsensFlow4").InstallDir
"Uninstall DisplayVersion = " + (Get-ItemProperty -LiteralPath "Registry::HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4").DisplayVersion
PS

# ======================================================================================
# The NSIS window, and the portable.zip window beside it (c).
# ======================================================================================
say "== the installed window (door $PIPE_N)"
SAID=$(agent_start "$(ask_json "$INSTDIR\\cf-desktop.exe" "$HN" "" 0 "$HN" "$PIPE_N")") || fail "the agent did not start the window: $SAID"
case "$SAID" in pid*) ;; *) fail "the agent did not start the window: $SAID" ;; esac
P1=$(printf '%s' "$SAID" | awk '{print $2}')
S1=$(printf '%s' "$SAID" | awk '{print $3}')
[ "$S1" = "$AGENT_SESSION" ] || fail "the window runs in session $S1"
wait_door "$PIPE_N"
S=$(snap "$PIPE_N")
[ "$(get "$S" 's["installKind"]["kind"]')" = winNsisInstalled ] || fail "installKind: $(get "$S" 's["installKind"]')"
[ "$(norm "$(get "$S" 's["installKind"]["installDir"]')")" = "$(norm "$INSTDIR")" ] || fail "installDir: $(get "$S" 's["installKind"]')"
[ "$(get "$S" 's["autoPoll"]')" = false ] || fail "autoPoll is not false"
[ "$(get "$S" 's["currentVersion"]')" = "$VERSION" ] || fail "currentVersion: $(get "$S" 's["currentVersion"]')"
HOST_PID_BEFORE=$(host_pid "$PIPE_N")
[ -n "$HOST_PID_BEFORE" ] || fail "the installed window has no local host"
HOST_PATH_BEFORE=$(proc "$HOST_PID_BEFORE" | cut -d'|' -f2-)
WANT_OLD="$HN\\runtime\\$VERSION-$HEX_OLD\\cf-host.exe"
[ "$(norm "$HOST_PATH_BEFORE")" = "$(norm "$WANT_OLD")" ] || fail "the host runs from $HOST_PATH_BEFORE, not $WANT_OLD"
say "window $P1 (session $S1), installKind winNsisInstalled, autoPoll false; host $HOST_PID_BEFORE from $HOST_PATH_BEFORE"

say "== c: the portable.zip window (door $PIPE_Z), started before the updates"
t_c=$(date +%s)
ps_expand_zip() {
  rps ZIP="$W\\pkg\\$PORTABLE_ZIP_NAME" <<'PS'
Expand-Archive -LiteralPath $ZIP -DestinationPath (Split-Path -Parent $ZIPAPP) -Force
@(Get-ChildItem -LiteralPath $ZIPAPP).Count
PS
}
SAID=$(ps_expand_zip) || fail "could not unpack portable.zip: $SAID"
SAID=$(agent_start "$(ask_json "$ZIPAPP\\cf-desktop.exe" "$HZ" "" 0 "$HZ" "$PIPE_Z")") || fail "the agent did not start the portable.zip window: $SAID"
case "$SAID" in pid*) ;; *) fail "the agent did not start the portable.zip window: $SAID" ;; esac
PZ=$(printf '%s' "$SAID" | awk '{print $2}')
wait_door "$PIPE_Z"
S=$(snap "$PIPE_Z")
[ "$(get "$S" 's["installKind"]["kind"]')" = winPortableZip ] || fail "portable.zip installKind: $(get "$S" 's["installKind"]')"
HOST_Z=$(host_pid "$PIPE_Z")
[ -n "$HOST_Z" ] || fail "the portable.zip window has no local host"
HOST_Z_PATH=$(proc "$HOST_Z" | cut -d'|' -f2-)
case "$(norm "$HOST_Z_PATH")" in "$(norm "$HZ")\\runtime\\"*) ;; *) fail "the portable.zip host runs from $HOST_Z_PATH" ;; esac
say "portable.zip window $PZ, installKind winPortableZip, host $HOST_Z from $HOST_Z_PATH"

# ======================================================================================
# r: refusals before anything is installed.
# ======================================================================================
say "== r: tampered feed signature, then bytes that do not match the feed"
t0=$(date +%s)
serve_feed r1
S=$(inv "$PIPE_N" updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = error ] || fail "r1 phase: $(get "$S" 's["phase"]')"
MSG1=$(get "$S" 's["phase"]["message"]')
serve_feed r2
S=$(inv "$PIPE_N" updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "r2 check: $(get "$S" 's["phase"]')"
S=$(inv "$PIPE_N" updates_download)
[ "$(get "$S" 's["phase"]["kind"]')" = error ] || fail "r2 download: $(get "$S" 's["phase"]')"
MSG2=$(get "$S" 's["phase"]["message"]')
[ "$(hit_count "$V_R")" -ge 1 ] || fail "r2: the setup was never fetched"
no_part_left
[ "$(inst_print)" = "$INST_BEFORE" ] || fail "r: the install folder changed: $(inst_print)"
alive "$P1" || fail "r: the window quit"
pass "r refusals: tampered signature -> error ($MSG1); changed bytes -> error ($MSG2), no .part kept; install folder untouched"
record "r (bonus) PASS ($(elapsed "$t0")s)"

# ======================================================================================
# a: a compatible update through the banner's own buttons; the host is kept.
# ======================================================================================
say "== a: compatible in-app update ($V_A), /KEEP_HOST"
t0=$(date +%s)
serve_feed a
S=$(inv "$PIPE_N" updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "a check: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["inApp"]')" = true ] || fail "a: not in-app: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["hostCompatibility"]["kind"]')" = compatible ] || fail "a hostCompatibility: $(get "$S" 's["phase"]["hostCompatibility"]')"
n=0
until press "$PIPE_N" 'Download update' .update-banner > /dev/null 2>&1; do
  n=$((n + 1)); [ $n -lt 30 ] || fail "a: no Download update button in the banner"; sleep 0.5
done
n=0
until [ "$(phase "$PIPE_N")" = ready ]; do
  n=$((n + 1)); [ $n -lt 120 ] || fail "a: the download did not become ready: $(snap "$PIPE_N")"; sleep 0.5
done
[ "$(hit_count "$V_A")" = 1 ] || fail "a: setup requests: $(hit_count "$V_A")"
mark_old "$PIPE_N"
press "$PIPE_N" 'Install and restart' .update-banner > /dev/null || fail "a: no Install and restart button in the banner"
[ "$(wait_gone "$P1" 60)" = gone ] || fail "a: the old window (pid $P1) did not exit"
[ "$(wait_marker "$V_A")" = "$V_A" ] || fail "a: marker $(marker)"
[ "$(wait_setups_done)" = "done" ] || fail "a: the setup did not end"
wait_door "$PIPE_N"
P2=$(procs_at "$INSTDIR\\cf-desktop.exe" | awk -v old="$P1" '$1 != old {print $1; exit}')
[ -n "$P2" ] || fail "a: no relaunched window from $INSTDIR"
S2=$(proc "$P2" | cut -d'|' -f1)
[ "$S2" = "$AGENT_SESSION" ] || fail "a: the relaunched window runs in session $S2"
INST_A=$(inst_print)
alive "$HOST_PID_BEFORE" || fail "a: the host (pid $HOST_PID_BEFORE) did not survive"
[ "$(proc "$HOST_PID_BEFORE" | cut -d'|' -f2-)" = "$HOST_PATH_BEFORE" ] || fail "a: the host now runs from $(proc "$HOST_PID_BEFORE")"
HOST_AFTER_A=$(host_pid "$PIPE_N")
[ "$HOST_AFTER_A" = "$HOST_PID_BEFORE" ] || fail "a: the relaunched window reports host pid $HOST_AFTER_A, not $HOST_PID_BEFORE"
S=$(snap "$PIPE_N")
[ "$(get "$S" 's["swapped"]')" = false ] || fail "a: the relaunched window says swapped"
[ "$(get "$S" 's["installKind"]["kind"]')" = winNsisInstalled ] || fail "a: relaunched installKind $(get "$S" 's["installKind"]')"
ps_release_info_version() {
  rps <<'PS'
(Get-Content -Raw -LiteralPath (Join-Path $INSTDIR "RELEASE-INFO.json") | ConvertFrom-Json).version
PS
}
RELEASE_A=$(ps_release_info_version)
[ "$RELEASE_A" = "$V_A" ] || fail "a: RELEASE-INFO.json says $RELEASE_A"
alive "$PZ" || fail "c: the portable.zip window (pid $PZ) was ended by the update"
alive "$HOST_Z" || fail "c: the portable.zip host (pid $HOST_Z) was ended by the update"
pass "a compatible update: $INST_A; window $P1 -> $P2 (session $S2), host $HOST_PID_BEFORE kept, still from $HOST_PATH_BEFORE"
record "a PASS ($(elapsed "$t0")s): window $P1 -> $P2, host $HOST_PID_BEFORE kept at $HOST_PATH_BEFORE"

# ======================================================================================
# b: an incompatible update: pause the open project, stop the host, install, relaunch, resume.
# ======================================================================================
say "== b: incompatible update ($V_B) with pause and resume"
t0=$(date +%s)
rps <<'PS' > /dev/null
Set-Content -LiteralPath (Join-Path $W "project\README.md") -Value "e2e"
PS
HARNESS=$(cf "$HN" harnesses 2>> "$LOGS/cf4.log" | awk '/installed/ && !/not installed/ {print $1; exit}' || true)
[ -n "$HARNESS" ] || HARNESS=claude
cf "$HN" project add "$W\\project" --name "Updater e2e" --harness "$HARNESS" >> "$LOGS/cf4.log" 2>&1 || fail "b: cf4 project add (see $LOGS/cf4.log)"
SLUG=$(printf '%s' "$(projects "$PIPE_N")" | python3 -c 'import json, sys
s = json.loads(sys.stdin.read()); w = sys.argv[1].lower()
print([p["slug"] for p in s["reply"]["projects"] if p["dir"].lower().rstrip("\\") == w][0])' "$W\\project" 2>> "$LOGS/cf4.log" || true)
[ -n "$SLUG" ] || fail "b: the project is not listed"
cf "$HN" --project "$SLUG" team stop chief >> "$LOGS/cf4.log" 2>&1 || true
cf "$HN" --project "$SLUG" team add w1 --harness "$HARNESS" --role worker >> "$LOGS/cf4.log" 2>&1 || fail "b: cf4 team add (see $LOGS/cf4.log)"
CONV="e2e-conversation-$(uuidgen | tr 'A-Z' 'a-z')"
MEMBER_ID=$(board seed "$SLUG" "$CONV" "$HARNESS") || fail "b: could not write the conversation row: $MEMBER_ID"
conv_row() { board row "$MEMBER_ID"; }
CONV_BEFORE=$(conv_row)
printf '%s' "$CONV_BEFORE" | grep -q -F "$CONV" || fail "b: the conversation row was not written: $CONV_BEFORE"
paused() { printf '%s' "$(projects "$PIPE_N")" | python3 -c 'import json, sys
s = json.loads(sys.stdin.read())
print(json.dumps([p["paused"] for p in s["reply"]["projects"] if p["slug"] == sys.argv[1]][0]))' "$SLUG"; }
if [ "$(paused)" = true ]; then
  cf "$HN" --project "$SLUG" project resume >> "$LOGS/cf4.log" 2>&1 || fail "b: the new project could not be resumed"
fi
[ "$(paused)" = false ] || fail "b: the project is not open before the update"
say "project $SLUG open, member w1 ($HARNESS, never started) with conversation $CONV"
HOST_PID_B=$(host_pid "$PIPE_N")
[ "$HOST_PID_B" = "$HOST_PID_BEFORE" ] || fail "b: the host is $HOST_PID_B, not the kept $HOST_PID_BEFORE"
P2=$(procs_at "$INSTDIR\\cf-desktop.exe" | awk '{print $1; exit}')
serve_feed b
S=$(inv "$PIPE_N" updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "b check: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["hostCompatibility"]["kind"]')" = requiresHostRestart ] || fail "b hostCompatibility: $(get "$S" 's["phase"]["hostCompatibility"]')"
S=$(inv "$PIPE_N" updates_download)
[ "$(get "$S" 's["phase"]["kind"]')" = ready ] || fail "b download: $(get "$S" 's["phase"]')"
R=$(inv "$PIPE_N" updates_readiness)
OPEN=$(get "$R" 's["readiness"]["openProjects"]')
printf '%s' "$OPEN" | grep -q -F "\"$SLUG\"" || fail "b: readiness openProjects $OPEN lacks $SLUG ($R)"
mark_old "$PIPE_N"
# The banner's button opens the dialog, which shows what a restart cuts; its button installs.
press "$PIPE_N" 'Pause projects, update & restart' .update-banner > /dev/null || fail "b: no banner button"
n=0
until press "$PIPE_N" 'Pause projects, update & restart' '.updates-phase[data-phase="ready"]' > /dev/null 2>&1; do
  n=$((n + 1)); [ $n -lt 30 ] || fail "b: no Pause projects, update & restart button in the dialog"; sleep 0.5
done
[ "$(wait_gone "$HOST_PID_B" 60)" = gone ] || fail "b: the old host (pid $HOST_PID_B) did not stop"
[ "$(wait_gone "$P2" 60)" = gone ] || fail "b: the old window (pid $P2) did not exit"
[ "$(wait_marker "$V_B")" = "$V_B" ] || fail "b: marker $(marker)"
[ "$(wait_setups_done)" = "done" ] || fail "b: the setup did not end"
wait_door "$PIPE_N"
P3=$(procs_at "$INSTDIR\\cf-desktop.exe" | awk -v old="$P2" '$1 != old {print $1; exit}')
[ -n "$P3" ] || fail "b: no relaunched window"
S3=$(proc "$P3" | cut -d'|' -f1)
[ "$S3" = "$AGENT_SESSION" ] || fail "b: the relaunched window runs in session $S3"
HOST_PID_AFTER=$(host_pid "$PIPE_N")
[ -n "$HOST_PID_AFTER" ] && [ "$HOST_PID_AFTER" != "$HOST_PID_B" ] || fail "b: host pid before $HOST_PID_B, after $HOST_PID_AFTER"
HOST_PATH_AFTER=$(proc "$HOST_PID_AFTER" | cut -d'|' -f2-)
WANT_NEW="$HN\\runtime\\$VERSION-$HEX_NEW\\cf-host.exe"
[ "$(norm "$HOST_PATH_AFTER")" = "$(norm "$WANT_NEW")" ] || fail "b: the new host runs from $HOST_PATH_AFTER, not $WANT_NEW"
[ "$(norm "$HOST_PATH_AFTER")" != "$(norm "$HOST_PATH_BEFORE")" ] || fail "b: the new host runs from the old slot"
resume_marker() {
  rps <<'PS'
if (Test-Path -LiteralPath (Join-Path $HN "app\resume-after-update.json")) { "there" }
PS
}
n=0
until [ "$(paused)" = false ] && [ -z "$(resume_marker)" ]; do
  n=$((n + 1)); [ $n -lt 60 ] || fail "b: not resumed (paused $(paused))"; sleep 0.5
done
ps_runtime_slots() {
  rps <<'PS'
@(Get-ChildItem -Force -LiteralPath (Join-Path $HN "runtime") | ForEach-Object { $_.Name }) -join ","
PS
}
RUNTIME_LEFT=$(ps_runtime_slots)
[ "$RUNTIME_LEFT" = "$VERSION-$HEX_NEW" ] || fail "b: runtime holds [$RUNTIME_LEFT], not only $VERSION-$HEX_NEW (the old slot $VERSION-$HEX_OLD not pruned?)"
NOTICE=$(inv "$PIPE_N" updates_take_resume_notice)
printf '%s' "$NOTICE" | grep -q -F "\"$SLUG\"" || fail "b: the resume notice does not name $SLUG: $NOTICE"
CONV_AFTER=$(conv_row)
[ "$CONV_AFTER" = "$CONV_BEFORE" ] || fail "b: the conversation row changed: '$CONV_BEFORE' -> '$CONV_AFTER'"
INST_B=$(inst_print)
ps_host_children() {
  rps Q="$HOST_PID_AFTER" <<'PS'
@(Get-CimInstance Win32_Process -Filter "ParentProcessId = $Q" | ForEach-Object { $_.Name }) -join ","
PS
}
CHILDREN=$(ps_host_children)
case ",$CHILDREN," in *claude*|*codex*|*node*|*pi.exe*|*gemini*|*muse*|*devin*) fail "b: the host started an agent: $CHILDREN" ;; esac
alive "$PZ" || fail "c: the portable.zip window (pid $PZ) was ended by the update"
alive "$HOST_Z" || fail "c: the portable.zip host (pid $HOST_Z) was ended by the update"
pass "b incompatible update: $INST_B; window $P2 -> $P3 (session $S3), host $HOST_PID_B ($HOST_PATH_BEFORE) -> $HOST_PID_AFTER ($HOST_PATH_AFTER), old slot pruned (runtime: $RUNTIME_LEFT), resume marker consumed, $SLUG open again (notice: $(get "$NOTICE" 's["text"]')), conversation row unchanged ($CONV_AFTER), host children: [${CHILDREN}]"
record "b PASS ($(elapsed "$t0")s): window $P2 -> $P3, host $HOST_PID_B -> $HOST_PID_AFTER, runtime $VERSION-$HEX_OLD -> $VERSION-$HEX_NEW"
pass "c concurrent portable.zip window $PZ and its host $HOST_Z still run after a and b"
record "c PASS ($(elapsed "$t_c")s): portable.zip window $PZ and host $HOST_Z alive across both setups"

# ======================================================================================
# d: portable.zip and portable.exe offer the download page only; portable.exe prunes its own.
# ======================================================================================
say "== d: portable.zip and portable.exe"
t0=$(date +%s)
# check_manual <pipe> <kind>: the feed on offer, for a download page only, in the snapshot,
# the banner and the dialog.
check_manual() {
  S=$(inv "$1" updates_check '{ "force": true }')
  [ "$(get "$S" 's["installKind"]["kind"]')" = "$2" ] || fail "d: installKind $(get "$S" 's["installKind"]')"
  [ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "d $2 check: $(get "$S" 's["phase"]')"
  [ "$(get "$S" 's["phase"]["inApp"]')" = false ] || fail "d $2: offered in-app"
  [ "$(get "$S" 's["inAppSupported"]')" = false ] || fail "d $2: inAppSupported"
  n=0
  until BANNER=$(js "$1" "const b = document.querySelector('.update-banner'); if (!b) throw new Error('no banner'); return JSON.stringify([...b.querySelectorAll('button')].map((x) => x.textContent.trim()));" 2> /dev/null); do
    n=$((n + 1)); [ $n -lt 30 ] || fail "d $2: no update banner"; sleep 0.5
  done
  printf '%s' "$BANNER" | grep -q '"Open download page"' || fail "d $2: banner buttons $BANNER"
  ! printf '%s' "$BANNER" | grep -q '"Download update"' || fail "d $2: the banner offers Download update: $BANNER"
  press "$1" 'View update' .update-banner > /dev/null || fail "d $2: no View update button"
  n=0
  until DIALOG=$(js "$1" "const d = document.querySelector('.updates-dialog'); if (!d) throw new Error('no dialog'); return JSON.stringify({ text: d.textContent, buttons: [...d.querySelectorAll('button')].map((x) => x.textContent.trim()) });" 2> /dev/null); do
    n=$((n + 1)); [ $n -lt 30 ] || fail "d $2: the Updates dialog did not open"; sleep 0.5
  done
  [ "$(get "$DIALOG" '"Portable" in s["text"]')" = true ] || fail "d $2: the dialog does not say Portable"
  [ "$(get "$DIALOG" '"Open download page" in s["buttons"]')" = true ] || fail "d $2: dialog buttons $(get "$DIALOG" 's["buttons"]')"
  [ "$(get "$DIALOG" '"Download update" in s["buttons"]')" = false ] || fail "d $2: the dialog offers Download update"
}
check_manual "$PIPE_Z" winPortableZip
say "portable.zip: winPortableZip, $V_B available with inApp false; banner $BANNER; dialog says Portable"

ps_seed_portable() {
  rps <<'PS'
New-Item -ItemType Directory -Force (Join-Path $PROOT $STALE), (Join-Path $PROOT $FOREIGN) | Out-Null
Set-Content -LiteralPath (Join-Path $PROOT "$STALE\.unpacked") -Value "$STALE"
Set-Content -LiteralPath (Join-Path $PROOT "$STALE\cf-desktop.exe") -Value "stale"
Set-Content -LiteralPath (Join-Path $PROOT "$FOREIGN\note.txt") -Value "not ConsensFlow's"
@(Get-ChildItem -Force -LiteralPath $PROOT | ForEach-Object { $_.Name }) -join ","
PS
}
SAID=$(ps_seed_portable) || fail "d: could not seed $PROOT: $SAID"
say "seeded $PROOT: $SAID"
LAUNCHER="$W\\pkg\\$PORTABLE_EXE_NAME"
SAID=$(agent_start "$(ask_json "$LAUNCHER" "$HE" "" 0 "$HE" "$PIPE_E")") || fail "the agent did not start portable.exe: $SAID"
case "$SAID" in pid*) ;; *) fail "the agent did not start portable.exe: $SAID" ;; esac
wait_door "$PIPE_E"
PE=$(procs_at "$EXTRACT\\cf-desktop.exe" | awk '{print $1; exit}')
[ -n "$PE" ] || fail "d: no window from $EXTRACT"
SE=$(proc "$PE" | cut -d'|' -f1)
[ "$SE" = "$AGENT_SESSION" ] || fail "d: the portable.exe window runs in session $SE"
S=$(snap "$PIPE_E")
[ "$(get "$S" 's["installKind"]["kind"]')" = winPortableExe ] || fail "d: portable.exe installKind $(get "$S" 's["installKind"]')"
[ "$(norm "$(get "$S" 's["installKind"]["launcherExe"] or ""')")" = "$(norm "$LAUNCHER")" ] || fail "d: launcherExe $(get "$S" 's["installKind"]')"
[ "$(norm "$(get "$S" 's["installKind"]["extractDir"]')")" = "$(norm "$EXTRACT")" ] || fail "d: extractDir $(get "$S" 's["installKind"]')"
check_manual "$PIPE_E" winPortableExe
ps_portable_after() {
  rps <<'PS'
foreach ($i in 1..80) { if (-not (Test-Path -LiteralPath (Join-Path $PROOT $STALE))) { break }; Start-Sleep -Milliseconds 250 }
"stale=" + (Test-Path -LiteralPath (Join-Path $PROOT $STALE)) + " pruning=" + (Test-Path -LiteralPath (Join-Path $PROOT "$STALE.pruning")) + " foreign=" + (Test-Path -LiteralPath (Join-Path $PROOT "$FOREIGN\note.txt")) + " extracted=" + (Test-Path -LiteralPath (Join-Path $EXTRACT ".unpacked")) + " now=" + (@(Get-ChildItem -Force -LiteralPath $PROOT | ForEach-Object { $_.Name }) -join ",")
PS
}
PRUNE=$(ps_portable_after)
case "$PRUNE" in "stale=False pruning=False foreign=True extracted=True "*) ;; *) fail "d: portable folder after portable.exe: $PRUNE" ;; esac
alive "$PZ" || fail "d: the portable.zip window quit"
pass "d portable: zip and exe both offer $V_B for the download page only (Portable, Open download page, no Download update); portable.exe window $PE (session $SE) names its launcher $LAUNCHER; $STALE pruned, $FOREIGN kept ($PRUNE)"
record "d PASS ($(elapsed "$t0")s): winPortableZip + winPortableExe manual-only; stale pruned, foreign kept"

# ---- The end: everything stopped and put back, then checked. -------------------------------------
say "== cleanup and checks"
remote_cleanup 0 2>&1 | tee -a "$STEPS"
REMOTE_READY=0
ps_left_there() {
  rps <<'PS'
$prefixes = @(($W.TrimEnd('\') + '\'), ($EXTRACT.TrimEnd('\') + '\'))
@(Get-CimInstance Win32_Process | Where-Object { $p = [string]$_.ExecutablePath; $p -and @($prefixes | Where-Object { $p.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0 } | ForEach-Object { "" + $_.ProcessId + " " + $_.Name }) -join ", "
"folder=" + (Test-Path -LiteralPath $W)
PS
}
LEFT=$(ps_left_there)
[ "$LEFT" = "
folder=False" ] || [ "$LEFT" = "folder=False" ] || fail "left on $WIN: $LEFT"
person_state > "$LOGS/person-after.txt" || fail "could not read the machine's state after the run"
harness_state > "$LOGS/harness-after.txt" || true
cmp -s "$LOGS/person-before.txt" "$LOGS/person-after.txt" || {
  diff "$LOGS/person-before.txt" "$LOGS/person-after.txt" | tee -a "$STEPS"
  fail "the machine's state is not as it was (registry, shortcuts, portable folder, ~\\.consensflow4 or webview data)"
}
if cmp -s "$LOGS/harness-before.txt" "$LOGS/harness-after.txt"; then
  HARNESS_NOTE="harness settings (times) unchanged"
elif [ "${STRICT_HARNESS_MTIME:-0}" = 1 ]; then
  diff "$LOGS/harness-before.txt" "$LOGS/harness-after.txt" | tee -a "$STEPS"
  fail "a harness's settings time changed (STRICT_HARNESS_MTIME=1)"
else
  HARNESS_NOTE="WARN: a harness's settings time changed (not by this run: everything here ran with HOME inside the run's folder): $(diff "$LOGS/harness-before.txt" "$LOGS/harness-after.txt" | grep '^[<>]' | tr '\n' ' ')"
fi
say ""
say "SUMMARY ($VERSION installed, windows-x64, $WIN, session $AGENT_SESSION)$SUMMARY"
say "untouched: ~\\.consensflow4 (names, sizes, times), HKCU ConsensFlow4 keys, Start menu and desktop shortcuts, $PROOT, WebView2 data (all as before)"
say "$HARNESS_NOTE"
say "no process, scheduled task or folder of the run left on $WIN"
say "ALL PASS in $(elapsed "$STARTED")s"
