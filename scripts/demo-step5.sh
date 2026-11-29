#!/bin/sh
# ConsensFlow 4, step 5: the window. A Chief and one worker on any of the six harnesses, a
# small task between them, and the window open on their board and their terminals.
#
#   scripts/demo-step5.sh codex          claude | codex | pi | devin | muse | agy
#   MODEL=<model> scripts/demo-step5.sh codex
#
# Both seats run that harness on your own login, on a small model. Everything happens in a
# scratch folder this script makes and names at the end. None of your harness settings are
# read or changed. In the scratch folder only, the seats are started so that they do not ask
# before each step, and the Chief is told that its folder is trusted.
#
# The window stays open until you close it; then the host and everything it runs are ended.
# Nothing is put into /Applications.
#
# Claude Code has no way to trust a folder for one launch. For it, the scratch project is a
# git worktree of this repository, which you have trusted in Claude Code, on a branch of its
# own; the worktree and the branch are removed at the end.
set -eu

HARNESS="${1:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
case "$HARNESS" in
    pi)     MODEL="${MODEL:-openai/gpt-5.6-luna}"; set -- --no-session --thinking low ;;
    codex)  MODEL="${MODEL:-gpt-5.6-luna}"; set -- -a never -s workspace-write -c 'model_reasoning_effort="low"' ;;
    claude) MODEL="${MODEL:-haiku}"; set -- --permission-mode acceptEdits ;;
    devin)  MODEL="${MODEL:-swe-2-1-low}"; set -- --permission-mode dangerous ;;
    muse)   MODEL="${MODEL:-}"; set -- --approval-mode never ;;
    agy)    MODEL="${MODEL:-gemini-3.8-flash-low}"; set -- --dangerously-skip-permissions ;;
    *)      echo "usage: $0 claude|codex|pi|devin|muse|agy" >&2; exit 2 ;;
esac

DEMO="$(mktemp -d /tmp/cf4-demo.XXXXXX)"
export CONSENSFLOW4_HOME="$DEMO/home"
export CF4_SOCKET="$DEMO/host.sock"
CF4="$ROOT/target/debug/cf4"
BRANCH="cf4-demo-$$"

echo "Building the host, the pages and the window..."
(cd "$ROOT" && cargo build -q)
(cd "$ROOT/apps/ui" && pnpm install --frozen-lockfile --silent && pnpm build >/dev/null)
(cd "$ROOT/apps/desktop" && cargo build -q --features pages-inside)

if [ "$HARNESS" = claude ]; then
    for name in cf4/T-1 "$BRANCH"; do
        if git -C "$ROOT" rev-parse -q --verify "refs/heads/$name" >/dev/null; then
            echo "This repository already has a branch $name; the demo would use and delete it." >&2
            exit 2
        fi
    done
    git -C "$ROOT" worktree add -q -b "$BRANCH" "$DEMO/project" HEAD
    cd "$DEMO/project"
else
    mkdir -p "$DEMO/project"
    cd "$DEMO/project"
    git init -q -b main
    echo demo > README.md
    git add README.md
    git -c user.name=Demo -c user.email=demo@example.com commit -q -m start
fi
PROJECT="$(pwd -P)"

"$ROOT/target/debug/cf-host" --socket "$CF4_SOCKET" &
HOST=$!
finish() {
    "$CF4" host stop >/dev/null 2>&1 || kill "$HOST" 2>/dev/null
    wait "$HOST" 2>/dev/null || true
    if [ "$HARNESS" = claude ]; then
        cd "$ROOT"
        git worktree remove --force "$DEMO/home/copies/project/T-1" 2>/dev/null || true
        git worktree remove --force "$DEMO/project" 2>/dev/null || true
        git branch -q -D cf4/T-1 2>/dev/null || true
        git branch -q -D "$BRANCH" 2>/dev/null || true
    fi
    echo "The scratch folder is $DEMO"
}
trap finish EXIT
while [ ! -S "$CF4_SOCKET" ]; do sleep 0.2; done

"$CF4" project add >/dev/null
"$CF4" seat add w1 --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@" >/dev/null
# The Chief works in the project's own folder, which here is new to the harness.
case "$HARNESS" in
    codex) set -- "$@" -c "projects={\"$PROJECT\"={trust_level=\"trusted\"}}" ;;
    devin) set -- "$@" --respect-workspace-trust false ;;
    muse)  set -- "$@" --trust-workspace ;;
    agy)   set -- "$@" --settings "{\"trustedWorkspaces\":[\"$PROJECT\"]}" ;;
esac
"$CF4" seat add chief --role chief --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@" >/dev/null
"$CF4" say chief "Please get a file named hello.txt added to this project, containing the single word hi. Write one task for it and give it to w1. Say in the task that the file is to be written directly, with no shell command and no git command. Do not accept it: I will look at it in the window and accept it myself. Tell me when it is done." >/dev/null

echo
echo "The window is opening. In it:"
echo "  - the Chief's terminal, on the right, is yours to type in"
echo "  - the eye on the worker's row shows its terminal beside the Chief's; it is read only"
echo "    until you switch typing on"
echo "  - when T-1 is Done, click it, look at Changes, and Accept it. The Done column is at the"
echo "    board's right: drag the divider between the board and the terminals, or scroll the"
echo "    board sideways"
echo "Close the window to end the demo."
"$ROOT/apps/desktop/target/debug/cf-desktop"
