#!/bin/sh
# A coordinator's tool calls and reasoning in its history, live (the candidate spec's CAND-18), on
# HARNESS (and HARNESS_MODEL, else its own). No window: a host and cf4 alone, on a scratch home;
# your board is not touched.
#   H1  lead1, a lead on HARNESS, in PROJECT (a scratch folder; for Claude Code your trusted
#       ~/cf4-claude-check, emptied after), which holds notes.txt;
#   H2  one small turn: asked in its terminal to think first, read notes.txt, run a command that
#       fails, change nothing, and reply DONE;
#   H3  its history without --tools says how many tool calls it does not tell, and tells none;
#       with --tools it tells them, the read before its reply; its reasoning is told where its
#       harness wrote it readably, or said once to be unreadable: which, is kept in the verdict.
# The harnesses' settings files: names and times only, before and after. What is kept goes to
# OUT, with the run's folder written <run>, the home ~, the user's name <user>, and any email
# masked.
# Run it from a copy: sh reads a script as it goes.
set -u
ROOT=${ROOT:-$(cd "$(dirname "$0")/../.." && pwd -P)}
BIN=${BIN:-$ROOT/target/debug}
HARNESS=${HARNESS:-pi}
HARNESS_MODEL=${HARNESS_MODEL:-}
OUT=${OUT:-$ROOT/proofs/CANDIDATE/runs/history-$HARNESS}
RUN=$(mktemp -d /tmp/cf4-h.XXXXXX)
PROJECT=${PROJECT:-$RUN/project}
# A folder of the person's is used only when it is empty, as it is left.
case "$PROJECT" in
  "$RUN"/*) ;;
  *) [ -d "$PROJECT" ] && [ -z "$(ls -A "$PROJECT")" ] || { echo "PROJECT must be an empty folder: $PROJECT" >&2; rm -rf "$RUN"; exit 2; } ;;
esac
export CONSENSFLOW4_HOME="$RUN/home"
SOCK=$RUN/h.sock
mkdir -p "$PROJECT" "$OUT" "$CONSENSFLOW4_HOME"
rm -f "$OUT"/*
printf 'The light is red.\nThe door is shut.\n' > "$PROJECT/notes.txt"

cf() { CF4_SOCKET="$SOCK" "$BIN/cf4" --project "$PROJECT" "$@"; }
lead_line() { cf board 2> /dev/null | grep -E '^  lead1 ' || true; }
settings_times() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
note() { printf 'NOTE  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
finish() {
  code=$1
  cf screen lead1 > "$OUT/lead1-screen.txt" 2>&1 || true
  cf --json messages --all > "$OUT/messages.json" 2> /dev/null || true
  CF4_SOCKET="$SOCK" "$BIN/cf4" host stop > /dev/null 2>&1 || true
  sleep 2
  settings_times > "$OUT/settings-after.txt"
  changed=$(diff "$OUT/settings-before.txt" "$OUT/settings-after.txt" | sed -n 's/^> //p' | tr '\n' ';')
  note "harness settings files: ${changed:-each kept its time}"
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
  # The trusted folder is emptied; a scratch one goes with the run.
  case "$PROJECT" in
    "$RUN"/*) ;;
    *) find "$PROJECT" -mindepth 1 -maxdepth 1 -exec rm -rf {} + ;;
  esac
  rm -rf "$RUN"
  if [ "$code" = 0 ]; then echo "VERDICT: passed" | tee -a "$OUT/verdict.txt"; else echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"; fi
  exit "$code"
}
fail() { printf 'FAIL  %s\n' "$*" | tee -a "$OUT/verdict.txt"; finish 1; }
trap 'fail "interrupted"' INT TERM

settings_times > "$OUT/settings-before.txt"
"$BIN/cf-host" --socket "$SOCK" > "$RUN/host.log" 2>&1 &
i=0
until [ -S "$SOCK" ]; do i=$((i + 1)); [ "$i" -le 30 ] || fail "the host did not start"; sleep 0.5; done

# H1. The project and lead1.
cf project add "$PROJECT" --name "History check" --harness "$HARNESS" ${HARNESS_MODEL:+--model "$HARNESS_MODEL"} > "$OUT/project-add.txt" 2>&1 || fail "project add: $(head -2 "$OUT/project-add.txt")"
cf team stop chief > /dev/null 2>&1 || true
cf team add lead1 --role lead --harness "$HARNESS" ${HARNESS_MODEL:+--model "$HARNESS_MODEL"} > "$OUT/team-add.txt" 2>&1 \
  || fail "team add: $(head -2 "$OUT/team-add.txt")"
pass "H1 lead1 on $HARNESS ${HARNESS_MODEL:-(its own model)}"

# H2. One small turn.
cf say lead1 "Think it through first. Then, with your own tools and one call each, in this order: read the file notes.txt in this folder; then run the shell command: ls no-such-folder (it fails, which is expected). Change nothing, start no task, and write to no one. Then reply with exactly one line: DONE." > "$OUT/say.txt" 2>&1 \
  || fail "say: $(head -2 "$OUT/say.txt")"
i=0
until lead_line | grep -q working; do i=$((i + 1)); [ "$i" -le 240 ] || fail "lead1 did not start its turn in 240 s"; sleep 1; done
i=0
until lead_line | grep -qv working && lead_line | grep -qv ' unread'; do
  i=$((i + 1)); [ "$i" -le 300 ] || fail "lead1's turn did not end in 300 s"; sleep 1
done
sleep 4
pass "H2 lead1 took its turn: $(lead_line | sed 's/  */ /g')"

