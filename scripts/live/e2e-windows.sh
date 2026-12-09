#!/bin/sh
# ConsensFlow 4 on Windows, end to end, run from this Mac (scripts/live/e2e-windows.ps1 says the
# steps): a Chief and a worker give, ask and answer, change a file, have a wrong file sent back
# and corrected, and come back whole after the host is started again. No click from you.
#
#   scripts/live/e2e-windows.sh                    Pi, on the machine named zeewin2 in your ssh settings
#   scripts/live/e2e-windows.sh claude             Claude Code, in a folder you trusted (below)
#   WINDOWS_HOST=<ssh host> LIMIT=<seconds a step may take> scripts/live/e2e-windows.sh [pi|claude]
#
# It builds cf-host.exe and cf4.exe here for 64-bit Windows (with mingw-w64), copies them,
# Microsoft's console host (scripts/live/windows-conpty.sh) and the PowerShell script into
# %LOCALAPPDATA%\Temp\cf4-win-e2e on that machine, and runs the script there. The exit code is
# the run's verdict.
#
# Claude Code asks to trust a new folder, and the run does not answer that for you: it would
# save the trust in Claude Code's own settings. Once, on the Windows desktop, in PowerShell:
#   mkdir "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; cd "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; claude
# choose "Yes, I trust this folder", and /exit. The Claude run then uses that folder.
set -eu

HARNESS="${1:-pi}"
case "$HARNESS" in
    pi | claude) ;;
    *) echo "usage: $0 [pi|claude]" >&2; exit 2 ;;
esac
WINDOWS_HOST="${WINDOWS_HOST:-zeewin2}"
LIMIT="${LIMIT:-300}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET=x86_64-pc-windows-gnu

echo "Building cf-host.exe and cf4.exe for Windows..."
(cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    cargo build -q --release --target "$TARGET" -p cf-host -p cf4)

DIR="$(ssh -o BatchMode=yes "$WINDOWS_HOST" '$d = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-e2e"; New-Item -ItemType Directory -Force "$d\bin" | Out-Null; $d.Replace("\", "/")' | tr -d '\r')"
echo "Copying them to $WINDOWS_HOST:$DIR ..."
scp -q "$ROOT/target/$TARGET/release/cf-host.exe" "$ROOT/target/$TARGET/release/cf4.exe" "$WINDOWS_HOST:$DIR/bin/"
scp -q "$ROOT/scripts/live/e2e-windows.ps1" "$WINDOWS_HOST:$DIR/e2e-windows.ps1"
. "$ROOT/scripts/live/windows-conpty.sh"
put_conpty "$WINDOWS_HOST" "$DIR/bin"

PROJECT=""
if [ "$HARNESS" = claude ]; then
    PROJECT="$(ssh -o BatchMode=yes "$WINDOWS_HOST" '$t = Join-Path $env:LOCALAPPDATA "Temp\cf4-claude-trusted"; if (Test-Path $t) { $t.Replace("\", "/") }' | tr -d '\r')"
    if [ -z "$PROJECT" ]; then
        echo "Claude Code needs a folder it trusts, and there is none yet. Once, on the Windows desktop, in PowerShell:"
        echo '  mkdir "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; cd "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; claude'
        echo 'choose "Yes, I trust this folder", type /exit, and run this again.'
        exit 3
    fi
fi

echo "Running it there..."
ssh -o BatchMode=yes "$WINDOWS_HOST" "powershell -NoProfile -ExecutionPolicy Bypass -File \"$DIR/e2e-windows.ps1\" -Bin \"$DIR/bin\" -Harness $HARNESS -Limit $LIMIT ${PROJECT:+-Project \"$PROJECT\"}"
