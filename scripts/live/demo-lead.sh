#!/bin/sh
# ConsensFlow 4: a Lead finishes feature A and starts feature B while the Chief is away. The
# Chief, brought back, is brought A's one result, finds a defect in A, and sends it straight
# back to the Lead while B is under way; the Lead fixes A beside B, and the Chief checks both.
# A Chief, a lead and two workers, on your own login, on small models.
#
#   scripts/live/demo-lead.sh pi                   pi | codex | claude | devin | muse | agy
#   MODEL=<model> EFFORT=<effort> scripts/live/demo-lead.sh pi   from `cf4 models pi`; EFFORT= for
#                                             the harness's own
#   WINDOW=0 scripts/live/demo-lead.sh pi          no window: the lead is briefed for you, and the
#                                             board is printed at the end
#   LIMIT=<seconds> scripts/live/demo-lead.sh pi   how long each half may take (900 by default)
#   WINDOW=pages scripts/live/demo-lead.sh pi      the window's pages in a browser instead of the
#                                             app, through the dev server's bridge to this run
#
# What happens:
#   1. The Chief is stopped first: it is away until the lead has finished A and started B.
#   2. You brief the lead (with the window: type to lead1 in its terminal; without: the script
#      writes the brief to it). The lead puts A on the board, gives the writing of hello.txt
#      to a worker, reads the file itself when the worker reports, accepts the worker's task
#      and finishes A. Finishing frees it: it starts B (bye.txt) at once. B has one step more
#      than A (a second worker reads bye.txt on its own), so that B is still under way when
#      the Chief is back.
#   3. When A is finished and B is in the lead's hand, the script checks that exactly one
#      message waits for the Chief, A's result. It then changes hello.txt to "hi!": a defect
#      planted for the Chief to find on its own. Then it starts the Chief.
#   4. The Chief is brought A's result once. What it checks is its own decision; the board
#      does not ask it to check anything. Finding the defect, it sends it back to lead1 with
#      cf4 task rework. B stays in the lead's hand as it was; the lead fixes A beside it and
#      finishes A again, which brings the Chief one new result. The Chief records what it
#      verified with cf4 task check: the board shows "Checked by Chief" and tells you.
#
# It fails, with the reason (cf4-demo-verdict), when: the lead has not finished A and started
# B in time; anything but A's one result waits for the Chief while it is away; B is finished
# before the defect reaches the lead; a finish brings the Chief more than one result; the
# Chief records a check of a file that holds the wrong bytes; you wrote anything on the board
# but the brief; or the time is up.
#
# The board does no git: the scratch project is a plain folder, for every harness but Claude
# Code, which has no way to trust a folder for one launch: for it the scratch project is a
# git worktree of this repository, which you have trusted, on a branch of its own, removed at
# the end. Everything happens in a scratch folder this script makes and names at the end.
# None of your harness settings are read or changed. Each harness's adapter trusts the scratch
# folder for the launch and starts it without asking before it acts, as for every team member.
# Each member's model and effort are named as the person picks them (cf4 team add --model
# --effort), from the harness's own list, which the host checks them against; no arguments.
set -eu

HARNESS="${1:-}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
case "$HARNESS" in
    pi)     MODEL="${MODEL:-openai/gpt-5.6-luna}"; EFFORT="${EFFORT-low}" ;;
    codex)  MODEL="${MODEL:-gpt-5.6-luna}"; EFFORT="${EFFORT-low}" ;;
    claude) MODEL="${MODEL:-claude-haiku-5-5}"; EFFORT="${EFFORT-low}" ;;
    devin)  MODEL="${MODEL:-swe-2-1}"; EFFORT="${EFFORT-low}" ;;
    muse)   MODEL="${MODEL:-}"; EFFORT="${EFFORT-}" ;;
    agy)    MODEL="${MODEL:-gemini-4-hydrogen-low}"; EFFORT="${EFFORT-}" ;;
    *)      echo "usage: [WINDOW=0] $0 pi|codex|claude|devin|muse|agy" >&2; exit 2 ;;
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
    # What everyone wrote to everyone, for the record, before the host goes.
    "$CF4" messages --all > "$DEMO/messages.txt" 2>/dev/null || true
    "$CF4" host stop >/dev/null 2>&1 || kill "$HOST" 2>/dev/null
    wait "$HOST" 2>/dev/null || true
    if [ "$HARNESS" = claude ]; then
        cd "$ROOT"
        git worktree remove --force "$DEMO/project" 2>/dev/null || true
        git branch -q -D "$BRANCH" 2>/dev/null || true
    fi
    echo "The scratch folder is $DEMO (every message of the run: $DEMO/messages.txt)"
}
trap finish EXIT
while [ ! -S "$CF4_SOCKET" ]; do sleep 0.2; done

