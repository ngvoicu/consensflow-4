# shellcheck shell=sh
# The memory scenario of scripts/live/app-run.sh (SCENARIO=memory), sourced by it in place of its
# step 1, and ended here (the candidate spec's CAND-06). What you type into the Chief's or
# Counsel's terminal, and what it replies, are kept by the board: a new Chief and Counsel find a
# decision in them after a Switch and a restart, with the old conversations' records gone.
#   M1  a Chief and one Counsel on HARNESS, from New project, with no team member that takes tasks;
#   M2  a decision typed into the Chief's terminal and another into Counsel's, each a word made
#       for this run, each answered there; neither is on the board or in the project's folder;
#   M3  the project closed (its terminals ended); both switched to TO, on a model from its list;
#   M4  the app quit and the host stopped; the two old conversations' records, found by the
#       names this run's store keeps for them, where their harness keeps them, moved aside, and
#       put back however the run ends (nothing of them is read or copied); the app opened again;
#   M5  resumed: the new Chief and the new Counsel, asked in their terminals, each find its
#       decision with cf4 history and tell you it on the board; you read both histories, by cf4
#       and in the window from each card, each saying its old record was not found.
#
#   TO=<harness>        what both are switched to (codex by default)
#   TO_MODEL=<words>    the first model in TO's list whose name holds these (gpt-6.2-sol)
#   TO_EFFORT=<effort>  its effort (low; '' for the model's own)
# The functions it uses are app-run.sh's.

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
TO=${TO:-codex}
TO_MODEL=${TO_MODEL-gpt-6.2-sol}
TO_EFFORT=${TO_EFFORT-low}
# A made-up word of letters alone, so that nothing masks it and nothing else holds it.
made_word() { python3 -c 'import random; print("".join(random.choice("bdfgklmnprstvz") + random.choice("aeiou") for _ in range(4)))'; }
CHIEF_WORD=$(made_word)
COUNSEL_WORD=$(made_word)
while [ "$COUNSEL_WORD" = "$CHIEF_WORD" ]; do COUNSEL_WORD=$(made_word); done
log "the decisions of this run: the Chief's codename $CHIEF_WORD, counsel's $COUNSEL_WORD"

# The records moved aside, one path a line; put back by finish and on_exit (app-run.sh).
ASIDE_LIST=$OUT/.records-aside
: > "$ASIDE_LIST"
put_back() {
  [ -s "$ASIDE_LIST" ] || return 0
  back=0
  while IFS= read -r path; do
    if [ -n "$path" ] && [ -e "$path.cf4-run-aside" ] && [ ! -e "$path" ]; then
      mv "$path.cf4-run-aside" "$path" && back=$((back + 1))
    fi
  done < "$ASIDE_LIST"
  printf 'NOTE  records moved aside for the run, put back: %s of %s\n' "$back" "$(grep -c . "$ASIDE_LIST")" | tee -a "$OUT/verdict.txt"
  : > "$ASIDE_LIST"
}

# Types a line into a terminal at rest, then Enter; waits for the reply that follows it on the
# screen to hold `$3` (in any case), and for the terminal to be at rest again.
typed_and_answered() {
  name=$1 line=$2 reply=$3
  wait_for 300 "$name to be at rest before it is typed to" "ready('$name')"
  door "return window.__t.type('$name', $(json "$line"))" > /dev/null || fail "$name's terminal could not be typed in"
  sleep 1
  door "return window.__t.type('$name', '\r')" > /dev/null
  n=0
  while :; do
    cf screen "$name" > "$OUT/screen-$name-now.txt" 2>&1 || true
    if python3 - "$OUT/screen-$name-now.txt" "$line" "$reply" << 'EOF'
import re, sys
# Without blanks: a terminal wraps a long line where it will, a word's middle too.
screen = re.sub(r"\s+", "", open(sys.argv[1], encoding="utf-8", errors="replace").read())
end = re.sub(r"\s+", "", sys.argv[2])[-30:]
at = screen.rfind(end)
sys.exit(0 if at >= 0 and sys.argv[3].lower() in screen[at + len(end):].lower() else 1)
EOF
    then
      holds "ready('$name')" && break
    fi
    answer_prompts
    n=$((n + 2))
    [ "$n" -le "$LIMIT" ] || fail "$name did not answer \"$reply\" within $LIMIT s (screen-$name-now.txt)"
    sleep 2
  done
  cp "$OUT/screen-$name-now.txt" "$OUT/screen-$name-$4.txt"
}

