# shellcheck shell=sh
# The backup scenario of scripts/live/app-run.sh (SCENARIO=backup), sourced by it after step 1 (the
# team: one Lead and one standard team member of ROLE, w1). A task moves to a member's backup
# only when the member cannot run it (the team spec's TEAM-29); here, with real harnesses, after
# you sent it back once and while a question of w1's about it waits for you (the candidate spec's
# CAND-09, your words of 2026-12-03: "carry my latest send-back correction to the backup, and
# make an outstanding question answerable after takeover"):
#   B1  w1 given a backup on the same harness and a model from its list;
#   B2  a task given to w1's slot by role and tier, from New task;
#   B3  w1 does it (moved.txt holds draft) and reports it;
#   B4  sent back from its card: the word is to be moved, and w1 is to ask you first whether in
#       capitals; w1 asks, and the question waits for you;
#   B5  w1 stopped, given an argument of its own its harness does not know (a model its harness
#       does not list is refused, by cf4 and by the forms), and started: its harness ends as it
#       starts; with nothing to read while the task waits, it is not started again;
#   B6  you answer the question: it is sent to w1, whose terminal is started to read it and
#       cannot be; the task moves to the backup, given the note that sent it back and the
#       answer w1 never read, with its question; you are told once; the backup finishes it as
#       you answered (moved.txt holds moved); w1 holds nothing.
# (A question that still waits when its task moves is told to the backup, and its answer goes
# there: the engine's tests. A waiting task's harness that cannot start is not started again
# until there is something to read, so that order is not this one.)
# The functions it uses are app-run.sh's.

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
BACKUP=w1-backup
WRONG_ARG=--no-such-flag-cf4
# Every message, as JSON, in Python: ms.
qm() {
  cf --json messages --all > "$OUT/messages-now.json"
  q "ms=json.load(open('$OUT/messages-now.json'))['messages']
$1"
}

# B1. The backup.
LISTED=$(q "print((M('w1')['model'] or ''))")
[ -n "$LISTED" ] || fail "w1 has no model from its list to give its backup"
cf team backup w1 --harness "$HARNESS" --model "$LISTED" --name "$BACKUP" > "$OUT/backup-add.txt" 2>&1 \
  || fail "the backup could not be added: $(head -2 "$OUT/backup-add.txt")"
wait_for 30 "w1's backup on the board" "M('$BACKUP') and M('$BACKUP')['backupOf']=='w1'"
pass "B1 w1 given the backup $BACKUP ($HARNESS, $LISTED)"

# B2. A task to w1's slot, by role and tier.
door "window.__t.btn('New task'); return 1" > /dev/null || fail "no New task"
sleep 0.8
BRIEF="Write a file named moved.txt in this project's folder holding the single word draft, then finish with: cf4 task finish \"moved.txt holds draft\"."
door "const t = window.__t; t.set('dialog[open] input', 'Write moved.txt'); t.set('dialog[open] textarea', $(json "$BRIEF")); t.set('dialog[open] select', 'route:$ROLE:standard'); t.btn('Put it on the board', 'dialog'); return 1" > /dev/null \
  || fail "the task could not be given"
wait_for 30 "the task on the board" "any(t['title']=='Write moved.txt' for t in b['tasks'])"
TB=$(q "print([t['id'] for t in b['tasks'] if t['title']=='Write moved.txt'][0])")
holds "T('$TB')['routed'] and T('$TB')['assignee']=='w1'" || fail "$TB was not given to w1 by role and tier"
pass "B2 $TB given to the standard $ROLE slot by role and tier, w1's"

# B3. Done by w1.
wait_for "$LIMIT" "$TB reported done by w1" "T('$TB')['state']=='done' and T('$TB')['assignee']=='w1'"
get_file moved.txt > "$OUT/moved-draft.txt" 2> /dev/null || true
python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == b'draft' else 1)" "$OUT/moved-draft.txt" \
  || fail "moved.txt does not hold draft: $(od -c "$OUT/moved-draft.txt" | head -1)"
pass "B3 w1 wrote moved.txt (draft) and reported $TB done"

# B4. Sent back from its card; w1 asks you first.
NOTE="Not draft: moved.txt must hold the word moved. Before you change it, ask me with cf4 ask whether the word should be in capitals, and wait for my answer; then write it as I answer, and finish again."
door "window.__t.card('$TB'); return 1" > /dev/null || fail "$TB's card could not be opened"
sleep 1
door "window.__t.set('textarea[aria-label=\"What to change\"]', $(json "$NOTE")); window.__t.btn('Send it back', '.drawer'); return 1" > /dev/null \
  || fail "$TB could not be sent back"
