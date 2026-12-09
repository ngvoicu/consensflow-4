#!/bin/sh
# The tests that hold on Windows, built on this Mac and run on a Windows machine you reach by
# ssh. No harness is started: these are the crates' own tests.
#
#   scripts/live/windows-tests.sh                the machine named zeewin2 in your ssh settings
#   WINDOWS_HOST=<ssh host> scripts/live/windows-tests.sh
#
# What runs there: cf-base's and cf-host's tests, whole; cf-process's Windows tests
# (`windows::`); cf-panes' Windows tests (`windows_tests`), with Microsoft's newer ConPTY beside
# them. The other tests of cf-process and
# cf-panes start `/bin/sh` and read `ps`, and hold on Unix only. Exits 1 when any fails.
set -eu

WINDOWS_HOST="${WINDOWS_HOST:-zeewin2}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET=x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc

# The test program cargo built for one crate.
built() {
    (cd "$ROOT" && cargo test -q --no-run --target "$TARGET" -p "$1" --lib --message-format json 2>/dev/null) |
        python3 -c 'import json, sys
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m.get("profile", {}).get("test"):
        print(m["executable"])'
}

DIR="$(ssh -o BatchMode=yes "$WINDOWS_HOST" '$d = Join-Path $env:LOCALAPPDATA "Temp\cf4-win-demo\tests"; New-Item -ItemType Directory -Force $d | Out-Null; $d.Replace("\", "/")' | tr -d '\r')"
# Microsoft's newer ConPTY beside the test programs (scripts/live/windows-conpty.sh): cf-panes' test
# of a harness's status question needs it, as the host does.
. "$ROOT/scripts/live/windows-conpty.sh"
put_conpty "$WINDOWS_HOST" "$DIR"
failed=0
for spec in "cf-base:" "cf-host:" "cf-process:windows::" "cf-panes:windows_tests"; do
    crate="${spec%%:*}"
    filter="${spec#*:}"
    exe="$(built "$crate" | tail -1)"
    if [ -z "$exe" ]; then
        echo "$crate: its tests were not built for Windows"
        failed=1
        continue
    fi
    name="$(echo "$crate" | tr - _)_tests.exe"
    scp -q "$exe" "$WINDOWS_HOST:$DIR/$name"
    result="$(ssh -o BatchMode=yes "$WINDOWS_HOST" "Set-Location \"$DIR\"; .\\$name $filter --test-threads=1 2>&1 | Select-String -Pattern 'FAILED|panicked|test result' | ForEach-Object { \$_.Line }; exit \$LASTEXITCODE")" || failed=1
    echo "$crate${filter:+ ($filter)}:"
    echo "$result" | sed 's/^/  /'
done
exit "$failed"
