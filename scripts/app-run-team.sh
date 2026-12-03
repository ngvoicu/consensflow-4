# The whole-team scenario of scripts/app-run.sh (SCENARIO=team), sourced by it in place of its
# step 1, and ended here (the team spec's TEAM-39). A Chief, two leads and two team members on
# four harnesses, made in New project, build a small Python package of two features from one
# brief typed to the Chief, as a person would:
#   W1  the team, each on the model picked from its own harness's list, with no arguments, and
#       "do with your own hands" off for the Chief and the leads;
#   W2  the brief typed into the Chief's terminal; the Chief asks you the package's name first,
#       answered in the inbox;
#   W3  the Chief gives each lead a feature; each lead gives its tasks out by role and tier;
#   W4  the app quits and the host stops with work in flight under both leads; opened again, the
#       project is paused, with the messages the same byte for byte; resumed;
#   W5  both features finished, each with its one result to the Chief, and checked by it;
#   W6  the package does what was asked, as this script checks it (not the agents' tests), and
#       the tests the team wrote pass;
#   W7  what reached whom, over every message (scripts/team-checks.py): each question to whoever
#       gave its task, each answer back to whoever asked, a question at each hop, the leads'
#       tasks by role and tier, nothing written twice;
#   W8  closed, quit, stopped and opened again: the messages, the tasks and the team the same.
# Any other question to you is answered "your call" and noted. The brief keeps the team to this
# folder and the board. Run it in the folder Claude Code was trusted in once:
#   SCENARIO=team PROJECT_DIR=~/cf4-claude-check scripts/app-run.sh claude
# The functions it uses are app-run.sh's.

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
NAME=textkit
LEADS="lead1 lead2"
# Each member: who it is in the form, its name on the board, its harness, words of its model's
# name, its effort ('' for its own), and, for a member that takes tasks, its role and tier. On
# Windows, Pi for each: the one harness shown in the window there. TEAM_MEMBERS=<lines> for
# another team of the same shape.
if [ -n "${WINDOWS_HOST:-}" ]; then
  TEAM_DEFAULT="the Chief|chief|pi|openai/gpt-5.6-luna||
lead 1|lead1|pi|openai/gpt-5.6-luna||
lead 2|lead2|pi|openai/gpt-5.6-luna||
worker 1|w1|pi|openai/gpt-5.6-luna||worker standard
worker 2|w2|pi|openai/gpt-5.6-luna||tester standard"
else
  TEAM_DEFAULT="the Chief|chief|claude|sonnet||
