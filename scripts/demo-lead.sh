#!/bin/sh
# ConsensFlow 4: one Lead builds a feature while the Chief is away, and the Chief checks it
# when it is back. A Chief, a lead and one worker on any of the six harnesses, on your own
# login, on small models.
#
#   scripts/demo-lead.sh codex                claude | codex | pi | devin | muse | agy
#   MODEL=<model> scripts/demo-lead.sh codex
#   WINDOW=0 scripts/demo-lead.sh codex       no window: the lead is briefed for you, and the
#                                             board is printed at the end
#   LIMIT=<seconds> scripts/demo-lead.sh codex   how long each half may take (900 by default)
#   WINDOW=0 DEFECT=1 scripts/demo-lead.sh codex  and then you ask the Chief to send lead1 a
#                                             defect: the lead fixes it, the Chief checks again
#
# What happens:
#   1. The Chief is stopped first: it is away for the whole of the lead's work.
#   2. You brief the lead (with the window: type to lead1 in its terminal; without: the script
#      writes the brief to it). The lead puts the feature on the board, gives the writing of
#      hello.txt to the worker w1, reads the file itself when w1 reports, accepts w1's task and
#      finishes the feature. Nobody clicks anything.
#   3. When the lead has finished, the script checks that exactly one message waits for the
#      Chief, the feature's result, and starts the Chief.
#   4. The Chief reads that one result, checks hello.txt on its own, accepts the feature or
#      sends a defect back to the lead, and tells you what it checked.
#   5. Ask the Chief, in its terminal, what it checked itself. Ask it to send a defect back to
#      the lead ("send lead1 this defect: hello.txt must also say bye on a second line"), and
#      the lead fixes it and finishes again: the Chief is brought one new result.
#
# It fails, with the reason, when the lead has not finished in time, when anything but the
# feature's one result waits for the Chief, when the feature is accepted with hello.txt not
# holding exactly the word hi, or when the Chief has not written to you since it accepted it
# (cf4-demo-verdict).
#
# The board does no git: the scratch project is a plain folder, for every harness but Claude
# Code, which has no way to trust a folder for one launch: for it the scratch project is a
# git worktree of this repository, which you have trusted, on a branch of its own, removed at
# the end. Everything happens in a scratch folder this script makes and names at the end.
# None of your harness settings are read or changed. In the scratch folder only, the three
# are started so that they do not ask before each step.
set -eu

HARNESS="${1:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
case "$HARNESS" in
    pi)     MODEL="${MODEL:-openai/gpt-5.6-luna}"; set -- --thinking low ;;
    codex)  MODEL="${MODEL:-gpt-5.6-luna}"; set -- -a never -s workspace-write -c 'model_reasoning_effort="low"' ;;
    claude) MODEL="${MODEL:-haiku}"; set -- --permission-mode acceptEdits ;;
    devin)  MODEL="${MODEL:-swe-2-1-low}"; set -- --permission-mode dangerous ;;
    muse)   MODEL="${MODEL:-}"; set -- --approval-mode never ;;
    agy)    MODEL="${MODEL:-gemini-4-hydrogen-low}"; set -- --dangerously-skip-permissions ;;
    *)      echo "usage: [WINDOW=0] $0 claude|codex|pi|devin|muse|agy" >&2; exit 2 ;;
esac

DEMO="$(mktemp -d /tmp/cf4-lead.XXXXXX)"
export CONSENSFLOW4_HOME="$DEMO/home"
export CF4_SOCKET="$DEMO/host.sock"
CF4="$ROOT/target/debug/cf4"
VERDICT_BIN="$ROOT/target/debug/cf4-demo-verdict"
BRANCH="cf4-lead-$$"
WINDOW="${WINDOW:-1}"
LIMIT="${LIMIT:-900}"

echo "Building the host, the pages and the window..."
(cd "$ROOT" && cargo build -q)
if [ "$WINDOW" = 1 ]; then
    (cd "$ROOT/apps/ui" && pnpm install --frozen-lockfile --silent && pnpm build >/dev/null)
    (cd "$ROOT/apps/desktop" && cargo build -q --features pages-inside)
fi

if [ "$HARNESS" = claude ]; then
    if git -C "$ROOT" rev-parse -q --verify "refs/heads/$BRANCH" >/dev/null; then
        echo "This repository already has a branch $BRANCH; the demo would use and delete it." >&2
        exit 2
    fi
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
case "$HARNESS" in
    codex) set -- "$@" -c "projects={\"$PROJECT\"={trust_level=\"trusted\"}}" ;;
    devin) set -- "$@" --respect-workspace-trust false ;;
    muse)  set -- "$@" --trust-workspace ;;
    agy)   set -- "$@" --settings "{\"trustedWorkspaces\":[\"$PROJECT\"]}" ;;