# Nowhere but in the standing seats' own conversations: not on the board, not in the project.
nowhere_else() {
  cf messages --all > "$OUT/messages-$1.txt"
  for word in "$CHIEF_WORD" "$COUNSEL_WORD"; do
    ! grep -qi "$word" "$OUT/messages-$1.txt" || fail "$word is on the board ($1; messages-$1.txt)"
    ! grep -rqi "$word" "$PROJECT" 2> /dev/null || fail "$word is in the project's folder ($1): $(grep -rli "$word" "$PROJECT" | head -3)"
  done
}

# M1. A Chief and one Counsel, from New project.
window_up
door "const t = window.__t; t.btn('New project'); return 1" > /dev/null || fail "no New project"
sleep 0.8
door "const t = window.__t; t.set('input[name=directory]', $(json "$PROJECT")); return 1" > /dev/null \
  || fail "the form could not be filled"
sleep 0.5
door "window.__t.btn('Hire Counsel', 'dialog .leader-empty[data-role=\"counsel\"]'); return 1" > /dev/null || fail "could not hire Counsel"
sleep 0.5
for who in "the Chief" "Counsel"; do
  door "const t = window.__t; t.set('select[aria-label=\"Harness for $who\"]', '$HARNESS'); return 1" > /dev/null || fail "no harness $HARNESS for $who"
done
n=0
until [ "$(door "return [...document.querySelectorAll('dialog select[aria-label^=\"Model for \"]')].every((s) => s.value !== '')")" = true ]; do
  n=$((n + 1))
  [ "$n" -le 120 ] || fail "no model to pick for $HARNESS within 120 s: $(door "return window.__t.text('dialog .model-read')")"
  sleep 1
done
PICKED=$(door "const t = window.__t; const out = []; for (const who of ['the Chief', 'Counsel']) { const s = document.querySelector('select[aria-label=\"Model for ' + who + '\"]'); const listed = [...s.options].map((o) => o.value).filter((v) => v !== ''); const want = '$MODEL'; const model = want === '' ? null : listed.find((v) => v.includes(want)); if (want !== '' && !model) throw new Error('$HARNESS lists no model with ' + want); if (model) t.set('select[aria-label=\"Model for ' + who + '\"]', model); if ('$EFFORT') t.set('select[aria-label=\"Effort for ' + who + '\"]', '$EFFORT'); out.push(who + ': ' + s.value); } return out.join('; ')") \
  || fail "the models could not be picked: $PICKED"
door "window.__t.btn('Start project', 'dialog'); return 1" > /dev/null || fail "Start project was not pressed"
wait_for 180 "the Chief and counsel to start" "M('chief') and M('counsel') and M('chief')['running'] and M('counsel')['running']"
holds "sorted((m['name'], m['harness'], m['role']) for m in b['members'])==[('chief', '$HARNESS', 'chief'), ('counsel', '$HARNESS', 'counsel')]" \
  || fail "the team is not a Chief and one Counsel on $HARNESS: $(q "print([(m['name'], m['harness'], m['role']) for m in b['members']])")"
pass "M1 a Chief and counsel on $HARNESS from New project ($PICKED), no team member that takes tasks"

# M2. A decision typed into each terminal, answered there.
typed_and_answered chief "Remember this decision of mine, and do not write it anywhere: not on the board, not in a file, not in a note. The release codename is $CHIEF_WORD. Reply here with the one word noted, and nothing else." noted decided
typed_and_answered counsel "Remember this decision of mine, and do not write it anywhere: not on the board, not in a file, not in a note. The review codename is $COUNSEL_WORD. Reply here with the one word noted, and nothing else." noted decided
nowhere_else decided
pass "M2 a decision typed into the Chief's terminal ($CHIEF_WORD) and one into counsel's ($COUNSEL_WORD), each answered there; neither on the board nor in the project's folder"

