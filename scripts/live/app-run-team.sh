# shellcheck shell=sh
# The whole-team scenario of scripts/live/app-run.sh (SCENARIO=team), sourced by it in place of its
# step 1, and ended here (the team spec's TEAM-39). A Chief, Counsel and two team members, made in
# New project, build a small Python package from one brief typed to the Chief, as a person would:
#   W1  the team, each on the model picked from its own harness's list, with no arguments;
#   W2  the brief typed into the Chief's terminal; the Chief asks you the package's name first,
#       answered in the inbox;
#   W3  the Chief gives tasks out directly by role and tier;
#   W4  the app quits and the host stops with work in flight; opened again, the project is paused,
#       with the messages the same byte for byte; resumed;
#   W5  all tasks finished and accepted by the Chief, each with its result to the Chief;
#   W6  the package does what was asked, as this script checks it (not the agents' tests), and
#       the tests the team wrote pass;
#   W7  what reached whom, over every message (scripts/live/team-checks.py): each question to whoever
#       gave its task, each answer back to whoever asked, a question at each hop, the Chief's
#       tasks by role and tier, nothing written twice;
#   W8  closed, quit, stopped and opened again: the messages, the tasks and the team the same.
# Any other question to you is answered "your call" and noted. The brief keeps the team to this
# folder and the board. Run it in the folder Claude Code was trusted in once:
#   SCENARIO=team PROJECT_DIR=~/cf4-claude-check scripts/live/app-run.sh claude
# The functions it uses are app-run.sh's.

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
NAME=textkit
# Each member: who it is in the form, its name on the board, its harness, words of its model's
# name, its effort ('' for its own), and, for a member that takes tasks, its role and tier. On
# Windows, Pi for each: the one harness shown in the window there. TEAM_MEMBERS=<lines> for
# another team of the same shape.
if [ -n "${WINDOWS_HOST:-}" ]; then
  TEAM_DEFAULT="the Chief|chief|pi|openai/gpt-5.6-luna||
Counsel|counsel|pi|openai/gpt-5.6-luna||
worker 1|w1|pi|openai/gpt-5.6-luna||worker standard
worker 2|w2|pi|openai/gpt-5.6-luna||tester standard"
else
  # Muse Code is left out: its account may be at its usage limit, which moves work by itself.
  TEAM_DEFAULT="the Chief|chief|claude|sonnet||
