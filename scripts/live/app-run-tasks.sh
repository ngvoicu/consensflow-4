# shellcheck shell=sh
# The two-task scenario of scripts/live/app-run.sh (SCENARIO=tasks), sourced by it after step 1 (the
# team: one Lead and one standard team member of ROLE, here an architect, made in New project).
# A terminal per task (the team spec's phase 5), in the built window:
#   T2  the owner gives two members work concurrently, one by role and tier, one by name.
#       each starts in a terminal of its own, opened from its card;
#   T3  each picks a number in its own conversation, then asks you a question and waits;
#   T4  the app quits and the host stops while both wait; opened again, the project is paused,
#       no terminal running;
#   T5  only the first question answered in the inbox, while paused: the answer waits across the
#       restart for a terminal not yet back; then resumed, each terminal comes back;
#   T6  the first task finished with its answer and its own number (said only in its own
#       conversation before the restart: so it came back on its own conversation), and accepted
#       from its card while the second still waits for its answer: only the first's terminal ends;
#   T7  the second answered then: it finishes, with its own number, in its own terminal (the same
#       pane), and is accepted;
#   T8  nothing brought twice: each task's brief, question, answer and result on the board once
#       (a brief or an answer brought again would have its agent ask, or finish, again).
# With BROWSER=1, the first task also opens a page this run serves on this Mac with the browser
# tool of the person's own plugin (Playwright's, through its MCP server), and finishes with the
# word the page shows once its script has run. The page's server writes down who asked for it,
# and the first task's terminal is saved as the page is visited: the word in the result, a
# browser's visit, and Playwright's own tool on that screen (no other browser tool's) show which
# tool was used.
# The functions it uses (door, cf, q, holds, wait_for, quit_window, host_down, window_up, log,
# pass, fail, finish) are app-run.sh's, the same on this Mac and on Windows.

