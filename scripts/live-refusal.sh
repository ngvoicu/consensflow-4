#!/bin/sh
# A provider's refusal, live, on Muse Code (the candidate spec's CAND-16). No window: a host and
# cf4 alone, on a scratch home and a scratch project folder; your board is not touched.
#   R1  w1, a standard worker on Muse Code's own model, with a backup on the same; a task asks
#       w1 to ask you which word to write first;
#   R2  w1 asks, and the question waits for you;
#   R3  w1 stopped and changed to REFUSED_MODEL (muse-spark-1.3, which its provider refuses
#       for billing: 402); you answer; w1 started again;
#   R4  its turn is refused; its record says why; the task moves to the backup, with your
#       question and answer; you are told once, why; w1 is not typed to again;
#   R5  the backup writes answer.txt with your word and reports it.
# The harnesses' settings files: names and times only, before and after. What is kept goes to
# OUT, with the run's folder written <run>, the home ~, and any email masked.
# Run it from a copy: sh reads a script as it goes.
set -u
ROOT=${ROOT:-$(cd "$(dirname "$0")/.." && pwd -P)}
BIN=${BIN:-$ROOT/target/debug}
REFUSED_MODEL=${REFUSED_MODEL:-muse-spark-1.3}
WORD=${WORD:-lantern}
OUT=${OUT:-$ROOT/proofs/CANDIDATE/runs/refusal-muse}
RUN=$(mktemp -d /tmp/cf4-r.XXXXXX)
PROJECT=$RUN/project
export CONSENSFLOW4_HOME="$RUN/home"
SOCK=$RUN/h.sock
mkdir -p "$PROJECT" "$OUT" "$CONSENSFLOW4_HOME"
rm -f "$OUT"/*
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
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
finish() {
  code=$1
  cf --json messages --all > "$OUT/messages.json" 2> /dev/null || true
  cf board > "$OUT/board.txt" 2> /dev/null || true
  CF4_SOCKET="$SOCK" "$BIN/cf4" host stop > /dev/null 2>&1 || true
  sleep 2
  settings_times > "$OUT/settings-after.txt"
  changed=$(diff "$OUT/settings-before.txt" "$OUT/settings-after.txt" | sed -n 's/^> //p' | tr '\n' ';')
  printf 'NOTE  harness settings files: %s\n' "${changed:-each kept its time}" | tee -a "$OUT/verdict.txt"
  python3 -I -c 'import os, re, sys
out, run, home = sys.argv[1:4]
for name in os.listdir(out):
    path = os.path.join(out, name)
    try:
        text = open(path, encoding="utf-8").read()
    except (UnicodeDecodeError, OSError):
        continue
    masked = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
    masked = masked.replace("/private" + run, "<run>").replace(run, "<run>").replace(home, "~")
    if masked != text:
        open(path, "w", encoding="utf-8").write(masked)' "$OUT" "$RUN" "$HOME"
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

# R1. The project, w1 and its backup, and the task.
cf project add "$PROJECT" --name "Refusal check" > "$OUT/project-add.txt" 2>&1 || fail "project add: $(head -2 "$OUT/project-add.txt")"
cf team add w1 --harness muse --role worker --tier standard > "$OUT/team-add.txt" 2>&1 || fail "team add: $(head -2 "$OUT/team-add.txt")"
cf team backup w1 --harness muse --name w1-backup > "$OUT/backup-add.txt" 2>&1 || fail "backup: $(head -2 "$OUT/backup-add.txt")"
BRIEF="First ask the person which single word to write, with: cf4 ask \"Which word should answer.txt hold?\" and wait for the answer. Then write a file named answer.txt in this project's folder holding only that word, and finish with: cf4 task finish \"answer.txt holds <the word>\"."
cf task new "Write answer.txt" --brief "$BRIEF" --tier standard --role worker > "$OUT/task-new.txt" 2>&1 || fail "task new: $(head -2 "$OUT/task-new.txt")"
pass "R1 w1 on Muse Code's own model, with the backup w1-backup on the same; T-1 given to w1"

# R2. w1 asks.
i=0
Q=
while [ -z "$Q" ]; do
  Q=$(qm "print(next((m['id'] for m in ms if m['kind']=='question' and m['from']=='w1' and m['to']=='you'), ''))" 2> /dev/null)
  [ -n "$Q" ] && break
  i=$((i + 1)); [ "$i" -le 240 ] || fail "w1 asked nothing in 240 s"
  holds "T('T-1')['state']=='done'" && fail "w1 finished without asking"
  sleep 1
done
pass "R2 w1 asked you $Q"

# R3. Stopped, moved to the refused model, answered, started.
cf team stop w1 > "$OUT/stop.txt" 2>&1 || fail "team stop: $(head -2 "$OUT/stop.txt")"
sleep 3
cf team change w1 --harness muse --model "$REFUSED_MODEL" > "$OUT/change.txt" 2>&1 || fail "team change: $(head -2 "$OUT/change.txt")"
cf answer "$Q" "$WORD" > "$OUT/answer.txt" 2>&1 || fail "answer: $(head -2 "$OUT/answer.txt")"
cf team start w1 > "$OUT/start.txt" 2>&1 || fail "team start: $(head -2 "$OUT/start.txt")"
pass "R3 w1 stopped, changed to $REFUSED_MODEL, your answer given, w1 started again"

# R4. Refused, and moved.
i=0
until holds "T('T-1')['assignee']=='w1-backup'"; do
  cf screen w1 T-1 > "$OUT/w1-screen.txt" 2> /dev/null || true
  i=$((i + 1)); [ "$i" -le 240 ] || fail "T-1 did not move to w1-backup in 240 s"
  holds "T('T-1')['state']=='done'" && fail "T-1 was finished by w1 itself: its turn was not refused"
  sleep 1
done
WHY=$(qm "print(next((m['body'] for m in ms if m['to']=='you' and 'w1-backup' in m['body'] and 'moved' in m['body']), '').replace(chr(10), ' '))")
printf '%s\n' "$WHY" > "$OUT/why.txt"
case "$WHY" in *"out of credit"* | *"quota ran out"*) ;; *) fail "the move does not say a refusal: $WHY" ;; esac
TOLD=$(qm "print(len([m for m in ms if m['to']=='you' and 'w1-backup' in m['body'] and 'moved' in m['body']]))")
[ "$TOLD" = 1 ] || fail "you were told $TOLD times"
GIVEN=$(qm "print(next((m['body'] for m in ms if m['to']=='w1-backup' and m['kind']=='task'), '').replace(chr(10), ' '))")
printf '%s\n' "$GIVEN" > "$OUT/given.txt"
case "$GIVEN" in *"asked $Q"*"$WORD"*) ;; *) fail "the backup was not given your question and answer: $GIVEN" ;; esac
pass "R4 w1's turn was refused; T-1 moved to w1-backup with $Q and your answer; you were told once: $WHY"

# R5. The backup finishes it.
wait_for 300 "T-1 done by w1-backup" "T('T-1')['state']=='done' and T('T-1')['assignee']=='w1-backup'"
python3 -I -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read().strip() == sys.argv[2].encode() else 1)" "$PROJECT/answer.txt" "$WORD" \
  || fail "answer.txt does not hold $WORD"
pass "R5 w1-backup wrote answer.txt ($WORD) and reported T-1"
finish 0