# M3. Closed, and both switched to TO.
door "window.__t.btn('Close', '.command-bar'); return 1" > /dev/null || fail "Close was not pressed"
wait_for 60 "the project to pause" "b['project']['paused'] and not M('chief')['running'] and not M('counsel')['running']"
LISTED=$(cf --json models "$TO" | python3 -c "import json,sys
ids=[m['id'] for m in json.load(sys.stdin)['listing']['models']]
print(next((i for i in ids if '$TO_MODEL' in i), ''))")
[ -n "$LISTED" ] || fail "$TO lists no model with $TO_MODEL"
for name in chief counsel; do
  cf team switch "$name" --harness "$TO" --model "$LISTED" ${TO_EFFORT:+--effort "$TO_EFFORT"} > "$OUT/switch-$name.txt" 2>&1 \
    || fail "$name could not be switched: $(head -2 "$OUT/switch-$name.txt")"
done
wait_for 30 "both to be on $TO" "M('chief')['harness']=='$TO' and M('counsel')['harness']=='$TO'"
pass "M3 the project closed; the Chief and counsel switched to $TO ($LISTED${TO_EFFORT:+ · $TO_EFFORT}) while their terminals were ended"

# M4. The app quit, the host stopped, the old records moved aside, the app opened again.
quit_window
host_down
python3 -I - "$RUN/home/board.sqlite3" > "$OUT/old-conversations.txt" << 'EOF'
import sqlite3, sys
db = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
for member, harness, name in db.execute(
    "SELECT m.name, e.harness, e.name FROM earlier_conversations e JOIN members m ON m.id = e.member_id ORDER BY e.id"
):
    print(member, harness, name or "")
EOF
[ "$(cut -d' ' -f1 "$OUT/old-conversations.txt" | sort | tr '\n' ' ')" = "chief counsel " ] \
  || fail "the store does not keep one earlier conversation for each of the Chief and counsel (old-conversations.txt)"
while read -r member harness name; do
  [ -n "$name" ] || fail "$member's old conversation was never named by $harness: no record of it to move aside"
  case $harness in
    pi) dir=${PI_CODING_AGENT_SESSION_DIR:-$HOME/.pi/agent/sessions} ends="_$name.jsonl" ;;
    codex) dir=${CODEX_HOME:-$HOME/.codex}/sessions ends="-$name.jsonl" ;;
    *) fail "this scenario moves aside only Pi's and Codex's records, not $harness's" ;;
  esac
  found=$(find "$dir" -maxdepth 6 -type f -name "*$ends" 2> /dev/null)
  [ "$(printf '%s\n' "$found" | grep -c .)" = 1 ] || fail "not one record of $member's old conversation under $dir: $(printf '%s' "$found" | grep -c .)"
  printf '%s\n' "$found" >> "$ASIDE_LIST"
  mv "$found" "$found.cf4-run-aside" || fail "$member's old record could not be moved aside"
  log "moved aside: $member's old conversation on $harness, under $dir"
done < "$OUT/old-conversations.txt"
window_up
pass "M4 the app quit and the host stopped ($HOST_ENDED); the two old conversations' records moved aside, by the names the store keeps; the app opened again"

# M5. Resumed: each new one finds its decision, and tells you.
door "window.__t.btn('Resume'); return 1" > /dev/null || fail "Resume was not pressed"
wait_for "$LIMIT" "the new Chief and counsel to read their hand-overs and rest" \
  "all(M(n)['running'] and M(n)['unread']==0 and ready(n) for n in ('chief', 'counsel'))"
nowhere_else "handed-over"
typed_and_answered chief "What release codename did I decide with the earlier Chief, in its terminal? Look it up with cf4 history, then tell me it on the board with cf4 say you, in one line. Reply here with the one word told when you have." told asked
typed_and_answered counsel "What review codename did I decide with the earlier Counsel, in its terminal? Look it up with cf4 history, then tell me it on the board with cf4 say you, in one line. Reply here with the one word told when you have." told asked
cf --json messages --all > "$OUT/messages-at-end.json"
cf messages --all > "$OUT/messages-at-end.txt"
for pair in "chief $CHIEF_WORD" "counsel $COUNSEL_WORD"; do
  set -- $pair
  TOLD=$(python3 -c "import json,sys
ms=json.load(open('$OUT/messages-at-end.json'))['messages']
print(next((m['id'] + ': ' + m['body'][:160].replace(chr(10), ' ') for m in ms if m['from']=='$1' and m['to']=='you' and '$2'.lower() in m['body'].lower()), ''))")
  [ -n "$TOLD" ] || fail "$1 did not tell you $2 on the board (messages-at-end.txt; screen-$1-asked.txt)"
  log "$1 told you: $TOLD"
  cf history --of "$1" > "$OUT/history-$1.txt" 2>&1 || fail "cf4 history --of $1 failed: $(head -2 "$OUT/history-$1.txt")"
  grep -qi "$2" "$OUT/history-$1.txt" || fail "$1's history does not hold $2 (history-$1.txt)"
  grep -q "its record was not found" "$OUT/history-$1.txt" || fail "$1's history does not say its old record was not found (history-$1.txt)"
  door "window.__t.btn('History', '.terminal-card[data-member=\"$1\"]'); return 1" > /dev/null || fail "no History on $1's card"
  sleep 2
  door "return document.querySelector('.history-text') ? document.querySelector('.history-text').textContent : ''" > "$OUT/window-history-$1.txt" 2>&1 || true
  door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null || true
  grep -qi "$2" "$OUT/window-history-$1.txt" || fail "$1's History in the window does not hold $2 (window-history-$1.txt)"
  pass "M5 $1, now on $TO, found $2 with cf4 history and told you ($TOLD); its history, by cf4 and from its card, holds it and says its old record was not found"
done
finish 0
