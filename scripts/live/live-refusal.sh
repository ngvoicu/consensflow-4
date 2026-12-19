#!/bin/sh
# A provider's refusal, live (the candidate spec's CAND-16), on a harness whose account is out of
# quota or credit now: REFUSED_HARNESS (muse: Muse Code at its usage limit), on its own model, or
# REFUSED_MODEL. No window: a host and cf4 alone, on a scratch home and a scratch project folder;
# your board is not touched.
#   R1  w1, a standard worker on ASKS_ON (pi, its own model), with a free peer on the same; a task
#       asks w1 to ask you which word to write first;
#   R2  w1 asks, and the question waits for you;
#   R3  w1 stopped and changed to REFUSED_HARNESS; you answer; w1 started again;
#   R4  its turn there is refused, after it read your answer or before (Muse Code's first model
#       call may run and read the board's inbox, and its next be refused); its record says why;
#       you are told once. The owner reassigns it to w2 with the question and answer.
#       w1 stays blocked across the move.
#   R5  w2 writes answer.txt with your word and reports it.
# The harnesses' settings files: names and times only, before and after. What is kept goes to
# OUT, with the run's folder written <run>, the home ~, the user's name <user>, and any email
# masked.
# Run it from a copy: sh reads a script as it goes.
set -u
ROOT=${ROOT:-$(cd "$(dirname "$0")/../.." && pwd -P)}
BIN=${BIN:-$ROOT/target/debug}
ASKS_ON=${ASKS_ON:-pi}
REFUSED_HARNESS=${REFUSED_HARNESS:-muse}
REFUSED_MODEL=${REFUSED_MODEL:-}
WORD=${WORD:-lantern}
OUT=${OUT:-$ROOT/proofs/CANDIDATE/runs/refusal-muse}
RUN=$(mktemp -d /tmp/cf4-r.XXXXXX)
PROJECT=$RUN/project
export CONSENSFLOW4_HOME="$RUN/home"
SOCK=$RUN/h.sock
mkdir -p "$PROJECT" "$OUT" "$CONSENSFLOW4_HOME"
rm -f "${OUT:?}"/*
printf '# Refusal check\n' > "$PROJECT/README.md"

cf() { CF4_SOCKET="$SOCK" "$BIN/cf4" --project "$PROJECT" "$@"; }
q() {
  cf --json board | python3 -I -c "import json,sys
b=json.load(sys.stdin)['board']
T=lambda i: next((t for t in b['tasks'] if t['id']==i), None)
M=lambda n: next((m for m in b['members'] if m['name']==n), None)
$1"
}
qm() {
  cf --json messages --all | python3 -I -c "import json,sys
ms=json.load(sys.stdin)['messages']
$1"
}
holds() { q "sys.exit(0 if ($1) else 1)" 2> /dev/null; }
settings_times() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    # shellcheck disable=SC2088 # Keep the home path out of the report.
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
# What each terminal shows now, and the board's view of each member's state, kept.
screens() {
  for who in w1 w2; do cf screen "$who" T-1 > "$OUT/$who-screen$1.txt" 2>&1 || true; done
  q "print('\n'.join('%s %s' % (m['name'], json.dumps(m.get('status'))) for m in b['members']))" > "$OUT/states$1.txt" 2>&1 || true
}
finish() {
  code=$1
  screens -end
  cf --json messages --all > "$OUT/messages.json" 2> /dev/null || true
  cf board > "$OUT/board.txt" 2> /dev/null || true
  CF4_SOCKET="$SOCK" "$BIN/cf4" host stop > /dev/null 2>&1 || true
  sleep 2
  settings_times > "$OUT/settings-after.txt"
  changed=$(diff "$OUT/settings-before.txt" "$OUT/settings-after.txt" | sed -n 's/^> //p' | tr '\n' ';')
  printf 'NOTE  harness settings files: %s\n' "${changed:-each kept its time}" | tee -a "$OUT/verdict.txt"
  python3 -I -c 'import os, re, sys
out, run, home, user = sys.argv[1:5]
for name in os.listdir(out):
    path = os.path.join(out, name)
    try:
        text = open(path, encoding="utf-8").read()
    except (UnicodeDecodeError, OSError):
        continue
    masked = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
    masked = masked.replace("/private" + run, "<run>").replace(run, "<run>").replace(home, "~")
    masked = re.sub(r"\b" + re.escape(user) + r"\b", "<user>", masked)
    if masked != text:
        open(path, "w", encoding="utf-8").write(masked)' "$OUT" "$RUN" "$HOME" "$(id -un)"
  rm -rf "$RUN"
  if [ "$code" = 0 ]; then echo "VERDICT: passed" | tee -a "$OUT/verdict.txt"; else echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"; fi
  exit "$code"
}
fail() { printf 'FAIL  %s\n' "$*" | tee -a "$OUT/verdict.txt"; finish 1; }
wait_for() {
  limit=$1 what=$2 cond=$3 i=0
  while ! holds "$cond"; do
    i=$((i + 1))
    [ "$i" -le "$limit" ] || fail "timed out after $limit s waiting for $what"
    sleep 1
  done
}
trap 'fail "interrupted"' INT TERM

settings_times > "$OUT/settings-before.txt"
"$BIN/cf-host" --socket "$SOCK" > "$RUN/host.log" 2>&1 &
i=0
until [ -S "$SOCK" ]; do i=$((i + 1)); [ "$i" -le 30 ] || fail "the host did not start"; sleep 0.5; done

# R1. The project, two independent members and one routed task.
cf project add "$PROJECT" --name "Refusal check" --harness "$ASKS_ON" > "$OUT/project-add.txt" 2>&1 || fail "project add: $(head -2 "$OUT/project-add.txt")"
cf team stop chief > /dev/null 2>&1 || true
cf team add w1 --harness "$ASKS_ON" --role worker --tier standard > "$OUT/team-add.txt" 2>&1 || fail "team add: $(head -2 "$OUT/team-add.txt")"
cf team add w2 --harness "$ASKS_ON" --role worker --tier standard > "$OUT/peer-add.txt" 2>&1 || fail "peer: $(head -2 "$OUT/peer-add.txt")"
BRIEF="First ask the person which single word to write, with: cf4 ask \"Which word should answer.txt hold?\" and wait for the answer. Then write a file named answer.txt in this project's folder holding only that word, and finish with: cf4 task finish \"answer.txt holds <the word>\"."
cf task new "Write answer.txt" --brief "$BRIEF" --tier standard --role worker > "$OUT/task-new.txt" 2>&1 || fail "task new: $(head -2 "$OUT/task-new.txt")"
pass "R1 w1 on $ASKS_ON's own model, with w2 on the same; T-1 given to w1"

# R2. w1 asks.
i=0
Q=
while [ -z "$Q" ]; do
  Q=$(qm "print(next((m['id'] for m in ms if m['kind']=='question' and m['from']=='w1' and m['to']=='you'), ''))" 2> /dev/null)
  [ -n "$Q" ] && break
  i=$((i + 1)); [ "$i" -le 240 ] || fail "w1 asked nothing in 240 s"
  holds "T('T-1')['state']=='done'" && fail "w1 finished without asking"
  holds "T('T-1')['assignee']!='w1'" && fail "T-1 left w1 before it asked"
  screens ""
  sleep 1
done
pass "R2 w1 asked you $Q"

# R3. Stopped, moved to the refused model, answered, started.
cf team stop w1 > "$OUT/stop.txt" 2>&1 || fail "team stop: $(head -2 "$OUT/stop.txt")"
sleep 3
cf team change w1 --harness "$REFUSED_HARNESS" ${REFUSED_MODEL:+--model "$REFUSED_MODEL"} > "$OUT/change.txt" 2>&1 || fail "team change: $(head -2 "$OUT/change.txt")"
cf answer "$Q" "$WORD" > "$OUT/answer.txt" 2>&1 || fail "answer: $(head -2 "$OUT/answer.txt")"
cf team start w1 > "$OUT/start.txt" 2>&1 || fail "team start: $(head -2 "$OUT/start.txt")"
pass "R3 w1 stopped, changed to $REFUSED_HARNESS ${REFUSED_MODEL:-(its own model)}, your answer given, w1 started again"

# R4. Confirm the hold and one owner notice before requesting a move.
i=0
until holds "M('w1')['availability']['state']=='blocked' and not M('w1')['running']"; do
  cf screen w1 T-1 > "$OUT/w1-screen.next" 2> /dev/null && mv "$OUT/w1-screen.next" "$OUT/w1-refused-screen.txt"
  i=$((i + 1)); [ "$i" -le 240 ] || fail "no stopped, blocked w1 after 240 s"
  holds "T('T-1')['state']=='done'" && fail "w1 finished without a refusal"
  holds "T('T-1')['assignee']!='w1'" && fail "T-1 was moved without approval"
  sleep 1
done
holds "T('T-1')['assignee']=='w1' and T('T-1')['refusal']['coverage']['state']=='held' and M('w1')['availability']['kind'] in ('credit','usage') and not M('w2')['running']" || fail "the refusal did not hold T-1 with w1"
NOTICE="m['to']=='you' and '@w1 holds T-1: its provider refused the turn' in m['body']"
WHY=$(qm "print(next((m['body'] for m in ms if $NOTICE), '').replace(chr(10), ' '))")
printf '%s\n' "$WHY" > "$OUT/why.txt"
TOLD=$(qm "print(len([m for m in ms if $NOTICE]))")
[ "$TOLD" = 1 ] || fail "expected one refusal notice, got $TOLD"
rm -f "$OUT/w1-screen.next"
cf task assign T-1 w2 > "$OUT/move.txt" 2>&1 || fail "reassignment failed: $(head -2 "$OUT/move.txt")"
wait_for 30 "T-1 assigned to w2 while w1 stays blocked" "T('T-1')['assignee']=='w2' and M('w1')['availability']['state']=='blocked'"
GIVEN=$(qm "print(next((m['body'] for m in ms if m['to']=='w2' and m['kind']=='task'), '').replace(chr(10), ' '))")
printf '%s\n' "$GIVEN" > "$OUT/given.txt"
case "$GIVEN" in *"asked $Q"*"$WORD"*) ;; *) fail "w2 was not given your question and answer: $GIVEN" ;; esac
pass "R4 w1's turn was refused; T-1 moved to w2 with $Q and your answer; you were told once: $WHY"

# R5. The new assignee finishes it.
wait_for 300 "T-1 done by w2" "T('T-1')['state']=='done' and T('T-1')['assignee']=='w2'"
python3 -I -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == sys.argv[2].encode() else 1)" "$PROJECT/answer.txt" "$WORD" \
  || fail "answer.txt does not hold $WORD"
holds "M('w1')['availability']['state']=='blocked' and not M('w1')['running']" || fail "completion on w2 unblocked w1"
pass "R5 w2 wrote answer.txt ($WORD) and reported T-1"
finish 0