M1=w1
M2=w2
[ "$ROLE" != designer ] || fail "SCENARIO=tasks requires a tiered role"
task_member() {
  case "$1" in
    "$T1") echo "$M1" ;;
    "$T2") echo "$M2" ;;
    *) return 1 ;;
  esac
}
# Each task picks from a range of its own, so that the two numbers differ and each tells its
# own conversation from the other's: left to themselves, two conversations of one model often
# pick the same number.
brief_of() {
  printf 'Pick a whole number from %s now, and write it in your reply in this terminal only: not to the board and not in a file. Then ask me with cf4 ask "Which %s?" and wait for my answer. When my answer comes, finish this task with: cf4 task finish "<my answer> <the number you picked>". Change no file.' "$2" "$1"
}
# The page for BROWSER=1: its word is put on the page by its script, and each visit is written
# down with whoever asked.
serve_page() {
  PAGE_WORD=$(python3 -c 'import random; print(random.choice(["lantern", "harbour", "meadow", "copper", "falcon", "thistle"]))')
  cat > "$OUT/page-server.py" <<'PY'
import http.server, json, sys
word, visits, port_file = sys.argv[1], sys.argv[2], sys.argv[3]
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        with open(visits, "a") as f:
            f.write(self.path + "\t" + self.headers.get("User-Agent", "") + "\n")
        body = ("<!doctype html><title>The word</title><p id=w>(the word comes with the page's script)</p>"
                "<script>document.getElementById('w').textContent = " + json.dumps(word[::-1])
                + ".split('').reverse().join('');</script>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *args):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
with open(port_file, "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
PY
  : > "$OUT/page-visits.txt"
  python3 -I "$OUT/page-server.py" "$PAGE_WORD" "$OUT/page-visits.txt" "$OUT/page-port.txt" > /dev/null 2>&1 &
  # shellcheck disable=SC2034 # app-run.sh ends this process at teardown.
  PAGE_PID=$!
  n=0
  until [ -s "$OUT/page-port.txt" ]; do n=$((n + 1)); [ "$n" -le 50 ] || fail "the page's server did not start"; sleep 0.1; done
  PAGE_URL="http://127.0.0.1:$(cat "$OUT/page-port.txt")/"
  log "the page for the browser: $PAGE_URL, its word $PAGE_WORD"
}
# Once the page is visited, the first task's terminal, a few times over: what it shows then is
# the tool it used.
watch_browser() {
  (
    n=0
    until [ -s "$OUT/page-visits.txt" ]; do n=$((n + 1)); [ "$n" -le 7200 ] || exit 0; sleep 0.5; done
    for i in 1 2 3 4 5 6 7 8; do cf screen "$M1" "$T1" > "$OUT/screen-$T1-browser-$i.txt" 2>&1 || true; sleep 1.5; done
  ) &
  # shellcheck disable=SC2034 # app-run.sh ends this process at teardown.
  WATCH_PID=$!
}
browser_brief() {
  printf ' Before you finish, open %s in a browser with your Playwright browser tool (its MCP server; install nothing, and use no other tool or site for it), and read the word the page shows. Then finish with: cf4 task finish "<my answer> <the number you picked> <the word>".' "$PAGE_URL"
}
terminals() { q "print(' '.join(t['task'] + ':' + ('running' if t['running'] else 'not') for m in ['$M1','$M2'] for t in (M(m)['terminals'] or [])))"; }

# T2. Two tasks at once.
BRIEF1=$(brief_of colour "100 to 499")
if [ "${BROWSER:-}" = 1 ]; then serve_page; BRIEF1="$BRIEF1$(browser_brief)"; fi
LISTED=$(q "print(M('$M1')['model'] or '')")
[ -n "$LISTED" ] || fail "w1 has no listed model"
cf team add "$M2" --role "$ROLE" --tier standard --harness "$HARNESS" --model "$LISTED" > "$OUT/peer.txt" 2>&1 || fail "could not add w2"
cf task new "Which colour" --role "$ROLE" --tier standard --brief "$BRIEF1" > "$OUT/colour.txt" 2>&1 || fail "could not route the first task"
cf task new "Which animal" --to "$M2" --brief "$(brief_of animal "500 to 999")" > "$OUT/animal.txt" 2>&1 || fail "could not assign the second task"
wait_for 30 "one task per member" "sorted((t['title'],t['assignee']) for t in b['tasks'] if t['state'] not in ('lined','backlog'))==[('Which animal','$M2'),('Which colour','$M1')]"
T1=$(q "print([t['id'] for t in b['tasks'] if t['title']=='Which colour'][0])")
T2=$(q "print([t['id'] for t in b['tasks'] if t['title']=='Which animal'][0])")
[ "${BROWSER:-}" != 1 ] || watch_browser
ROUTED=$(q "print('yes' if [t for t in b['tasks'] if t['id']=='$T1'][0]['routed'] else 'no')")
wait_for 120 "a terminal of its own for each task" "sorted(t['task'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []) if t['running'])==sorted(['$T1', '$T2'])"
PANES=$(q "print(' '.join(t['paneId'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or [])))")
for T in $T1 $T2; do
  ASSIGNEE=$(task_member "$T")
  door "window.__t.card('$T'); return 1" > /dev/null || fail "$T's card could not be opened"
  sleep 1
  door "window.__t.btn('Show terminal', '.drawer'); return 1" > /dev/null || fail "no Show terminal on $T's card"
  sleep 1
  door "window.__t.btn('Close', '.drawer'); return 1" > /dev/null || true
  [ "$(door "return document.querySelectorAll('.terminal-card[data-member=\"$ASSIGNEE\"][data-task=\"$T\"]').length")" = 1 ] \
    || fail "the dock does not show $T's terminal after Show terminal"
done
pass "T2 one task each for $M1 and $M2 ($ROLE): $T1 by role and tier (routed: $ROUTED), $T2 by name; a terminal each ($PANES), opened from each card"

# T3. Each picks its number and asks; both wait.
wait_for "$LIMIT" "both questions" "b['unreadForYou']==2 and all([t for t in b['tasks'] if t['id']==i][0]['state']=='waiting' for i in ['$T1', '$T2'])"
for T in $T1 $T2; do cf screen "$(task_member "$T")" "$T" > "$OUT/screen-$T-before.txt" 2>&1 || true; done
cf messages --all > "$OUT/messages-before-restart.txt"
Q1=$(grep "^m-[0-9]* · question from $M1 to you · $T1" "$OUT/messages-before-restart.txt" | cut -d' ' -f1)
Q2=$(grep "^m-[0-9]* · question from $M2 to you · $T2" "$OUT/messages-before-restart.txt" | cut -d' ' -f1)
[ -n "$Q1" ] && [ -n "$Q2" ] || fail "not one question for each task: $(grep question "$OUT/messages-before-restart.txt")"
pass "T3 both mid-work: $T1 asked ($Q1), $T2 asked ($Q2); each waits for you"

# T4. The app quits and the host stops with both mid-work; opened again, the project paused.
quit_window
host_down
window_up
cf messages --all > "$OUT/messages-after-restart.txt"
cmp -s "$OUT/messages-before-restart.txt" "$OUT/messages-after-restart.txt" || fail "the messages changed across the restart"
[ "$(door "return document.querySelectorAll('.paused').length")" != 0 ] \
  || fail "the project was not paused after the restart: an answer could not be written before its terminals are back"
holds "not any(t['running'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []))" || fail "a task terminal runs while the project is paused"
pass "T4 restarted mid-work ($HOST_ENDED): the project paused, no terminal running; the messages the same byte for byte"

# T5. The first question answered while the project is paused: the answer waits across the
# restart, unread, for a terminal that is not running yet. Then resumed.
door "const t = window.__t; try { t.btn('Read them'); } catch (e) { t.btn('Read it'); } return 1" > /dev/null || fail "no Read them, nor Read it"
sleep 1.5
door "window.__t.set('input[aria-label=\"Your answer to $Q1\"]', 'green'); window.__t.btn('Answer', 'dialog'); return 1" > /dev/null || fail "$Q1 could not be answered"
sleep 1
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
cf messages --all | grep -q "^m-[0-9]* · answer from you to $M1 · $T1" || fail "the answer to $Q1 is not on the board"
door "window.__t.btn('Resume'); return 1" > /dev/null || fail "Resume was not pressed"
wait_for 180 "each task's terminal to come back" "sorted(t['task'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []) if t['running'])==sorted(['$T1', '$T2'])"
log "terminals after the restart: $(terminals)"
pass "T5 $Q1 answered green while the project was paused, before its terminal was back; resumed: both terminals back ($(terminals)); $Q2 left waiting"

# T6. The first finished with its answer and its own number, and accepted while the second still
# waits for its answer: only the first's terminal ends.
number_in() { grep -o '\b[1-9][0-9][0-9]\b' "$1" | sort -u; }
check_result() {
  T=$1; WORD=$2
  RESULT=$(q "print([t for t in b['tasks'] if t['id']=='$T'][0]['result'] or '')")
  NUM=$(printf '%s' "$RESULT" | grep -o '\b[1-9][0-9][0-9]\b' | head -1)
  printf '%s' "$RESULT" | grep -qi "$WORD" || fail "$T's result does not say $WORD: $RESULT"
  [ -n "$NUM" ] || fail "$T's result names no number: $RESULT"
  OTHER=$([ "$T" = "$T1" ] && echo "$T2" || echo "$T1")
  ! number_in "$OUT/screen-$OTHER-before.txt" | grep -qx "$NUM" \
    || fail "$T's number $NUM is on $OTHER's screen from before the restart too: the two conversations cannot be told apart"
  number_in "$OUT/screen-$T-before.txt" | grep -qx "$NUM" || fail "$T's number $NUM is not on its own screen from before the restart (screen-$T-before.txt): it did not come back on its own conversation"
  log "$T: result \"$RESULT\"; its number $NUM was on its own screen before the restart"
}
accept() {
  door "window.__t.card('$1'); return 1" > /dev/null || fail "$1's card could not be opened"
  sleep 1
  door "window.__t.btn('Accept its result', '.drawer'); return 1" > /dev/null || fail "$1 could not be accepted from its card"
  sleep 1
  door "window.__t.btn('Close', '.drawer'); return 1" > /dev/null || true
  wait_for 20 "$1 to be accepted" "[t for t in b['tasks'] if t['id']=='$1'][0]['state']=='finished'"
}
pane_of() { q "print(''.join(t['paneId'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []) if t['task']=='$1' and t['running']))"; }
wait_for "$LIMIT" "$T1 to be finished by $M1" "[t for t in b['tasks'] if t['id']=='$T1'][0]['state']=='done'"
check_result "$T1" green
if [ "${BROWSER:-}" = 1 ]; then
  printf '%s' "$RESULT" | grep -qi "$PAGE_WORD" || fail "$T1's result does not carry the page's word $PAGE_WORD: $RESULT"
  grep -qi "chrome" "$OUT/page-visits.txt" || fail "no browser asked for the page (page-visits.txt: $(cut -f2 "$OUT/page-visits.txt" | sort -u | tr '\n' ';'))"
  # The brief names Playwright too: its tool is the line Claude Code draws for an MCP tool's call.
  grep -qiE "playwright[a-z:_-]* - |browser_navigate" "$OUT"/screen-"$T1"-browser-*.txt \
    || fail "$T1's terminal, as the page was visited, shows no call of Playwright's tool (screen-$T1-browser-*.txt)"
  ! grep -qiE "chrome-devtools[a-z:_-]* - |navigate_page|new_page" "$OUT"/screen-"$T1"-browser-*.txt \
    || fail "$T1's terminal shows Chrome DevTools' browser tool, not only Playwright's (screen-$T1-browser-*.txt)"
  log "$T1's terminal as the page was visited: $(grep -hiE "playwright[a-z:_-]* - |browser_navigate" "$OUT"/screen-"$T1"-browser-*.txt | sort -u | head -3 | tr -s ' ' | tr '\n' ';')"
  log "$T1 read $PAGE_WORD from the page; the page's visits: $(cut -f2 "$OUT/page-visits.txt" | sort -u | tr '\n' ';')"
  pass "T6b $T1 used your Playwright plugin: its tool's call on $T1's screen as the page was visited, none of Chrome DevTools', a Chrome visit written down by the page's server, and the page's word ($PAGE_WORD) in its result"
fi
PANE2=$(pane_of "$T2")
[ -n "$PANE2" ] || fail "$T2 has no running terminal before $T1 is accepted"
holds "[t for t in b['tasks'] if t['id']=='$T2'][0]['state']=='waiting'" || fail "$T2 does not wait for its answer as $T1 is accepted"
cf messages --all | grep -q "^$Q2 · question from $M2 to you" || fail "$Q2 is not on the board"
[ "$(cf messages --all | grep -c "^m-[0-9]* · answer from you to $M2 · $T2")" = 0 ] || fail "$Q2 was answered already"
accept "$T1"
wait_for 30 "only $T1's terminal to end" "[t['task'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []) if t['running']]==['$T2']"
[ "$(pane_of "$T2")" = "$PANE2" ] || fail "$T2's terminal changed as $T1 was accepted: $PANE2, now $(pane_of "$T2")"
holds "[t for t in b['tasks'] if t['id']=='$T2'][0]['state']=='waiting'" || fail "$T2 no longer waits after $T1 was accepted"
pass "T6 $T1 finished with green and its own number, accepted from its card while $T2 waited for its answer; only $T1's terminal ended, $T2's ($PANE2) went on"

# T7. The second answered after the first was accepted: it finishes in its own terminal.
door "const t = window.__t; try { t.btn('Read it'); } catch (e) { t.btn('Read them'); } return 1" > /dev/null || fail "no Read it for $Q2"
sleep 1.5
door "window.__t.set('input[aria-label=\"Your answer to $Q2\"]', 'fox'); window.__t.btn('Answer', 'dialog'); return 1" > /dev/null || fail "$Q2 could not be answered"
sleep 1
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
wait_for "$LIMIT" "$T2 to be finished by $M2" "[t for t in b['tasks'] if t['id']=='$T2'][0]['state']=='done'"
check_result "$T2" fox
[ "$(pane_of "$T2")" = "$PANE2" ] || fail "$T2 did not finish in its own terminal: $PANE2, now $(pane_of "$T2")"
cf screen "$M2" "$T2" > "$OUT/screen-$T2-finished.txt" 2>&1 || true
grep -q "fox" "$OUT/screen-$T2-finished.txt" || fail "$T2's own terminal does not show its finish with fox (screen-$T2-finished.txt)"
accept "$T2"
wait_for 30 "both task terminals to end" "not any(t['running'] for m in ['$M1','$M2'] for t in (M(m)['terminals'] or []))"
pass "T7 $Q2 answered fox after $T1 was accepted; $T2 finished with fox and its own number in its own terminal ($PANE2), accepted from its card; both task terminals closed"
cf messages --all > "$OUT/messages.txt"
# Nothing brought twice: each task's brief, its question, its answer and its result once. A
# brief or an answer brought again after the restart would have its agent ask again, or
# finish again.
for T in "$T1" "$T2"; do
  ASSIGNEE=$(task_member "$T")
  for kind in "task from you to $ASSIGNEE" "question from $ASSIGNEE to you" "answer from you to $ASSIGNEE" "result from $ASSIGNEE to you"; do
    [ "$(grep -c "^m-[0-9]* · $kind · $T\$" "$OUT/messages.txt")" = 1 ] || fail "$T has not one $kind: $(grep " · $T\$" "$OUT/messages.txt" | tr '\n' ';')"
  done
done
[ "$(grep -c "^m-[0-9]* · " "$OUT/messages.txt")" = 8 ] || fail "more on the board than the two tasks' eight messages (messages.txt)"
pass "T8 nothing brought twice: each task's brief, question, answer and result once, eight messages in all"
finish 0
