#!/bin/sh
# ConsensFlow 4 on Windows, run from this Mac: does a harness's status (idle, working, its turn
# ended) reach the terminal layer through ConPTY? See scripts/live/status-check-windows.ps1.
#
#   scripts/live/status-check-windows.sh agy|claude|grok|muse        on the machine named zeewin2
#   WINDOWS_HOST=<ssh host> scripts/live/status-check-windows.sh agy
#   CONPTY=system scripts/live/status-check-windows.sh claude      with Windows' own ConPTY
#
# It builds the probe (crates/cf-panes/examples/conpty_probe.rs) here for 64-bit Windows,
# copies it, Microsoft's newer ConPTY (scripts/live/windows-conpty.sh) and the PowerShell script to
# %LOCALAPPDATA%\Temp\cf4-win-status-check on that machine, runs the check there over ssh, and
# prints the line that runs it in a PowerShell window on the desktop. A harness that is signed in
# only for the person at the desktop (agy asks for a sign-in over ssh) is run there.
set -eu

HARNESS="${1:-}"
case "$HARNESS" in
    agy | claude | grok | muse) ;;
    *) echo "usage: $0 agy|claude|grok|muse" >&2; exit 2 ;;
esac
WINDOWS_HOST="${WINDOWS_HOST:-zeewin2}"
CONPTY="${CONPTY:-beside}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET=x86_64-pc-windows-gnu

echo "Building the probe for Windows..."
(cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    cargo build -q --release --target "$TARGET" -p cf-panes --example conpty_probe)

DIR="$(ssh -o BatchMode=yes "$WINDOWS_HOST" '$d = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-status-check"; New-Item -ItemType Directory -Force "$d\beside", "$d\system" | Out-Null; $d.Replace("\", "/")' | tr -d '\r')"
echo "Copying it to $WINDOWS_HOST:$DIR ..."
for to in beside system; do
    scp -q "$ROOT/target/$TARGET/release/examples/conpty_probe.exe" "$WINDOWS_HOST:$DIR/$to/conpty_probe.exe"
done
scp -q "$ROOT/scripts/live/status-check-windows.ps1" "$WINDOWS_HOST:$DIR/status-check-windows.ps1"
. "$ROOT/scripts/live/windows-conpty.sh"
put_conpty "$WINDOWS_HOST" "$DIR/beside"

LINE="powershell -NoProfile -ExecutionPolicy Bypass -File \"$DIR/status-check-windows.ps1\" -Harness $HARNESS -Conpty $CONPTY"
echo "Running the check there over ssh..."
# Its exit code kept through tr (scripts/live/tests/app-run-windows.sh: a pipeline ends with its last
# command's code), and this script's own at the end, after the line for the desktop.
# shellcheck disable=SC3040
if ( set -o pipefail; ssh -o BatchMode=yes "$WINDOWS_HOST" "$LINE" | tr -d '\r' ); then CHECKED=0; else CHECKED=$?; fi
echo
echo "In a PowerShell window on the Windows desktop, the same check is:"
echo
echo "  $LINE" | sed 's#/#\\#g'
exit "$CHECKED"