# H3. Its history, without its tool calls and with them.
cf history --of lead1 > "$OUT/history.txt" 2>&1 || fail "history: $(head -2 "$OUT/history.txt")"
cf history --of lead1 --tools > "$OUT/history-tools.txt" 2>&1 || fail "history --tools: $(head -2 "$OUT/history-tools.txt")"
CALLS=$(grep -c "^lead1's tool call: " "$OUT/history-tools.txt")
[ "$CALLS" -ge 2 ] || fail "--tools tells $CALLS tool calls"
grep "^lead1's tool call: " "$OUT/history-tools.txt" | grep -q 'notes\.txt' || fail "no tool call reads notes.txt"
grep "^lead1's tool call: " "$OUT/history-tools.txt" | grep -q 'no-such-folder' || fail "no tool call runs ls no-such-folder"
grep -q "tool call: " "$OUT/history.txt" && fail "the history without --tools tells a tool call"
NOT_TOLD=$(grep -Eo '\(([0-9]+) tool calls? of its (is|are) not told here' "$OUT/history.txt" | grep -Eo '[0-9]+' | python3 -I -c 'import sys; print(sum(int(n) for n in sys.stdin.read().split()))')
[ "$NOT_TOLD" = "$CALLS" ] || fail "the history says $NOT_TOLD tool calls are not told; --tools tells $CALLS"
python3 -I -c 'import sys
text = open(sys.argv[1], encoding="utf-8").read()
read = text.find("notes.txt", text.find("tool call: "))
done = text.rfind("lead1: DONE")
sys.exit(0 if 0 <= read < done else 1)' "$OUT/history-tools.txt" || fail "the read of notes.txt is not told before lead1's DONE"
pass "H3 $CALLS tool calls, told with --tools only (the read before its DONE), and said to be not told without"
READABLE=$(grep -c "^lead1's reasoning: " "$OUT/history.txt")
if grep -q "(its reasoning is not told where its harness kept it unreadable)" "$OUT/history.txt"; then UNREADABLE=yes; else UNREADABLE=no; fi
note "reasoning on $HARNESS: $READABLE readable lines told; some kept unreadable: $UNREADABLE"
[ "$READABLE" -gt 0 ] || [ "$UNREADABLE" = yes ] || note "no reasoning in its record at all"
finish 0
