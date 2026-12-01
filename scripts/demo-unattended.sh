#!/bin/sh
# ConsensFlow 4: one small feature from start to end with no click from you. A Chief and one
# worker on any of the six harnesses, on your own login, on small models.
#
#   scripts/demo-unattended.sh codex          claude | codex | pi | devin | muse | agy
#   MODEL=<model> scripts/demo-unattended.sh codex
#   WINDOW=0 scripts/demo-unattended.sh codex     no window: it prints the board and ends
#   LIMIT=<seconds> scripts/demo-unattended.sh codex   how long it may take (600 by default)
#
# It fails, with the reason, when T-1 is not finished in time, when it was accepted with
# hello.txt missing or not holding exactly the word hi (its bytes are compared: one line end
# after it or none), or when the Chief has not written to you since it accepted T-1 (an
# earlier line of the Chief's does not count): cf4-demo-verdict. Without a window it then
# exits 1; with one, it says so here at once and exits 1 when the window is closed.
#
# You give the feature to the Chief. The Chief writes a task and gives it to the worker; the
# worker makes the change in the project's folder; the Chief checks it itself there, accepts
# the result, and tells you what was done and what it checked. Then ask the Chief anything
# in its terminal: what was done, what it checked, and how.
#
# The board does no git: nothing is copied, merged or committed by it. The scratch project
# is a plain folder.
#
# There is no lead yet: the Chief does here what a lead will do for its feature (delegate,
# review, check, accept), and nobody above it checks its work a second time.
#
# Everything happens in a scratch folder this script makes and names at the end. None of your
# harness settings are read or changed. In the scratch folder only, both are started so
# that they do not ask before each step, and the Chief is told that its folder is trusted.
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
    agy)    MODEL="${MODEL:-gemini-4-hydrogen-low}"; set -- --dangerously-skip-permissions ;;
    *)      echo "usage: [WINDOW=0] $0 claude|codex|pi|devin|muse|agy" >&2; exit 2 ;;
esac

DEMO="$(mktemp -d /tmp/cf4-demo.XXXXXX)"
export CONSENSFLOW4_HOME="$DEMO/home"
export CF4_SOCKET="$DEMO/host.sock"
CF4="$ROOT/target/debug/cf4"
VERDICT_BIN="$ROOT/target/debug/cf4-demo-verdict"
BRANCH="cf4-demo-$$"

WINDOW="${WINDOW:-1}"
echo "Building the host, the pages and the window..."
(cd "$ROOT" && cargo build -q)
if [ "$WINDOW" = 1 ]; then
    (cd "$ROOT/apps/ui" && pnpm install --frozen-lockfile --silent && pnpm build >/dev/null)
    (cd "$ROOT/apps/desktop" && cargo build -q --features pages-inside)
fi

if [ "$HARNESS" = claude ]; then
    for name in "$BRANCH"; do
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
    echo demo > README.md
fi
PROJECT="$(pwd -P)"

"$ROOT/target/debug/cf-host" --socket "$CF4_SOCKET" &
HOST=$!
finish() {
    "$CF4" host stop >/dev/null 2>&1 || kill "$HOST" 2>/dev/null
    wait "$HOST" 2>/dev/null || true
    if [ "$HARNESS" = claude ]; then
        cd "$ROOT"
        git worktree remove --force "$DEMO/project" 2>/dev/null || true
        git branch -q -D "$BRANCH" 2>/dev/null || true
    fi
    echo "The scratch folder is $DEMO"
}
trap finish EXIT
while [ ! -S "$CF4_SOCKET" ]; do sleep 0.2; done

"$CF4" project add >/dev/null
# Both work in the project's own folder, which here is new to the harness.
case "$HARNESS" in
    codex) set -- "$@" -c "projects={\"$PROJECT\"={trust_level=\"trusted\"}}" ;;
    devin) set -- "$@" --respect-workspace-trust false ;;
    muse)  set -- "$@" --trust-workspace ;;
    agy)   set -- "$@" --settings "{\"trustedWorkspaces\":[\"$PROJECT\"]}" ;;
esac
"$CF4" team add w1 --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@" >/dev/null
"$CF4" team add chief --role chief --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@" >/dev/null
"$CF4" say chief "This is yours from start to end; I will not click or approve anything. Please get a file named hello.txt added to this project, containing the single word hi. Write one task for it and give it to w1; say in the task that the file is to be written directly, with no shell command and no git command. When w1 reports, check it yourself: read hello.txt in this folder, and confirm it holds exactly the word hi. If it is right, accept the result with cf4 task accept T-1. If it is not, send it back with what to change. When it is accepted, tell me with cf4 say you: what was done, and what you checked yourself." >/dev/null

LIMIT="${LIMIT:-600}"
if [ "$WINDOW" != 1 ]; then
    # No window: the verdict is waited for, and the board is printed as it stands.
    echo "No window. Waiting up to $LIMIT s for the task to be accepted and the Chief to tell you..."
    verdict=0
    "$VERDICT_BIN" "$PROJECT" "$LIMIT" || verdict=1
    echo
    "$CF4" board
    echo
    echo "What the Chief wrote to you:"
    "$CF4" inbox
    echo
    echo "What is in the project's folder now:"
    ls "$PROJECT"
    exit "$verdict"
fi

# With the window: the verdict is said here as soon as it is known; the window stays open.
"$VERDICT_BIN" "$PROJECT" "$LIMIT" > "$DEMO/verdict.txt" 2>&1 &
VERDICT=$!
(while kill -0 "$VERDICT" 2>/dev/null; do sleep 1; done; head -1 "$DEMO/verdict.txt") &

echo
echo "The window is opening. Nothing needs a click. In it:"
echo "  - the board shows T-1 go from Queued to Working, Done and Finished by itself"
echo "  - the eye on the worker's row shows its terminal beside the Chief's"
echo "  - when the Chief has told you (For you, at the top), type to it in its terminal, on"
echo "    the right: ask what landed, and what it checked itself"
echo "Close the window to end the demo."
"$ROOT/apps/desktop/target/debug/cf-desktop"
if kill -0 "$VERDICT" 2>/dev/null; then
    kill "$VERDICT" 2>/dev/null || true
    echo "DEMO NOT DONE: the window was closed before the verdict."
    exit 1
fi
cat "$DEMO/verdict.txt"
head -1 "$DEMO/verdict.txt" | grep -q '^DEMO PASSED' || exit 1
