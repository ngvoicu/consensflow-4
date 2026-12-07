# shellcheck shell=sh
# Sourced by the Windows scripts (they set ROOT). Puts Microsoft's console host (conpty.dll and
# OpenConsole.exe) and its licence into a folder on the Windows machine, beside the programs
# there.
#
# Windows' own ConPTY drops the answer to the status question Claude Code, Muse Code and agy
# ask their terminal, so they report nothing through it (proofs/CF4-W4/status-reply.md);
# portable-pty uses a conpty.dll found beside the running program, and Windows' own otherwise.
#
# The files are ConsensFlow 3's: the NuGet package Microsoft.Windows.Console.ConPTY at its
# pinned version, checked against its pinned SHA-256 before anything in it is used, each time
# (crates/cf-conpty). The package is kept in .cache/conpty. When it is not there it is taken
# from a ConsensFlow 3 checkout beside this one (its own checked copy, used only when its
# SHA-256 is the pin's), or from CONPTY_SEED, and otherwise from nuget.org.
#
#   put_conpty <ssh host> <folder there, written with forward slashes>
put_conpty() {
    package="microsoft.windows.console.conpty.1.25.260930003.nupkg"
    seed="${CONPTY_SEED:-$ROOT/../consensflow/app/.cache/$package}"
    stage="$ROOT/target/conpty"
    (cd "$ROOT" && cargo build -q -p cf-conpty) || return 1
    said="$("$ROOT/target/debug/cf-conpty" --cache "$ROOT/.cache/conpty" --into "$stage" --seed "$seed")" || return 1
    printf '%s\n' "$said" | grep -v '^conpty: /' || true
    scp -q "$stage/conpty.dll" "$stage/OpenConsole.exe" "$stage/OpenConsole-LICENSE.txt" "$1:$2/"
    echo "ConPTY: conpty.dll, OpenConsole.exe and OpenConsole-LICENSE.txt put in $1:$2"
}
