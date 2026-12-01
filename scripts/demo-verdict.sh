#!/bin/sh
# Whether the unattended demo's feature landed. It passes when all three hold:
#
#   - T-1 is finished: its result was accepted;
#   - FILE in the project's folder holds exactly WORD, with one line end after it or none;
#   - once T-1 is finished, something from the team waits unread for you. The demo asks the
#     Chief to tell you what was done and what it checked; the no-window demo prints it.
#
#   CF4=<cf4> CF4_SOCKET=<socket> scripts/demo-verdict.sh <project folder> [seconds] [FILE] [WORD]
#
# It waits up to the seconds given (600 when none are given). It exits 0 when everything
# holds. It exits 1 at once if T-1 was accepted with FILE missing or wrong, and otherwise
# when the time is up, with the reason and the board as it stands. It only reads the board
# and the file: what was written to you stays unread.
set -eu

PROJECT="$1"
LIMIT="${2:-600}"
FILE="${3:-hello.txt}"
WORD="${4:-hi}"
CF4="${CF4:-cf4}"

board() { "$CF4" --project "$PROJECT" board 2>/dev/null || true; }

failed() {
    echo "DEMO FAILED: $1"
    echo
    board
    exit 1
}

began=$(date +%s)
finished=0
while :; do
    now="$(board)"
    if [ "$finished" = 0 ] && printf '%s\n' "$now" | grep -q '^  T-1  finished  '; then
        finished=1
        # Accepted: the file is as the Chief let it stand. It is looked at once.
        if [ ! -f "$PROJECT/$FILE" ]; then
            failed "T-1 was accepted, but there is no $FILE in the project's folder."
        fi
        # What the file holds, line ends and all ("x" keeps the last line end).
        got="$(cat "$PROJECT/$FILE"; printf x)"
        got="${got%x}"
        if [ "$got" != "$WORD" ] && [ "$got" != "$WORD
" ]; then
            shown="${got%
}"
            failed "T-1 was accepted, but $FILE holds \"$(printf '%s' "$shown" | head -c 80)\" and not \"$WORD\"."
        fi
    fi
    if [ "$finished" = 1 ] && printf '%s\n' "$now" | grep -q '^For you: '; then
        echo "DEMO PASSED: T-1 is finished, $FILE holds $WORD, and you were written to; read it with: cf4 inbox"
        exit 0
    fi
    if [ $(($(date +%s) - began)) -ge "$LIMIT" ]; then
        if [ "$finished" = 0 ]; then
            line="$(printf '%s\n' "$now" | grep '^  T-1  ' || true)"
            failed "after $LIMIT s, T-1 is not finished (${line:-it is not on the board})."
        fi
        failed "after $LIMIT s, T-1 is finished, but nothing from the team waits for you."
    fi
    sleep 1
done