"$CF4" project add --harness "$HARNESS" ${MODEL:+--model "$MODEL"} ${EFFORT:+--effort "$EFFORT"} >/dev/null
# A team member, with the harness's own arguments: this script's own "$@".
add_member() { "$CF4" team add "$1" --role "$2" --harness "$HARNESS" ${3:+--tier "$3"} ${MODEL:+--model "$MODEL"} ${EFFORT:+--effort "$EFFORT"} >/dev/null; }
add_member lead1 lead
add_member w1 worker standard
add_member w2 worker light
# Away until the lead has finished A and started B.
"$CF4" team stop chief >/dev/null
# The lead's terminal is started now, for you to brief it there.
"$CF4" team start lead1 >/dev/null

BRIEF="Please build two features in this project, one after the other. Feature A: a file named hello.txt holding the single word hi. Feature B: a file named bye.txt holding the single word bye. For each: put it on the board, give the writing of its file to a worker, and when the worker reports, read the file yourself and check that it holds exactly its word before you accept the worker's task; then finish the feature and go straight on to the next. For B, before you finish it, also give the other worker a task to read bye.txt on its own and report its exact bytes, and accept that too. The Chief is away and will check your results when it is back."

# The second half: A's one result for the Chief, the planted defect, the Chief back, and the
# verdict on the rest. Writes the verdict's lines to $DEMO/verdict.txt; exits 0 when it passed.
second_half() {
    away="$1"
    sed -n '1p' "$away"
    features="$(sed -n 's/^FEATURES //p' "$away")"
    a="${features% *}"
    b="${features#* }"
    printf 'hi!\n' > "$PROJECT/hello.txt"
    echo "Planted: hello.txt now holds \"hi!\", a defect in $a for the Chief to find on its own."
    echo "Starting the Chief; waiting up to $LIMIT s for it to send the defect back, $a to be fixed beside $b, and both to be checked..."
    "$CF4" team start chief >/dev/null
    $RUN "$VERDICT_BIN" --lead-demo lead1 "$PROJECT" "$LIMIT" "$a" hello.txt hi "$b" bye.txt bye
}
# How the verdict is run: with the window, as a program whose number is kept (judge, below).
RUN=""

if [ "$WINDOW" != 0 ]; then
    echo
    echo "The window is opening. The Chief is stopped: it is away until the lead has finished A and started B."
    echo "Type this to lead1, in its terminal (the eye on its row shows it), and press Enter:"
    echo
    echo "  $BRIEF"
    echo
    echo "Then nothing needs a click. When A is finished and B started, the script plants a defect"
    echo "in hello.txt and starts the Chief. You can ask the Chief, in its terminal, what it checked"
    echo "itself. Close the window to end the demo."
    # Each look runs as a program of its own, whose number is kept: closing the window ends
    # it, and not only the shell that waits for it.
    judge() {
        "$@" &
        echo $! > "$DEMO/judge.pid"
        wait $!
    }
    RUN=judge
    (
        if judge "$VERDICT_BIN" --lead-away lead1 "$PROJECT" "$LIMIT" > "$DEMO/away.txt" 2>&1; then
            second_half "$DEMO/away.txt" > "$DEMO/verdict.txt" 2>&1 || true
        else
            cp "$DEMO/away.txt" "$DEMO/verdict.txt"
        fi
        grep -m1 '^DEMO' "$DEMO/verdict.txt" || head -1 "$DEMO/verdict.txt"
    ) &
    WATCH=$!
    if [ "$WINDOW" = pages ]; then
        echo "The window's pages, in a browser: CF4_DEV_BRIDGE=1 CF4_SOCKET=$CF4_SOCKET pnpm -C $ROOT/apps/ui dev"
        wait "$WATCH" || true
    else
        # However the window ends, the verdict is said below.
        "$ROOT/apps/desktop/target/debug/cf-desktop" || true
    fi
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
    grep -q '^DEMO PASSED' "$DEMO/verdict.txt" || exit 1
    exit 0
fi

"$CF4" say lead1 "$BRIEF" >/dev/null
echo "No window. lead1 is briefed; waiting up to $LIMIT s for it to finish A and start B while the Chief is away..."
verdict=0
if "$VERDICT_BIN" --lead-away lead1 "$PROJECT" "$LIMIT" > "$DEMO/away.txt" 2>&1; then
    second_half "$DEMO/away.txt" || verdict=1
else
    cat "$DEMO/away.txt"
    verdict=1
fi
echo
"$CF4" board
echo
echo "What was written to you:"
"$CF4" messages
exit "$verdict"