esac
# A team member, with the harness's own arguments: this script's own "$@".
add_member() { name="$1"; role="$2"; shift 2; "$CF4" team add "$name" --role "$role" --harness "$HARNESS" ${MODEL:+--model "$MODEL"} -- "$@" >/dev/null; }
add_member chief chief "$@"
add_member lead1 lead "$@"
add_member w1 worker "$@"
# Away for the whole of the lead's work.
"$CF4" team stop chief >/dev/null
# The lead's terminal is started now, for you to brief it there.
"$CF4" team start lead1 >/dev/null

BRIEF="Please get a file named hello.txt added to this project, holding the single word hi. Put the feature on the board, give the writing of the file to w1, and when w1 reports, read hello.txt yourself and check that it holds exactly the word hi before you accept it. Then finish the feature. The Chief is away and will check your result when it is back."

if [ "$WINDOW" = 1 ]; then
    echo
    echo "The window is opening. The Chief is stopped: it is away until the lead has finished."
    echo "Type this to lead1, in its terminal (the eye on its row shows it), and press Enter:"
    echo
    echo "  $BRIEF"
    echo
    echo "Then nothing needs a click. When the lead has finished, the Chief is started here and"
    echo "brought the one result. Ask the Chief, in its terminal, what it checked itself, and ask"
    echo "it to send lead1 a defect if you like. Close the window to end the demo."
    # Each look runs as a program of its own, whose number is kept: closing the window ends
    # it, and not only the shell that waits for it.
    judge() {
        "$VERDICT_BIN" "$@" &
        echo $! > "$DEMO/judge.pid"
        wait $!
    }
    (
        if judge --lead-finished lead1 "$PROJECT" "$LIMIT" > "$DEMO/lead.txt" 2>&1; then
            sed -n '1p' "$DEMO/lead.txt"
            feature="$(sed -n 's/^FEATURE //p' "$DEMO/lead.txt")"
            "$CF4" team start chief >/dev/null
            judge "$PROJECT" "$LIMIT" hello.txt hi "$feature" > "$DEMO/verdict.txt" 2>&1 || true
            head -1 "$DEMO/verdict.txt"
        else
            cp "$DEMO/lead.txt" "$DEMO/verdict.txt"
            head -1 "$DEMO/verdict.txt"
        fi
    ) &
    WATCH=$!
    "$ROOT/apps/desktop/target/debug/cf-desktop"
    if kill -0 "$WATCH" 2>/dev/null; then
        kill "$WATCH" 2>/dev/null || true
        # Only if that number is still the verdict's: a number is given again once its process is gone.
        pid="$(cat "$DEMO/judge.pid" 2>/dev/null || true)"
        case "$(ps -p "${pid:-0}" -o comm= 2>/dev/null)" in
            *cf4-demo-verdict) kill "$pid" 2>/dev/null || true ;;
        esac
        wait "$WATCH" 2>/dev/null || true
        echo "DEMO NOT DONE: the window was closed before the verdict."
        exit 1
    fi
    cat "$DEMO/verdict.txt"
    head -1 "$DEMO/verdict.txt" | grep -q '^DEMO PASSED' || exit 1
    exit 0
fi

"$CF4" say lead1 "$BRIEF" >/dev/null
echo "No window. lead1 is briefed; waiting up to $LIMIT s for it to finish while the Chief is away..."
verdict=0
if "$VERDICT_BIN" --lead-finished lead1 "$PROJECT" "$LIMIT" > "$DEMO/lead.txt" 2>&1; then
    sed -n '1p' "$DEMO/lead.txt"
    feature="$(sed -n 's/^FEATURE //p' "$DEMO/lead.txt")"
    echo "Starting the Chief; waiting up to $LIMIT s for it to check $feature and write to you..."
    "$CF4" team start chief >/dev/null
    "$VERDICT_BIN" "$PROJECT" "$LIMIT" hello.txt hi "$feature" || verdict=1
else
    cat "$DEMO/lead.txt"
    verdict=1
fi

if [ "$verdict" = 0 ] && [ "${DEFECT:-0}" = 1 ]; then
    # What you would type to the Chief: a concrete defect, for it to send straight to the lead.
    "$CF4" say chief "Please send lead1 this defect in $feature: hello.txt must also have a second line holding the single word bye. When lead1 has fixed it, check it yourself again, accept it, and tell me what you checked." >/dev/null
    echo "The Chief is asked to send lead1 a defect; waiting up to $LIMIT s for $feature to be sent back..."
    began=$(date +%s)
    while "$CF4" board 2>/dev/null | grep -q "^  $feature  finished  "; do
        if [ $(($(date +%s) - began)) -ge "$LIMIT" ]; then
            echo "DEMO FAILED: after $LIMIT s, the Chief has not sent $feature back."
            verdict=1
            break
        fi
        sleep 2
    done
    if [ "$verdict" = 0 ]; then
        echo "$feature is sent back to lead1; waiting up to $LIMIT s for the fix, the Chief's check, and its word to you..."
        "$VERDICT_BIN" "$PROJECT" "$LIMIT" hello.txt "$(printf 'hi\nbye')" "$feature" || verdict=1
    fi
fi
echo
"$CF4" board
echo
echo "What the Chief wrote to you:"
"$CF4" messages
exit "$verdict"