sleep 1
door "window.__t.btn('Close', '.drawer'); return 1" > /dev/null || true
asked_of_you() { qm "print(next((m['id'] for m in ms if m['kind']=='question' and m['from']=='w1' and m['to']=='you' and m['taskId']=='$TB'), ''))"; }
n=0
ASKED=$(asked_of_you)
while [ -z "$ASKED" ] && [ "$n" -lt "$LIMIT" ]; do
  answer_prompts
  sleep 3
  n=$((n + 3))
  ASKED=$(asked_of_you)
done
[ -n "$ASKED" ] || fail "w1 asked you nothing of $TB within $LIMIT s (messages-now.json)"
wait_for 300 "w1's turn to end, its question waiting" \
  "T('$TB')['state']=='waiting' and any(t['task']=='$TB' and (t['status'] or {}).get('state') in ('idle', 'done') for t in (M('w1')['terminals'] or []))"
pass "B4 $TB sent back from its card; w1 asked you $ASKED, which waits"

# B5. w1 cannot run it.
cf team stop w1 > "$OUT/w1-stop.txt" 2>&1 || fail "w1 could not be stopped: $(head -2 "$OUT/w1-stop.txt")"
wait_for 30 "w1's terminals to end" "not M('w1')['running'] and not any(t['running'] for t in (M('w1')['terminals'] or []))"
cf team change w1 --harness "$HARNESS" --model "$LISTED" -- "$WRONG_ARG" > "$OUT/w1-change.txt" 2>&1 \
  || fail "w1 could not be given its own argument: $(head -2 "$OUT/w1-change.txt")"
wait_for 30 "w1 to hold $WRONG_ARG" "M('w1')['args']==['$WRONG_ARG']"
cf team start w1 > "$OUT/w1-start.txt" 2>&1 || fail "w1 could not be started: $(head -2 "$OUT/w1-start.txt")"
sleep 8
cf screen w1 "$TB" > "$OUT/screen-w1-$TB.txt" 2>&1 || true
holds "T('$TB')['assignee']=='w1' and T('$TB')['state']=='waiting'" || fail "$TB did not stay w1's, waiting, after w1's start"
pass "B5 w1 given $WRONG_ARG, which $HARNESS does not know, and started; $TB stays w1's, waiting for your answer"

# B6. Your answer: the task moves with it, and the backup finishes it.
cf answer "$ASKED" "No capitals: the word moved, in small letters." > "$OUT/answer.txt" 2>&1 || fail "$ASKED could not be answered: $(head -2 "$OUT/answer.txt")"
grep -q "is sent to w1\." "$OUT/answer.txt" || fail "the answer was not sent to w1: $(head -2 "$OUT/answer.txt")"
wait_for "$LIMIT" "$TB to move to $BACKUP" "T('$TB')['assignee']=='$BACKUP'"
cf messages --all > "$OUT/messages-moved.txt"
GIVEN=$(qm "print(json.dumps([m['body'] for m in ms if m['to']=='$BACKUP' and m['kind']=='task' and m['taskId']=='$TB']))")
python3 - "$GIVEN" "$TB" "$ASKED" << 'EOF' || fail "the backup was not given the note that sent $TB back and the answer w1 never read (messages-moved.txt)"
import json, sys
given = json.loads(sys.argv[1])
task, asked = sys.argv[2], sys.argv[3]
assert len(given) == 1, given
body = given[0]
assert f"{task} needs more work: Not draft" in body, body
assert f"@w1 asked {asked}: " in body and "it was answered: No capitals" in body, body
EOF
wait_for "$LIMIT" "$TB finished by $BACKUP" "T('$TB')['state']=='done' and T('$TB')['assignee']=='$BACKUP'"
get_file moved.txt > "$OUT/moved.txt" 2> /dev/null || true
python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == b'moved' else 1)" "$OUT/moved.txt" \
  || fail "moved.txt does not hold moved: $(od -c "$OUT/moved.txt" | head -1)"
cf messages --all > "$OUT/messages.txt"
MOVED_LINES=$(qm "print(len([m for m in ms if m['to']=='you' and m['kind'] not in ('result', 'question') and '$TB' in (m['taskId'] or '') + m['body'] and '$BACKUP' in m['body']]))")
[ "$MOVED_LINES" = 1 ] || fail "you were told of the move $MOVED_LINES times, not once (messages.txt)"
holds "not any(t['assignee']=='w1' and t['state'] not in ('finished', 'checked') for t in b['tasks'])" || fail "w1 still holds a task"
WHY=$(qm "print(next(m['body'] for m in ms if m['to']=='you' and '$BACKUP' in m['body'])[:200].replace(chr(10), ' '))")
door "window.__t.card('$TB'); return 1" > /dev/null 2>&1 || true
pass "B6 you answered $ASKED (sent to w1); w1 could not read it, and $TB moved to $BACKUP with the note that sent it back and your answer, and was finished as you answered (moved.txt holds moved); you were told once: $WHY"
finish 0
