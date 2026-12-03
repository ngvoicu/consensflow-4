# The backup scenario of scripts/app-run.sh (SCENARIO=backup), sourced by it after step 1 (the
# team: one Lead and one standard team member of ROLE, w1). A task moves to a member's backup
# only when the member cannot run it (the team spec's TEAM-29); here, with real harnesses:
#   B1  w1 given a backup on the same harness and a model from its list; then w1 given an
#       argument of its own its harness does not know, so that it ends as it starts (a model
#       its harness does not list is refused, by cf4 and by the forms);
#   B2  a task given to w1's slot by role and tier, from New task;
#   B3  w1's terminal fails as it starts; the task moves to the backup, which finishes it in a
#       terminal of its own; you get one line that it moved; w1 holds nothing.
# The functions it uses are app-run.sh's.

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
BACKUP=w1-backup
WRONG_ARG=--no-such-flag-cf4

# B1. The backup, and a w1 that cannot start.
LISTED=$(q "print((M('w1')['model'] or ''))")
[ -n "$LISTED" ] || fail "w1 has no model from its list to give its backup"
cf team backup w1 --harness "$HARNESS" --model "$LISTED" --name "$BACKUP" > "$OUT/backup-add.txt" 2>&1 \
  || fail "the backup could not be added: $(head -2 "$OUT/backup-add.txt")"
wait_for 30 "w1's backup on the board" "M('$BACKUP') and M('$BACKUP')['backupOf']=='w1'"
cf team change w1 --harness "$HARNESS" --model "$LISTED" -- "$WRONG_ARG" > "$OUT/w1-change.txt" 2>&1 \
  || fail "w1 could not be given its own argument: $(head -2 "$OUT/w1-change.txt")"
wait_for 30 "w1 to hold $WRONG_ARG" "M('w1')['args']==['$WRONG_ARG']"
pass "B1 w1 given the backup $BACKUP ($HARNESS, $LISTED), then its own argument $WRONG_ARG, which $HARNESS does not know"

# B2. A task to w1's slot, by role and tier.
door "window.__t.btn('New task'); return 1" > /dev/null || fail "no New task"
sleep 0.8
BRIEF="Write a file named moved.txt in this project's folder holding the single word moved, then finish with: cf4 task finish \"moved.txt holds moved\"."
door "const t = window.__t; t.set('dialog[open] input', 'Write moved.txt'); t.set('dialog[open] textarea', $(json "$BRIEF")); t.set('dialog[open] select', 'route:$ROLE:standard'); t.btn('Put it on the board', 'dialog'); return 1" > /dev/null \
  || fail "the task could not be given"
wait_for 30 "the task on the board" "any(t['title']=='Write moved.txt' for t in b['tasks'])"
TB=$(q "print([t['id'] for t in b['tasks'] if t['title']=='Write moved.txt'][0])")
holds "T('$TB')['routed']" || fail "$TB was not given by role and tier"
pass "B2 $TB given to the standard $ROLE slot by role and tier, w1's"

# B3. The move, and the work done by the backup.
wait_for "$LIMIT" "$TB to move to $BACKUP" "T('$TB')['assignee']=='$BACKUP'"
cf messages --all > "$OUT/messages-moved.txt"
cf screen w1 "$TB" > "$OUT/screen-w1-$TB.txt" 2>&1 || true
wait_for "$LIMIT" "$TB finished by $BACKUP" "T('$TB')['state']=='done'"
get_file moved.txt > "$OUT/moved.txt" 2> /dev/null || true
python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == b'moved' else 1)" "$OUT/moved.txt" \
  || fail "moved.txt does not hold moved: $(od -c "$OUT/moved.txt" | head -1)"
cf messages --all > "$OUT/messages.txt"
MOVED_LINES=$(cf --json messages --all | python3 -c "import json,sys
ms=json.load(sys.stdin)['messages']
print(len([m for m in ms if m['to']=='you' and m['kind'] not in ('result', 'question') and '$TB' in (m['taskId'] or '') + m['body'] and '$BACKUP' in m['body']]))")
[ "$MOVED_LINES" = 1 ] || fail "you were told of the move $MOVED_LINES times, not once (messages.txt)"
holds "not any(t['assignee']=='w1' and t['state'] not in ('finished', 'checked') for t in b['tasks'])" || fail "w1 still holds a task"
WHY=$(cf --json messages --all | python3 -c "import json,sys
ms=json.load(sys.stdin)['messages']
print(next(m['body'] for m in ms if m['to']=='you' and '$BACKUP' in m['body'])[:200].replace(chr(10), ' '))")
door "window.__t.card('$TB'); return 1" > /dev/null 2>&1 || true
pass "B3 w1's harness ended as it started, for $TB; it moved to $BACKUP, which finished it (moved.txt holds moved); you were told once: $WHY"
finish 0
