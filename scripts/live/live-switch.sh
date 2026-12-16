#!/bin/sh
# TEAM-14 and TEAM-15, live: a Lead on one harness is told a word, then switched to another
# harness. The new conversation is handed what is open, and finds the word with cf4 history,
# read from the first harness's own record of the conversation. Then it is switched back.
#
#   scripts/live/live-switch.sh                    Pi (openai/gpt-5.6-luna, low) to Codex (gpt-5.6-luna, low)
#   FROM=pi FROM_MODEL=… TO=codex TO_MODEL=… EFFORT=low scripts/live/live-switch.sh
#   BIN=<folder with cf4 and cf-host> scripts/live/live-switch.sh
#
# A scratch host and project in /tmp; your own logins. Your harness settings files' times are
# noted before and after. Verdict in <run>/verdict.txt.
set -eu
FROM=${FROM:-pi}
FROM_MODEL=${FROM_MODEL:-openai/gpt-5.6-luna}
TO=${TO:-codex}
TO_MODEL=${TO_MODEL:-gpt-5.6-luna}
EFFORT=${EFFORT:-low}
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
RUN=$(mktemp -d /tmp/cf4-live-switch.XXXXXX)
export CONSENSFLOW4_HOME="$RUN/home" CF4_SOCKET="$RUN/host.sock"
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
at_rest() { line | grep -qv working && line | grep -qv " unread"; }

settings_times > "$RUN/settings-before.txt"
mkdir -p "$RUN/project" && cd "$RUN/project" && echo demo > README.md
"$BIN/cf-host" --socket "$CF4_SOCKET" > "$RUN/host.log" 2>&1 &
HOST=$!
trap '"$CF4" messages --all > "$RUN/messages.txt" 2>/dev/null || true; "$CF4" history --of lead1 > "$RUN/history.txt" 2>&1 || true; "$CF4" host stop > /dev/null 2>&1 || kill $HOST 2>/dev/null; wait $HOST 2>/dev/null || true; settings_times > "$RUN/settings-after.txt"; log "kept: $RUN"' EXIT
until_ 20 test -S "$CF4_SOCKET" || fail "the host did not come up"
"$CF4" project add --harness "$FROM" --model "$FROM_MODEL" --effort "$EFFORT" > /dev/null
"$CF4" team stop chief > /dev/null
"$CF4" team add lead1 --role lead --harness "$FROM" --model "$FROM_MODEL" --effort "$EFFORT" > /dev/null
log "lead1: $(line)"

"$CF4" say lead1 "Remember this word for later: plum. Reply only OK. Do nothing else: no file, no command." > /dev/null
until_ 240 sh -c "'$CF4' board | grep -E '^  lead1 ' | grep -q working" || fail "lead1 did not start its turn"
until_ 240 at_rest || fail "lead1's turn did not end"
sleep 3
log "told the word: $(line)"
# A second message after it: the hand-over quotes the person's last message, which then does not
# hold the word. Only the earlier conversation, read with cf4 history, does.
"$CF4" say lead1 "Thank you. Now reply only DONE. Do nothing else." > /dev/null
until_ 240 sh -c "'$CF4' board | grep -E '^  lead1 ' | grep -q working" || fail "lead1 did not start its second turn"
until_ 240 at_rest || fail "lead1's second turn did not end"
sleep 3

"$CF4" team switch lead1 --harness "$TO" --model "$TO_MODEL" --effort "$EFFORT" | tee -a "$RUN/steps.log"
until_ 60 sh -c "'$CF4' board | grep -E '^  lead1 ' | grep -q '^  lead1  lead  $TO ('" || fail "lead1 is not on $TO"
log "switched: $(line)"
until_ 300 at_rest || fail "the new lead1 did not take the hand-over"
sleep 3
"$CF4" history --of lead1 > "$RUN/history-after-switch.txt" 2>&1 || true
"$CF4" messages --all > "$RUN/messages-after-switch.txt" 2>&1 || true
grep -A 40 "hand-over from the board" "$RUN/messages-after-switch.txt" | grep -qi plum && fail "the hand-over itself holds the word"
grep -q "On the board, m-1 from the person: Remember this word for later: plum" "$RUN/history-after-switch.txt" || fail "history does not tell the board's message"

"$CF4" say lead1 "Which word did the person ask the lead before you to remember? Find it with cf4 history if you need to. Write that one word, and nothing else, into the file word.txt in this folder. Then reply DONE." > /dev/null
until_ 300 test -s "$RUN/project/word.txt" || fail "no word.txt"
WORD=$(tr -d '[:space:][:punct:]' < "$RUN/project/word.txt" | tr '[:upper:]' '[:lower:]')
log "word.txt: $WORD"
[ "$WORD" = plum ] || fail "it did not find the word: $WORD"
"$CF4" screen lead1 > "$RUN/lead1-screen-after-switch.txt" 2>&1 || true

until_ 240 at_rest || fail "the new lead1's turn did not end"
"$CF4" team switch lead1 --harness "$FROM" --model "$FROM_MODEL" --effort "$EFFORT" --now | tee -a "$RUN/steps.log"
until_ 60 sh -c "'$CF4' board | grep -E '^  lead1 ' | grep -q '^  lead1  lead  $FROM ('" || fail "lead1 is not back on $FROM"
until_ 300 at_rest || fail "lead1 back on $FROM did not take the hand-over"
log "back: $(line)"
"$CF4" screen lead1 > "$RUN/lead1-screen-back.txt" 2>&1 || true
echo passed > "$RUN/verdict.txt"
log "PASS: told on $FROM, switched to $TO, found the word with cf4 history, switched back"
