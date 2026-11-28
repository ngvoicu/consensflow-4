#!/bin/sh
# ConsensFlow 4, step 4: a Chief and one worker finish one task on any of the six harnesses.
#
#   scripts/demo-step4.sh codex          claude | codex | pi | devin | muse | agy
#   MODEL=<model> scripts/demo-step4.sh codex
#
# Both seats run that harness on your own login, on a small model. Everything happens in a
# scratch folder this script makes and names at the end. None of your harness settings are
# read or changed. In the scratch folder only, the seats are started so that they do not ask
# before each step, and the Chief is told that its folder is trusted: in a project of your
# own, both are yours to decide.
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

echo "Building..."
(cd "$ROOT" && cargo build -q)

if [ "$HARNESS" = claude ]; then
    # This run makes two branches in this repository and deletes them at its end. One that
    # is there already is yours, and is left alone.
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
WATCH=""
finish() {
    [ -n "$WATCH" ] && kill "$WATCH" 2>/dev/null
    "$CF4" host stop >/dev/null 2>&1 || kill "$HOST" 2>/dev/null
    wait "$HOST" 2>/dev/null || true
    if [ "$HARNESS" = claude ]; then
        # Everything this run put into the repository is taken out again.
        cd "$ROOT"
        git worktree remove --force "$DEMO/home/copies/project/T-1" 2>/dev/null || true
        git worktree remove --force "$DEMO/project" 2>/dev/null || true
        git branch -q -D cf4/T-1 2>/dev/null || true
        git branch -q -D "$BRANCH" 2>/dev/null || true
    fi
}
trap finish EXIT
while [ ! -S "$CF4_SOCKET" ]; do sleep 0.2; done

"$CF4" project add
"$CF4" seat add w1 --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@"
# The Chief works in the project's own folder, which here is new to the harness.
case "$HARNESS" in
    codex) set -- "$@" -c "projects={\"$PROJECT\"={trust_level=\"trusted\"}}" ;;
    devin) set -- "$@" --respect-workspace-trust false ;;
    muse)  set -- "$@" --trust-workspace ;;
    agy)   set -- "$@" --settings "{\"trustedWorkspaces\":[\"$PROJECT\"]}" ;;
esac
"$CF4" seat add chief --role chief --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@"
# A seat that asks before a step waits for an answer in its terminal, and nobody is at these.
# Claude Code asks before a shell command here (it is not started in its never-ask mode: its
# scratch project is a worktree of this repository), so the task says to do without one.
"$CF4" say chief "Please get a file named hello.txt added to this project, containing the single word hi. Write one task for it, give it to w1, and accept it when it is done. Say in the task that the file is to be written directly, with no shell command and no git command. Then tell me it is in."

echo
echo "The board, shown again each time it changes (up to 5 minutes):"
"$CF4" board --watch &
WATCH=$!
tries=0
asking=0
until "$CF4" board | grep -q 'T-1  finished' || [ "$tries" -ge 150 ]; do
    # Ten seconds of a seat waiting for an answer: nobody will give it one here.
    if "$CF4" board | grep -q '^  [^ ]*  [a-z]*  [a-z]*  blocked: '; then
        asking=$((asking + 1))
        [ "$asking" -ge 5 ] && break
    else
        asking=0
    fi
    sleep 2
    tries=$((tries + 1))
done
# The Chief's turn ends a moment after it accepts.
tries=0
while "$CF4" board | grep -q '^  chief .* working' && [ "$tries" -lt 30 ]; do
    sleep 2
    tries=$((tries + 1))
done
{ kill "$WATCH" && wait "$WATCH"; } 2>/dev/null || true
WATCH=""

if [ "$asking" -ge 5 ]; then
    echo
    echo "A seat asked before a step, and nobody is at its terminal to answer:"
    "$CF4" board | grep '^  [^ ]*  [a-z]*  [a-z]*  blocked: '
    echo "In the window you would answer it there. Run the demo again: a small model does"
    echo "not choose that step every time."
    exit 1
fi

echo
echo "The project's last commits:"
git log --oneline -3
echo "hello.txt: $(cat hello.txt 2>/dev/null || echo '(not there)')"
echo
echo "Messages for you on the board:"
"$CF4" inbox
echo
echo "The Chief's terminal at the end:"
"$CF4" screen chief | grep -v '^[[:space:]]*$' | tail -25
echo
echo "The scratch folder is $DEMO"
"$CF4" board | grep -q 'T-1  finished'
