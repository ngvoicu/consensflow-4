#!/bin/sh
# Boards made by the two builds that made store layout 26 (e1ead30, e930be0) reopen with their
# messages intact under the current build, which has no human approval.
#
#   scripts/layout-26-reopen.sh <old commit>      e1ead30 or e930be0
#   OLD_BIN=<folder of that build's cf4 and cf-host> NEW_BIN=<folder of this one's>
#
# With the old build, in a scratch home: a project with a lead and two workers on a stand-in "pi"
# (a script on PATH that reports idle and does nothing, so that no model runs); human approval on;
# the lead gives one task that you approve, one that you decline, and writes a note to a worker
# that is left waiting for approval; the project closed, and the lead switched twice. Every
# message is written down (cf4 messages --all); the host stopped. Then the current build's host
# opens that store: every message must read the same, byte for byte; what waited for approval
# is brought; what was declined, and the hand-over the second Switch replaced, are not.
set -eu
OLD=${1:?which old commit}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OLD_BIN=${OLD_BIN:-$ROOT/target/old-$OLD/debug}
NEW_BIN=${NEW_BIN:-$ROOT/target/dev/debug}
RUN=$(mktemp -d "/tmp/cf4-layout-26-$OLD.XXXXXX")
mkdir -p "$RUN/bin" "$RUN/project"
export CONSENSFLOW4_HOME="$RUN/home" CF4_SOCKET="$RUN/home/host.sock"
cat > "$RUN/bin/pi" <<'EOF'
#!/bin/sh
printf '\033]7501;state=idle:app=standin\007'
exec sleep 600
EOF
chmod +x "$RUN/bin/pi"
log() { printf '%s\n' "$*" | tee -a "$RUN/steps.log"; }
fail() { log "FAIL $*"; echo "failed: $*" > "$RUN/verdict.txt"; exit 1; }
until_() { secs=$1; shift; i=0; while ! "$@"; do i=$((i + 1)); [ $i -lt $((secs * 4)) ] || return 1; sleep 0.25; done; }
cd "$RUN/project"
OLD_CF4="$OLD_BIN/cf4"
NEW_CF4="$NEW_BIN/cf4"
pass_of() { sqlite3 -readonly "$RUN/home/board.sqlite3" "SELECT pass FROM members WHERE name = '$1'"; }
running() { "$1" board | grep -E "^  $2 " | grep -Eqv "not running|not started|available|paused by person"; }

# The old build's board.
PATH="$RUN/bin:$PATH" "$OLD_BIN/cf-host" --socket "$CF4_SOCKET" > "$RUN/old-host.log" 2>&1 &
OLD_HOST=$!
until_ 20 test -S "$CF4_SOCKET" || fail "the old host did not come up"
"$OLD_CF4" project add > /dev/null
for m in "lead1 --role lead" "w1" "w2"; do
  # shellcheck disable=SC2086
  "$OLD_CF4" team add $m --harness pi > /dev/null
done
"$OLD_CF4" project approvals on > /dev/null
"$OLD_CF4" say lead1 "From the person: hello." > /dev/null
until_ 20 running "$OLD_CF4" lead1 || fail "lead1's terminal did not start"
LEAD=$(pass_of lead1)
as_lead() { CF4_MEMBER=$LEAD "$OLD_CF4" "$@"; }
as_lead task new "Approved task" --brief "Approved, and brought." --to w1 > /dev/null
A=$("$OLD_CF4" approvals | head -1 | cut -d' ' -f1)
"$OLD_CF4" approve "$A" > /dev/null
as_lead task new "Declined task" --brief "Declined, never brought." --to w2 > /dev/null
D=$("$OLD_CF4" approvals | head -1 | cut -d' ' -f1)
"$OLD_CF4" decline "$D" > /dev/null
until_ 20 running "$OLD_CF4" w1 || fail "w1's terminal did not start"
as_lead say w1 "A note that waits for approval." > /dev/null
W=$("$OLD_CF4" approvals | head -1 | cut -d' ' -f1)
"$OLD_CF4" project close > /dev/null
"$OLD_CF4" team switch lead1 --harness codex > /dev/null
"$OLD_CF4" team switch lead1 --harness pi > /dev/null
log "old build $OLD: approved $A, declined $D, waiting $W; lead1 switched twice while closed"
"$OLD_CF4" messages --all > "$RUN/messages-before.txt"
"$OLD_CF4" --json board > "$RUN/board-before.json"
sqlite3 -readonly "$RUN/home/board.sqlite3" "PRAGMA user_version" > "$RUN/layout-before.txt"
"$OLD_CF4" host stop > /dev/null
until_ 20 sh -c "! kill -0 $OLD_HOST 2>/dev/null" || fail "the old host did not end"

# The current build's host on the same store.
PATH="$RUN/bin:$PATH" "$NEW_BIN/cf-host" --socket "$CF4_SOCKET" > "$RUN/new-host.log" 2>&1 &
NEW_HOST=$!
trap '"$NEW_CF4" host stop > /dev/null 2>&1 || kill $NEW_HOST 2>/dev/null; log "kept: $RUN"' EXIT
until_ 20 test -S "$CF4_SOCKET" || fail "the new host did not come up"
"$NEW_CF4" messages --all > "$RUN/messages-after.txt"
"$NEW_CF4" --json board > "$RUN/board-after.json"
sqlite3 -readonly "$RUN/home/board.sqlite3" "PRAGMA user_version" > "$RUN/layout-after.txt"
log "layout $(cat "$RUN/layout-before.txt") -> $(cat "$RUN/layout-after.txt"); a copy kept: $(ls "$RUN/home" | grep layout- || echo none)"
cmp -s "$RUN/messages-before.txt" "$RUN/messages-after.txt" || fail "the messages differ: diff $RUN/messages-before.txt $RUN/messages-after.txt"
log "$(grep -c '^m-' "$RUN/messages-after.txt") messages, the same byte for byte"
withheld() { sqlite3 -readonly "$RUN/home/board.sqlite3" "SELECT withheld FROM messages WHERE id = ${1#m-}"; }
[ "$(withheld "$W")" = 0 ] || fail "$W, which waited for approval, is not brought"
[ "$(withheld "$D")" = 2 ] || fail "$D, declined, is not kept as declined: $(withheld "$D")"
REPLACED=$(sqlite3 -readonly "$RUN/home/board.sqlite3" "SELECT count(*) FROM messages WHERE kind = 'handover' AND withheld = 1")
log "$W brought now; $D kept, never brought; hand-overs kept as replaced: $REPLACED"
python3 - "$RUN/board-after.json" > "$RUN/unread.txt" <<'EOF'
import json, sys
b = json.load(open(sys.argv[1]))["board"]
print(" ".join(f"{m['name']}:{m['unread']}" for m in b["members"]))
EOF
log "unread after: $(cat "$RUN/unread.txt")"
echo passed > "$RUN/verdict.txt"
log "PASS: the board of $OLD reopened with its messages intact"
