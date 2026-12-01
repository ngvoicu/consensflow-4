# Sourced by the Windows scripts. Puts Microsoft's newer ConPTY (conpty.dll and its
# OpenConsole.exe) into a folder on the Windows machine, beside the programs there.
#
# Windows' own ConPTY drops the answer to the status question Claude Code, Muse Code and agy
# ask their terminal, so they report nothing through it (proofs/CF4-W4/status-reply.md);
# portable-pty uses a conpty.dll found beside the running program, and Windows' own otherwise.
#
# Where the two files come from:
#   CONPTY_DIR=<folder on this Mac holding conpty.dll and OpenConsole.exe>   copied from there;
#   otherwise the copy Visual Studio Code keeps for its own terminal on that machine, the newest
#   one found, is copied, on that machine. Nothing is downloaded.
#
#   put_conpty <ssh host> <folder there, written with forward slashes>
put_conpty() {
    if [ -n "${CONPTY_DIR:-}" ]; then
        scp -q "$CONPTY_DIR/conpty.dll" "$CONPTY_DIR/OpenConsole.exe" "$1:$2/"
        echo "ConPTY: conpty.dll and OpenConsole.exe from $CONPTY_DIR"
        return 0
    fi
    ssh -o BatchMode=yes "$1" "\$to = '$2'.Replace('/', '\\'); \
        \$found = Get-ChildItem -Path (Join-Path \$env:LOCALAPPDATA 'Programs\\Microsoft VS Code') -Recurse -Filter conpty.dll -ErrorAction SilentlyContinue | \
            Where-Object { Test-Path (Join-Path \$_.DirectoryName 'OpenConsole.exe') } | \
            Sort-Object { [version](\$_.VersionInfo.FileVersion -replace '[^0-9.]', '') } -Descending | Select-Object -First 1; \
        if (-not \$found) { 'ConPTY: none found; the terminals use Windows'' own, and Claude Code, Muse Code and agy report no status. Set CONPTY_DIR.'; exit 0 }; \
        Copy-Item \$found.FullName, (Join-Path \$found.DirectoryName 'OpenConsole.exe') \$to -Force; \
        'ConPTY: ' + \$found.VersionInfo.FileVersion + ', the copy Visual Studio Code keeps on this machine'" | tr -d '\r'
}