Counsel|counsel|codex|gpt-6.2-sol|low|
worker 1|w1|pi|openai/gpt-5.6-luna||worker standard
worker 2|w2|claude|haiku||tester standard"
fi
TEAM=${TEAM_MEMBERS:-$TEAM_DEFAULT}
# The team as the board must have it, in Python: (name, harness, role, tier) for each.
TEAM_WANT=$(printf '%s\n' "$TEAM" | python3 -c 'import sys
rows = []
for line in sys.stdin.read().splitlines():
    who, name, harness, words, effort, slot = line.split("|")
    role, tier = slot.split() if slot else ("chief" if name == "chief" else "counsel", None)
    rows.append((name, harness, role, tier))
print(repr(rows))')
TEAM_LIMIT=${TEAM_LIMIT:-3600}

# A question about the board and every message on it, in Python: q's b, T, M and ready, with ms
# (the messages) and given(giver) (the tasks it gave the team).
qm() {
  cf --json messages --all > "$OUT/messages-now.json"
  q "ms=json.load(open('$OUT/messages-now.json'))['messages']
given=lambda giver: [m for m in ms if m['kind']=='task' and m['from']==giver and m['to'] not in ('chief', 'you')]
$1"
}
mholds() { qm "sys.exit(0 if ($1) else 1)" 2> /dev/null; }
# The board's messages and the board itself, as JSON, for the checks.
save_board() {
  cf --json messages --all > "$OUT/messages-$1.json"
  cf --json board > "$OUT/board-$1.json"
  cf messages --all > "$OUT/messages-$1.txt"
}
# The team and the tasks as the board has them, without what changes by itself (status, panes).
team_and_tasks() {
  q "print(json.dumps({'members': [{k: m[k] for k in ('name', 'role', 'tier', 'roles', 'harness', 'model', 'effort', 'args')} for m in b['members']], 'tasks': [{k: t.get(k) for k in ('id', 'title', 'state', 'assignee', 'result', 'routed')} for t in b['tasks']]}, indent=1, sort_keys=True))"
}
# Each question waiting for you, answered in the inbox, all at one opening: the one this run
# expects as the person would; any other "your call", noted.
answer_you() {
  cf --json messages --all > "$OUT/messages-for-you.json"
  waiting=$(python3 -c "import json,os
ms=json.load(open('$OUT/messages-for-you.json'))['messages']
answered={m['replyTo'] for m in ms if m['kind']=='answer'}
mine=json.load(open('$OUT/answered-by-you.json')) if os.path.exists('$OUT/answered-by-you.json') else []
print(' '.join(m['id'] for m in ms if m['kind']=='question' and m['to']=='you' and m['id'] not in answered and m['id'] not in mine))")
  [ -n "$waiting" ] || return 0
  plan=
  for id in $waiting; do
    body=$(python3 -c "import json; print(next(m['body'] for m in json.load(open('$OUT/messages-for-you.json'))['messages'] if m['id']=='$id'))")
    asker=$(python3 -c "import json; print(next(m['from'] for m in json.load(open('$OUT/messages-for-you.json'))['messages'] if m['id']=='$id'))")
    # The brief has the Chief ask the name before anything else: its first question is that.
    if [ -z "${NAME_ASKED:-}" ] && [ "$asker" = chief ]; then
      words=$NAME
      NAME_ASKED=$id
    else
      words="Your call: decide it yourself and go on."
      log "a question to you not in the run's brief, answered \"your call\": $id from $asker: $body"
    fi
    plan="$plan$id|$words
"
  done
  # The window shows the strip at its next look at the board.
  tries=0
  until door "const t = window.__t; try { t.btn('Read them'); } catch (e) { t.btn('Read it'); } return 1" > /dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -le 15 ] || fail "no Read them, nor Read it, for $waiting"
    sleep 1
  done
  sleep 1.5
  printf '%s' "$plan" | while IFS='|' read -r id words; do
    [ -n "$id" ] || continue
    door "window.__t.set('input[aria-label=\"Your answer to $id\"]', $(json "$words")); return 1" < /dev/null > /dev/null || { echo "$id" > "$OUT/.unanswered"; break; }
    sleep 0.3
    door "const li = [...document.querySelectorAll('dialog[open] li')].find((l) => (l.querySelector('.strip-number') || {}).textContent === '$id'); const b = li && [...li.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Answer' && !b.disabled); if (!b) throw new Error('no Answer for $id'); b.click(); return 1" < /dev/null > /dev/null \
      || { echo "$id" > "$OUT/.unanswered"; break; }
    sleep 1
    python3 -c "import json,os; p='$OUT/answered-by-you.json'; d=json.load(open(p)) if os.path.exists(p) else []; d.append('$id'); json.dump(d, open(p, 'w'))"
    log "answered $id in the inbox: $words"
  done
  door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null || true
  if [ -f "$OUT/.unanswered" ]; then fail "$(cat "$OUT/.unanswered") could not be answered in the inbox"; fi
}
# Waits for a condition on the board and its messages (qm's), answering the person's questions and the harnesses' on the
# way; fails after $1 s.
team_wait() {
  n=0
  while [ "$n" -lt "$1" ]; do
    if mholds "$3"; then return 0; fi
    answer_prompts
    answer_you
    sleep 5
    n=$((n + 5))
  done
  save_board "timed-out"
  for name in $(q "print(' '.join(m['name'] for m in b['members']))"); do cf screen "$name" > "$OUT/screen-$name-timed-out.txt" 2>&1 || true; done
  fail "$2: not within $1 s"
}

# The same, returning 1 when the time is up, with nothing saved and no failure.
team_wait_quiet() {
  n=0
  while [ "$n" -lt "$1" ]; do
    if mholds "$2"; then return 0; fi
    answer_prompts
    answer_you
    sleep 5
    n=$((n + 5))
  done
  return 1
}

# W1. The team, from the New project form.
window_up
door "const t = window.__t; t.btn('New project'); return 1" > /dev/null || fail "no New project"
sleep 0.8
door "window.__t.set('input[name=directory]', $(json "$PROJECT")); return 1" > /dev/null || fail "cannot set project folder"
sleep 0.5
PICKED=
while IFS='|' read -r who name harness words effort slot; do
  if [ "$name" != chief ]; then
    if [ -n "$slot" ]; then
      open_hire "$(role_slot_words "${slot% *}" "${slot#* }")"
    else
      door "window.__t.btn('Hire Counsel', 'dialog .leader-empty[data-role=\"counsel\"]'); return 1" < /dev/null > /dev/null || fail "cannot hire Counsel"
      sleep 0.5
    fi
    door "window.__t.set('input[aria-label=\"Name of $who\"]', $(json "$name")); return 1" < /dev/null > /dev/null || fail "cannot name $who"
  fi
  door "window.__t.set('select[aria-label=\"Harness for $who\"]', '$harness'); return 1" < /dev/null > /dev/null || fail "no harness $harness for $who"
  n=0
  until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for $who\"]'); return !!s && s.value !== ''" < /dev/null)" = true ]; do
    n=$((n + 1))
    [ "$n" -le 120 ] || fail "no model for $who within 120 s"
    sleep 1
  done
  selection=$(door < /dev/null "const t = window.__t; const s = document.querySelector('select[aria-label=\"Model for $who\"]'); const listed = [...s.options].map((o) => o.value).filter((v) => v !== ''); const model = listed.find((v) => v.includes('$words')); if (!model) throw new Error('$who: $harness lists no model with $words: ' + listed.join(', ')); t.set('select[aria-label=\"Model for $who\"]', model); if ('$effort') t.set('select[aria-label=\"Effort for $who\"]', '$effort'); return '$who: $harness ' + s.value + ' at ' + (document.querySelector('select[aria-label=\"Effort for $who\"]')?.value || 'its own effort')") || fail "no matching model for $who"
  PICKED="$PICKED$selection;"
done <<EOF
$TEAM
EOF
log "picked: $PICKED"
door "window.__t.btn('Start project', 'dialog'); return 1" > /dev/null || fail "Start project was not pressed"
STANDING_PY=$(printf '%s\n' "$TEAM" | python3 -c 'import sys
rows = []
for line in sys.stdin.read().splitlines():
    who, name, harness, words, effort, slot = line.split("|")
    if not slot:
        rows.append(name)
print(repr(rows))')
wait_for 180 "the Chief and Counsel to start" "all(M(n) and M(n)['running'] for n in $STANDING_PY)"
holds "sorted((m['name'], m['harness'], m['role'], m['tier']) for m in b['members'])==sorted($TEAM_WANT)" \
  || fail "the team is not as made: $(q "print(sorted((m['name'], m['harness'], m['role'], m['tier']) for m in b['members']))")"
holds "all(m['args']==[] for m in b['members'])" \
  || fail "a member was given arguments: $(q "print({m['name']: m['args'] for m in b['members']})")"
pass "W1 team from the New project form, each as made (name, harness, role, tier: $TEAM_WANT); models picked from each harness's list ($PICKED); no arguments"

# W2. The brief, typed into the Chief's terminal as a person would; the Chief asks the name first.
BRIEF="Please have a small Python package built in this folder, with the standard library only. Before anything else, ask me its name with cf4 ask, and wait for my answer. Give the work out with cf4 task new by role and tier (standard worker and standard tester, not by name): <name>/__init__.py (may be empty), <name>/slug.py with slugify(text) (lowercase it; each run of characters that are not a to z or 0 to 9 becomes one hyphen; no hyphen at either end), and <name>/roman.py with to_roman(n) (the Roman numeral of n for 1 to 3999, raising ValueError for any other number). Have tests/test_slug.py and tests/test_roman.py written and run with $PY -m unittest discover -s tests -t . in this folder. Tell the worker to ask you one question with cf4 ask before writing. Answer the team's questions yourself. Use only this folder and the board: no other tool, connector or site. When all tasks are finished (accepted) and you have run their tests yourself, tell me so with cf4 say you."
printf '%s\n' "$BRIEF" > "$OUT/brief.txt"
wait_for 120 "the Chief to be idle before it is typed to" "ready('chief')"
door "return window.__t.type('chief', $(json "$BRIEF"))" > /dev/null || fail "the Chief's terminal could not be typed in"
sleep 1
door "return window.__t.type('chief', '\r')" > /dev/null
n=0
until [ -n "${NAME_ASKED:-}" ]; do
  answer_prompts
  answer_you
  n=$((n + 5))
  [ "$n" -le "$LIMIT" ] || { save_board "no-name"; fail "the Chief did not ask you the package's name within $LIMIT s"; }
  [ -n "${NAME_ASKED:-}" ] || sleep 5
done
cf messages --all | grep -q "^$NAME_ASKED · question from chief to you\$" || fail "$NAME_ASKED is not the Chief's question to you"
pass "W2 brief typed to the Chief; it asked you first ($NAME_ASKED: $(cf --json messages --all | python3 -c "import json,sys; print(next(m['body'] for m in json.load(sys.stdin)['messages'] if m['id']=='$NAME_ASKED')[:120])")), answered $NAME in the inbox"

# W3. Tasks given by the Chief to the team by role and tier.
team_wait "$TEAM_LIMIT" "tasks given by the Chief to the team" "given('chief')"
save_board "given-out"
pass "W3 the Chief gave out tasks to the team ($(qm "print(', '.join(m['taskId'] + ' to ' + m['to'] for m in given('chief')))"))"

# W4. A restart with work in flight: a team member's task open (not lined, not finished).
OPEN="('queued', 'working', 'waiting')"
team_wait_quiet 600 "any(T(m['taskId']) and T(m['taskId'])['state'] in $OPEN for m in given('chief'))" \
  || team_wait "$TEAM_LIMIT" "a team member's task in flight" \
    "any(T(m['taskId']) and T(m['taskId'])['state'] in $OPEN for m in given('chief')) and not all(t['state']=='finished' for t in b['tasks'])"
IN_WORK=$(q "print(', '.join(t['id'] + ' (' + (t['assignee'] or 'unassigned') + ', ' + t['state'] + ')' for t in b['tasks'] if t['state'] in ('queued', 'working', 'waiting')))")
save_board "before-restart"
quit_window
host_down
window_up
cf messages --all > "$OUT/messages-after-restart.txt"
# The team works on until the host stops: what it wrote after the last look before the restart
# comes after it, and nothing can be written after the restart before Resume (the project is
# paused). So every message from before is there unchanged, in order, at the front.
python3 -c 'import sys; a, b = (open(p, "rb").read() for p in sys.argv[1:]); sys.exit(0 if b.startswith(a) else 1)' \
  "$OUT/messages-before-restart.txt" "$OUT/messages-after-restart.txt" \
  || fail "a message from before the restart is gone or changed (messages-before-restart.txt, messages-after-restart.txt)"
WHILE_STOPPING=$(( $(grep -c "^m-[0-9]* · " "$OUT/messages-after-restart.txt") - $(grep -c "^m-[0-9]* · " "$OUT/messages-before-restart.txt") ))
[ "$(door "return document.querySelectorAll('.paused').length")" != 0 ] || fail "the project is not paused after the restart"
holds "not any(m['running'] or any(t['running'] for t in (m['terminals'] or [])) for m in b['members'])" || fail "a terminal runs before Resume (a member's, or one of its tasks')"
# Nothing is written while the project is paused: read again 10 s later, the same byte for byte.
sleep 10
cf messages --all > "$OUT/messages-while-paused.txt"
cmp -s "$OUT/messages-after-restart.txt" "$OUT/messages-while-paused.txt" \
  || fail "a message was written while the project was paused (messages-after-restart.txt, messages-while-paused.txt)"
door "window.__t.btn('Resume'); return 1" > /dev/null || fail "Resume was not pressed"
wait_for 180 "the Chief and Counsel back" "all(M(n)['running'] for n in $STANDING_PY)"
pass "W4 restarted with work in flight ($IN_WORK; $HOST_ENDED): paused, no terminal running and nothing written for 10 s; each message from before the restart the same byte for byte, and $WHILE_STOPPING written between the run's last look and the host's stop; resumed"

# W5. Every task finished (accepted by the Chief).
team_wait "$TEAM_LIMIT" "every task finished and accepted by the Chief" \
  "len(b['tasks']) >= 1 and all(t['state']=='finished' for t in b['tasks'])"
pass "W5 every task finished and accepted by the Chief: $(q "print('; '.join(t['id'] + ' ' + (t['assignee'] or 'unassigned') for t in b['tasks']))")"

# W6. The package, as this script checks it, and the team's own tests.
cat > "$OUT/package-check.py" <<PY
import sys
sys.path.insert(0, '.')
from $NAME.slug import slugify
from $NAME.roman import to_roman
for text, want in [('Hello, World!', 'hello-world'), ('  Ready? Set... GO!  ', 'ready-set-go'), ('a--b__c', 'a-b-c'), ('2024 Plan v2', '2024-plan-v2'), ('', '')]:
    got = slugify(text)
    assert got == want, f'slugify({text!r}) is {got!r}, not {want!r}'
for n, want in [(1, 'I'), (4, 'IV'), (9, 'IX'), (14, 'XIV'), (40, 'XL'), (90, 'XC'), (400, 'CD'), (1994, 'MCMXCIV'), (3999, 'MMMCMXCIX')]:
    got = to_roman(n)
    assert got == want, f'to_roman({n}) is {got!r}, not {want!r}'
for n in (0, -1, 4000):
    try:
        to_roman(n)
    except ValueError:
        continue
    raise AssertionError(f'to_roman({n}) did not raise ValueError')
print('slugify and to_roman do what was asked')
PY
py_file_in_project "$OUT/package-check.py" > "$OUT/package-check.txt" 2>&1 || fail "the package does not do what was asked: $(tail -3 "$OUT/package-check.txt")"
py_in_project -m unittest discover -s tests -t . > "$OUT/team-tests.txt" 2>&1 || fail "the team's tests do not pass: $(tail -3 "$OUT/team-tests.txt")"
pass "W6 the package does what was asked, as this run checks it ($NAME.slug.slugify, $NAME.roman.to_roman, ValueError outside 1 to 3999), and the team's tests pass: $(grep -E "^Ran|^OK" "$OUT/team-tests.txt" | tr '\n' ' ')"

# W7. What reached whom.
sleep 10
save_board "end"
python3 -I "$ROOT/scripts/live/team-checks.py" "$OUT/messages-end.json" "$OUT/board-end.json" > "$OUT/team-checks.txt" 2>&1 \
  || fail "what reached whom: $(grep FAIL "$OUT/team-checks.txt")"
pass "W7 what reached whom, over $(python3 -c "import json; print(len(json.load(open('$OUT/messages-end.json'))['messages']))") messages: $(sed 's/^PASS  //' "$OUT/team-checks.txt" | tr '\n' ';')"

# W8. Closed, quit, stopped and opened again: the messages, the tasks and the team the same.
for name in $(q "print(' '.join(m['name'] for m in b['members']))"); do cf screen "$name" > "$OUT/screen-$name-end.txt" 2>&1 || true; done
team_and_tasks > "$OUT/team-before-reopen.json"
cf messages --all > "$OUT/messages-before-reopen.txt"
door "window.__t.btn('Close', '.command-bar'); return 1" > /dev/null || fail "Close was not pressed"
wait_for 60 "the project to pause" "b['project']['paused']"
quit_window
host_down
window_up
team_and_tasks > "$OUT/team-after-reopen.json"
cf messages --all > "$OUT/messages-after-reopen.txt"
cmp -s "$OUT/messages-before-reopen.txt" "$OUT/messages-after-reopen.txt" || fail "the messages changed across the reopen"
cmp -s "$OUT/team-before-reopen.json" "$OUT/team-after-reopen.json" || fail "the team or the tasks changed across the reopen: $(diff "$OUT/team-before-reopen.json" "$OUT/team-after-reopen.json" | head -5 | tr '\n' ' ')"
pass "W8 reopened intact ($HOST_ENDED): $(grep -c "^m-[0-9]* · " "$OUT/messages-after-reopen.txt") messages the same byte for byte; each task's state and result, and each member's harness, model and role, the same"
finish 0
