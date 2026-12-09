#!/bin/sh
# ConsensFlow 4 on Windows, run from this Mac: a Chief gives one task to one worker and
# receives its result, on a Windows machine you reach by ssh, with no click from you.
#
#   scripts/live/demo-windows.sh                 Pi, on the machine named zeewin2 in your ssh settings
#   scripts/live/demo-windows.sh codex           Codex, with its own sandbox on (-s workspace-write)
#   WINDOWS_HOST=<ssh host> scripts/live/demo-windows.sh [pi|codex]
#   LIMIT=<seconds> MODEL=<model> scripts/live/demo-windows.sh [pi|codex]
#
# It builds cf-host.exe, cf4.exe and the demo's verdict (cf4-demo-verdict.exe, the same rules
# as on the Mac) here for 64-bit Windows (with mingw-w64), copies them and
# scripts/live/demo-windows.ps1 into a folder of its own on that machine
# (%LOCALAPPDATA%\Temp\cf4-win-demo) with Microsoft's newer ConPTY beside them
# (scripts/live/windows-conpty.sh), and runs the demo there. Both team members run the
# harness named, on the login it already has on that machine. The exit code is the demo's
# verdict.
#
# With Codex, the demo is run in a PowerShell window on the Windows desktop, not over ssh:
# Codex's Windows sandbox cannot start its programs in a logon with no desktop, which an ssh
# logon is. Over ssh the script copies everything, then prints the one line to paste there.
# ANY_SESSION=1 runs it over ssh all the same, to see that failure through the board.
set -eu

HARNESS="${1:-pi}"
case "$HARNESS" in
    pi | codex) ;;
    *) echo "usage: $0 [pi|codex]" >&2; exit 2 ;;
esac
WINDOWS_HOST="${WINDOWS_HOST:-zeewin2}"
MODEL="${MODEL:-}"
LIMIT="${LIMIT:-300}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET=x86_64-pc-windows-gnu

echo "Building cf-host.exe, cf4.exe and cf4-demo-verdict.exe for Windows..."
(cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    cargo build -q --release --target "$TARGET" -p cf-host -p cf4)

# The folder as that machine names it.
DIR="$(ssh -o BatchMode=yes "$WINDOWS_HOST" '$d = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-demo"; New-Item -ItemType Directory -Force "$d\bin" | Out-Null; $d.Replace("\", "/")' | tr -d '\r')"
echo "Copying them to $WINDOWS_HOST:$DIR ..."
scp -q "$ROOT/target/$TARGET/release/cf-host.exe" "$ROOT/target/$TARGET/release/cf4.exe" \
    "$ROOT/target/$TARGET/release/cf4-demo-verdict.exe" "$WINDOWS_HOST:$DIR/bin/"
scp -q "$ROOT/scripts/live/demo-windows.ps1" "$WINDOWS_HOST:$DIR/demo-windows.ps1"
# Microsoft's newer ConPTY beside the host, whose terminals then use it (scripts/live/windows-conpty.sh).
. "$ROOT/scripts/live/windows-conpty.sh"
put_conpty "$WINDOWS_HOST" "$DIR/bin"

echo "Running the demo there..."
ssh -o BatchMode=yes "$WINDOWS_HOST" "powershell -NoProfile -ExecutionPolicy Bypass -File \"$DIR/demo-windows.ps1\" -Bin \"$DIR/bin\" -Harness $HARNESS ${MODEL:+-Model \"$MODEL\"} -Limit $LIMIT ${ANY_SESSION:+-AnySession}"
