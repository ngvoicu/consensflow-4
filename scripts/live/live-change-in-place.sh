#!/bin/sh
# TEAM-13, live: a Lead's effort is changed within its harness in the middle of its turn. Its
# turn is not cut; once it is at rest its terminal is started again on its own conversation,
# at the new effort; and it still knows what was said before the restart.
#
#   scripts/live/live-change-in-place.sh            Pi, openai/gpt-5.6-luna, low then medium
#   MODEL=<model> FROM=<effort> TO=<effort> scripts/live/live-change-in-place.sh pi
#
# A scratch host and project in /tmp; your own Pi login. Nothing of your harness settings is
# changed: their times are noted before and after. Verdict in <run>/verdict.txt.
set -eu
HARNESS=${1:-pi}
MODEL=${MODEL:-openai/gpt-5.6-luna}
FROM=${FROM:-low}
TO=${TO:-medium}
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
RUN=$(mktemp -d /tmp/cf4-live-change.XXXXXX)
export CONSENSFLOW4_HOME="$RUN/home" CF4_SOCKET="$RUN/host.sock"
# The binaries: built here, or BIN=<folder> holding cf4 and cf-host already built.
BIN=${BIN:-}
if [ -z "$BIN" ]; then (cd "$ROOT" && CARGO_TARGET_DIR=target/dev cargo build -q -p cf-host -p cf4); BIN="$ROOT/target/dev/debug"; fi
CF4="$BIN/cf4"
log() { printf '%s %s\n' "$(date +%H:%M:%S)" "$*" | tee -a "$RUN/steps.log"; }
fail() { log "FAIL $*"; echo "failed: $*" > "$RUN/verdict.txt"; exit 1; }
settings_times() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
line() { "$CF4" board | grep -E "^  lead1 " || true; }
until_() { secs=$1; shift; i=0; while ! "$@"; do i=$((i + 1)); [ $i -lt $((secs * 2)) ] || return 1; sleep 0.5; done; }

settings_times > "$RUN/settings-before.txt"
mkdir -p "$RUN/project" && cd "$RUN/project" && echo demo > README.md
"$BIN/cf-host" --socket "$CF4_SOCKET" > "$RUN/host.log" 2>&1 &
HOST=$!
trap '"$CF4" messages --all > "$RUN/messages.txt" 2>/dev/null || true; "$CF4" host stop > /dev/null 2>&1 || kill $HOST 2>/dev/null; wait $HOST 2>/dev/null || true; settings_times > "$RUN/settings-after.txt"; log "kept: $RUN"' EXIT
until_ 20 test -S "$CF4_SOCKET" || fail "the host did not come up"
"$CF4" project add --harness "$HARNESS" --model "$MODEL" --effort "$FROM" > /dev/null
"$CF4" team stop chief > /dev/null
"$CF4" team add lead1 --role lead --harness "$HARNESS" --model "$MODEL" --effort "$FROM" > /dev/null
log "lead1 on $(line)"

"$CF4" say lead1 "Remember this word for later: kiwi. Now write, in your reply only, a poem of twelve short lines about rivers. Do nothing else: no file, no command, no board command." > /dev/null
until_ 180 sh -c "'$CF4' board | grep -E '^  lead1 ' | grep -q working" || fail "lead1 did not start its turn"
log "lead1 in its turn: $(line)"
"$CF4" team change lead1 --harness "$HARNESS" --model "$MODEL" --effort "$TO" | tee -a "$RUN/steps.log"
log "right after the change: $(line)"
line | grep -q "as soon as its terminal is at rest" || fail "the change does not wait for rest"
line | grep -q working || log "NOTE: its turn had ended by the time of the change"
until_ 300 sh -c "! '$CF4' board | grep -E '^  lead1 ' | grep -q 'its terminal runs'" || fail "its terminal was not started again"
log "started again: $(line)"
line | grep -q "· $TO)" || fail "it does not run at $TO"

"$CF4" say lead1 "Which word did I ask you to remember? Write that one word, and nothing else, into the file word.txt in this folder. Then reply DONE." > /dev/null
until_ 240 test -s "$RUN/project/word.txt" || fail "no word.txt"
WORD=$(tr -d '[:space:][:punct:]' < "$RUN/project/word.txt" | tr '[:upper:]' '[:lower:]')
log "word.txt: $WORD"
[ "$WORD" = kiwi ] || fail "it did not remember: $WORD"
"$CF4" screen lead1 > "$RUN/lead1-screen.txt" 2>&1 || true
echo passed > "$RUN/verdict.txt"
log "PASS: changed in its turn, started again at rest on its conversation at $TO, and remembered the word"
