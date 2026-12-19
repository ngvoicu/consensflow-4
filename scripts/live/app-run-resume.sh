# shellcheck shell=sh
# SCENARIO=resume in app-run.sh. Give a routed task to w1, send it back, stop
# w1 while its question waits and check that another member cannot take it.
# The explicit start must deliver the answer and preserve the correction.
[ "$ROLE" != designer ] || fail "SCENARIO=resume requires a tiered role"

json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
# Every message, as JSON, in Python: ms.
qm() {
  cf --json messages --all > "$OUT/messages-now.json"
  q "ms=json.load(open('$OUT/messages-now.json'))['messages']
$1"
}

# B1. A free peer with the same role and tier.
LISTED=$(q "print((M('w1')['model'] or ''))")
[ -n "$LISTED" ] || fail "w1 has no model from its list"
cf team add w2 --role "$ROLE" --tier standard --harness "$HARNESS" --model "$LISTED" > "$OUT/peer-add.txt" 2>&1 \
  || fail "could not add w2: $(head -2 "$OUT/peer-add.txt")"
wait_for 30 "w2 available" "M('w2')['availability']['state']=='available'"
pass "B1 hired w2 alongside w1 ($HARNESS, $LISTED)"

# B2. A task to w1's slot, by role and tier.
BRIEF="Write a file named moved.txt in this project's folder holding the single word draft, then finish with: cf4 task finish \"moved.txt holds draft\"."
cf task new "Write moved.txt" --brief "$BRIEF" --role "$ROLE" --tier standard > "$OUT/task-new.txt" 2>&1 \
  || fail "could not route the task: $(head -2 "$OUT/task-new.txt")"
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

# B5. A pending question cannot be moved solely because its member stopped.
cf team stop w1 > "$OUT/w1-stop.txt" 2>&1 || fail "could not stop w1"
wait_for 30 "w1 to stop" "M('w1')['availability']['state']=='stopped' and not M('w1')['running']"
if cf task assign "$TB" w2 > "$OUT/rejected.txt" 2>&1; then fail "moved a waiting task"; fi
holds "T('$TB')['assignee']=='w1' and T('$TB')['state']=='waiting' and not M('w2')['running']" || fail "w1 lost its question"
pass "B5 $TB stayed with w1 while it was stopped"

# B6. Answer while stopped, then resume w1 explicitly.
cf answer "$ASKED" "No capitals: the word moved, in small letters." > "$OUT/answer.txt" 2>&1 || fail "$ASKED could not be answered: $(head -2 "$OUT/answer.txt")"
grep -q "is sent to w1\." "$OUT/answer.txt" || fail "the answer was not sent to w1: $(head -2 "$OUT/answer.txt")"
holds "T('$TB')['assignee']=='w1' and not M('w1')['running'] and not M('w2')['running']" || fail "an answer started a member"
cf team start w1 > "$OUT/w1-start.txt" 2>&1 || fail "could not restart w1"
wait_for "$LIMIT" "$TB finished by w1" "T('$TB')['state']=='done' and T('$TB')['assignee']=='w1'"
get_file moved.txt > "$OUT/moved.txt" 2> /dev/null || true
python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == b'moved' else 1)" "$OUT/moved.txt" \
  || fail "moved.txt does not hold moved: $(od -c "$OUT/moved.txt" | head -1)"
cf messages --all > "$OUT/messages.txt"
holds "not M('w2')['running']" || fail "unexpected peer launch"
pass "B6 w1 resumed with the correction and answer to $ASKED intact, and wrote moved.txt as requested"
finish 0