lead 1|lead1|codex|gpt-6.2-sol|low|
lead 2|lead2|pi|openai/gpt-5.6-luna||
worker 1|w1|muse|muse-wonder||worker standard
worker 2|w2|claude|haiku||tester standard"
fi
TEAM=${TEAM_MEMBERS:-$TEAM_DEFAULT}
# The team as the board must have it, in Python: (name, harness, role, tier) for each.
TEAM_WANT=$(printf '%s\n' "$TEAM" | python3 -c 'import sys
rows = []
for line in sys.stdin.read().splitlines():
    who, name, harness, words, effort, slot = line.split("|")
    role, tier = slot.split() if slot else ("chief" if name == "chief" else "lead", None)
    rows.append((name, harness, role, tier))
print(repr(rows))')
TEAM_LIMIT=${TEAM_LIMIT:-3600}

# A question about the board and every message on it, in Python: q's b, T, M and ready, with ms
# (the messages), feats (the leads' features) and given(lead) (the tasks it gave the team).
qm() {
  cf --json messages --all > "$OUT/messages-now.json"
  q "ms=json.load(open('$OUT/messages-now.json'))['messages']
feats=[t for t in b['tasks'] if t['assignee'] in ('lead1', 'lead2')]
given=lambda l: [m for m in ms if m['kind']=='task' and m['from']==l and m['to'] not in ('chief', 'you')]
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
  q "print(json.dumps({'members': [{k: m[k] for k in ('name', 'role', 'tier', 'roles', 'harness', 'model', 'effort', 'args', 'ownHands')} for m in b['members']], 'tasks': [{k: t[k] for k in ('id', 'title', 'state', 'assignee', 'result', 'routed', 'checked')} for t in b['tasks']]}, indent=1, sort_keys=True))"
}
# Each question waiting for you: the one this run expects is answered as the person would; any
# other "your call", noted.
answer_you() {
  waiting=$(cf --json messages --all | python3 -c "import json,sys
ms=json.load(sys.stdin)['messages']
answered={m['replyTo'] for m in ms if m['kind']=='answer'}
mine=json.load(open('$OUT/answered-by-you.json')) if __import__('os').path.exists('$OUT/answered-by-you.json') else []
print(' '.join(m['id'] for m in ms if m['kind']=='question' and m['to']=='you' and m['id'] not in answered and m['id'] not in mine))")
  for id in $waiting; do
    body=$(cf --json messages --all | python3 -c "import json,sys; print(next(m['body'] for m in json.load(sys.stdin)['messages'] if m['id']=='$id'))")
    asker=$(cf --json messages --all | python3 -c "import json,sys; print(next(m['from'] for m in json.load(sys.stdin)['messages'] if m['id']=='$id'))")
    # The brief has the Chief ask the name before anything else: its first question is that.
    if [ -z "${NAME_ASKED:-}" ] && [ "$asker" = chief ]; then
      words=$NAME
      NAME_ASKED=$id
    else
      words="Your call: decide it yourself and go on."
      log "a question to you not in the run's brief, answered \"your call\": $id from $asker: $body"
    fi
    # The window shows the strip at its next look at the board.
    tries=0
    until door "const t = window.__t; try { t.btn('Read them'); } catch (e) { t.btn('Read it'); } return 1" > /dev/null 2>&1; do
      tries=$((tries + 1))
      [ "$tries" -le 15 ] || fail "no Read them, nor Read it, for $id"
      sleep 1
    done
    sleep 1.5
    door "window.__t.set('input[aria-label=\"Your answer to $id\"]', $(json "$words")); return 1" > /dev/null || fail "$id could not be answered"
    sleep 0.3
    door "const li = [...document.querySelectorAll('dialog[open] li')].find((l) => (l.querySelector('.strip-number') || {}).textContent === '$id'); const b = li && [...li.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Answer' && !b.disabled); if (!b) throw new Error('no Answer for $id'); b.click(); return 1" > /dev/null \
      || fail "the Answer of $id could not be pressed"
    sleep 1
    door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null || true
    python3 -c "import json,os,sys; p='$OUT/answered-by-you.json'; d=json.load(open(p)) if os.path.exists(p) else []; d.append('$id'); json.dump(d, open(p, 'w'))"
    log "answered $id in the inbox: $words"
  done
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
door "const t = window.__t; t.set('input[name=directory]', $(json "$PROJECT")); t.btn('Add a lead', 'dialog'); t.btn('Add a lead', 'dialog'); t.btn('Add a worker', 'dialog'); t.btn('Add a worker', 'dialog'); return 1" > /dev/null \
  || fail "the form could not be filled"
sleep 0.5
while IFS='|' read -r who name harness words effort slot; do
  door "const t = window.__t; t.set('select[aria-label=\"Harness for $who\"]', '$harness'); return 1" < /dev/null > /dev/null || fail "no harness $harness for $who"
  if [ -n "$slot" ]; then
    set -- $slot
    door "const t = window.__t; t.set('select[aria-label=\"Role of $who\"]', '$1'); t.set('select[aria-label=\"Tier of $who\"]', '$2'); return 1" < /dev/null > /dev/null \
      || fail "$who could not be made a $2 $1"
  fi
done <<EOF
$TEAM
EOF
n=0
until [ "$(door "return [...document.querySelectorAll('dialog select[aria-label^=\"Model for \"]')].every((s) => s.value !== '')")" = true ]; do
  n=$((n + 1))
  [ "$n" -le 120 ] || fail "not every member had a model to pick within 120 s: $(door "return window.__t.text('dialog .model-read')")"
  sleep 1
done
PICKED=$(printf '%s\n' "$TEAM" | while IFS='|' read -r who name harness words effort slot; do
  door < /dev/null "const t = window.__t; const s = document.querySelector('select[aria-label=\"Model for $who\"]'); const listed = [...s.options].map((o) => o.value).filter((v) => v !== ''); const model = listed.find((v) => v.includes('$words')); if (!model) throw new Error('$who: $harness lists no model with $words: ' + listed.join(', ')); t.set('select[aria-label=\"Model for $who\"]', model); if ('$effort') t.set('select[aria-label=\"Effort for $who\"]', '$effort'); return '$who: $harness ' + s.value + ' at ' + (document.querySelector('select[aria-label=\"Effort for $who\"]').value || 'its own effort')" \
    || echo "FAILED $who"
done | tr '\n' ';')
case "$PICKED" in *FAILED*|*Error*) fail "a model could not be picked: $PICKED" ;; esac
log "picked: $PICKED"
for who in "the Chief" "lead 1" "lead 2"; do
  [ "$(door "return document.querySelector('input[aria-label=\"Do with its own hands: $who\"]').checked")" = false ] || fail "do with its own hands is on for $who"
done
door "window.__t.btn('Start project', 'dialog'); return 1" > /dev/null || fail "Start project was not pressed"
wait_for 180 "the Chief and both leads to start" "all(M(n) and M(n)['running'] for n in ('chief', 'lead1', 'lead2'))"
holds "sorted((m['name'], m['harness'], m['role'], m['tier']) for m in b['members'])==sorted($TEAM_WANT)" \
  || fail "the team is not as made: $(q "print(sorted((m['name'], m['harness'], m['role'], m['tier']) for m in b['members']))")"
holds "all(m['args']==[] for m in b['members']) and not any(M(n)['ownHands'] for n in ('chief', 'lead1', 'lead2'))" \
  || fail "a member was given arguments, or has its own hands on"
pass "W1 team from the New project form, each as made (name, harness, role, tier: $TEAM_WANT); models picked from each harness's list ($PICKED); no arguments; own hands off"

# W2. The brief, typed into the Chief's terminal as a person would; the Chief asks the name first.
BRIEF="Please have a small Python package built in this folder, with the standard library only. Before anything else, ask me its name with cf4 ask, and wait for my answer. It has two features, one for each lead. Feature 1, for lead1: <name>/slug.py with slugify(text): lowercase it; each run of characters that are not a to z or 0 to 9 becomes one hyphen; no hyphen at either end. Feature 2, for lead2: <name>/roman.py with to_roman(n): the Roman numeral of n for 1 to 3999, raising ValueError for any other number. Each feature has its own unittest tests, in tests/test_slug.py and tests/test_roman.py, that pass with $PY -m unittest discover -s tests -t . run in this folder; <name>/__init__.py may be empty, and only one of the leads writes it. In each lead's brief, ask it to ask you one question about its feature with cf4 ask before it gives out any task, to give the code to a standard worker and the run of its tests to a standard tester, by role and tier, and to tell its worker to ask it one question with cf4 ask before writing. Answer the leads' questions yourself. Use only this folder and the board: no other tool, connector or site. When both features are finished and you have run their tests yourself, tell me so with cf4 say you."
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

# W3. A feature to each lead, and the leads' tasks out to the team.
team_wait "$TEAM_LIMIT" "a feature for each lead" "{t['assignee'] for t in feats}=={'lead1', 'lead2'}"
team_wait "$TEAM_LIMIT" "a task given by each lead to a team member" "given('lead1') and given('lead2')"
save_board "given-out"
pass "W3 the Chief gave a feature to each lead ($(q "print(', '.join(t['id'] + ' to ' + t['assignee'] for t in b['tasks'] if t['assignee'] in ('lead1', 'lead2')))")), and each lead gave out a task to the team"

# W4. A restart with work in flight: a team member's task open (not lined, not finished) from
# each lead, waited for 10 minutes; else, with neither feature finished, one from either.
OPEN="('queued', 'working', 'waiting')"
if team_wait_quiet 600 "all(any(T(m['taskId']) and T(m['taskId'])['state'] in $OPEN for m in given(l)) for l in ('lead1', 'lead2'))"; then
  UNDER="under both leads"
else
  team_wait "$TEAM_LIMIT" "a team member's task in flight, with neither feature finished" \
    "any(T(m['taskId']) and T(m['taskId'])['state'] in $OPEN for l in ('lead1', 'lead2') for m in given(l)) and all(t['state'] not in ('finished', 'checked') for t in feats)"
  UNDER="under $(qm "print(' and '.join(l for l in ('lead1', 'lead2') if any(T(m['taskId']) and T(m['taskId'])['state'] in $OPEN for m in given(l))))") only (the other lead had none open within 10 minutes)"
fi
IN_WORK=$(q "print(', '.join(t['id'] + ' (' + t['assignee'] + ', ' + t['state'] + ')' for t in b['tasks'] if t['state'] in ('queued', 'working', 'waiting')))")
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
wait_for 180 "the Chief and both leads back" "all(M(n)['running'] for n in ('chief', 'lead1', 'lead2'))"
pass "W4 restarted with work in flight $UNDER ($IN_WORK; $HOST_ENDED): paused, no terminal running and nothing written for 10 s; each message from before the restart the same byte for byte, and $WHILE_STOPPING written between the run's last look and the host's stop; resumed"

# W5. Both features finished and checked by the Chief.
team_wait "$TEAM_LIMIT" "both features finished and checked by the Chief" \
  "{t['assignee'] for t in feats}=={'lead1', 'lead2'} and all(t['state']=='checked' for t in feats)"
pass "W5 both features finished and checked by the Chief: $(q "print('; '.join(t['id'] + ' ' + t['assignee'] + ': ' + (t['checked'] or {}).get('what', '')[:100] for t in b['tasks'] if t['assignee'] in ('lead1', 'lead2')))")"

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
python3 -I "$ROOT/scripts/team-checks.py" "$OUT/messages-end.json" "$OUT/board-end.json" $LEADS > "$OUT/team-checks.txt" 2>&1 \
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
pass "W8 reopened intact ($HOST_ENDED): $(grep -c "^m-[0-9]* · " "$OUT/messages-after-reopen.txt") messages the same byte for byte; each task's state, result and check, and each member's harness, model and role, the same"
finish 0
