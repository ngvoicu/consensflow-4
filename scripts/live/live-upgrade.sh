#!/bin/sh
# An in-place Candidate upgrade with conversations in it (the candidate spec's CAND-21), on the
# Mac. OLD_APP (your installed ConsensFlow4 Candidate by default) is copied to a scratch folder and
# the copy upgraded: your app and your board (~/.consensflow4-candidate) are not touched. Every
# process has CONSENSFLOW4_HOME set to a scratch home. No window is opened: the host and cf4 of the
# app, which ask the board what the window asks.
#   U1  the old Candidate's host, a project in a scratch folder, a Chief on Codex and counsel on Pi;
#       each told a word to keep, through the board, and takes one small turn;
#   U2  its host stopped, as the packaging script's install steps say, the team's terminals with it;
#   U3  this repository's HEAD packaged (scripts/package-candidate.sh) and put over the copy with
#       ditto, as those steps say; codesign --verify;
#   U4  the new host opened on the old board: the store brought up, the old one kept beside it
#       (where the new build's layout is another; none where it is the same);
#       the messages and the project list the same byte for byte, every field the old board had
#       the same; the project paused; each history tells the turn from before the upgrade;
#   U5  resumed: each back in its own conversation, asked for its word without being told it,
#       answers it; each history tells both turns in one conversation.
# The harnesses' settings files: names and times only, before and after. What is kept goes to
# OUT, with the run's folder written <run>, the home ~, the user's name <user>, and any email
# masked. Run it from a copy, with ROOT set to this repository: sh reads a script as it goes.
set -u
ROOT=${ROOT:-$(cd "$(dirname "$0")/../.." && pwd -P)}
OLD_APP=${OLD_APP:-/Applications/ConsensFlow4 Candidate.app}
OUT=${OUT:-$ROOT/proofs/CANDIDATE/runs/upgrade-conversations}
TURN_LIMIT=${TURN_LIMIT:-300}
RUN=$(mktemp -d /tmp/cf4-up.XXXXXX)
APP="$RUN/app/ConsensFlow4 Candidate.app"
BIN="$APP/Contents/MacOS"
export CONSENSFLOW4_HOME="$RUN/home"
PROJECT=$RUN/project
mkdir -p "$RUN/app" "$CONSENSFLOW4_HOME" "$PROJECT" "$OUT"
rm -rf "${OUT:?}"/*
mkdir -p "$OUT/before" "$OUT/after"
HOST=

cf() { "$BIN/cf4" --project "$PROJECT" "$@"; }
# How a history names a member: the Chief as "The Chief", counsel by its name.
said_by() { if [ "$1" = chief ]; then echo "The Chief"; else echo "$1"; fi; }
settings_times() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
note() { printf 'NOTE  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
host_up() {
  "$BIN/cf-host" > "$RUN/host-$1.log" 2>&1 &
  HOST=$!
  i=0
  until cf project list > /dev/null 2>&1; do i=$((i + 1)); [ "$i" -le 60 ] || fail "the $1 host did not answer in 30 s"; sleep 0.5; done
}
host_down() {
  "$BIN/cf4" host stop > "$RUN/host-stop.txt" 2>&1 || true
  i=0
  while [ -n "$HOST" ] && kill -0 "$HOST" 2> /dev/null; do i=$((i + 1)); [ "$i" -le 60 ] || fail "the host's process $HOST still runs 30 s after it was asked to stop"; sleep 0.5; done
  HOST=
}
finish() {
  code=$1
  for name in chief counsel; do cf screen "$name" > "$OUT/after/screen-$name.txt" 2>&1 || true; done
  [ -z "$HOST" ] || host_down
  settings_times > "$OUT/settings-after.txt"
  changed=$(diff "$OUT/settings-before.txt" "$OUT/settings-after.txt" | sed -n 's/^> //p' | tr '\n' ';')
  note "harness settings files: ${changed:-each kept its time}"
  cp "$RUN"/host-*.log "$OUT/" 2> /dev/null || true
  python3 -I -c 'import os, re, sys
out, run, home, user = sys.argv[1:5]
for top, dirs, files in os.walk(out):
    for name in files:
        path = os.path.join(top, name)
        try:
            text = open(path, encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue
        masked = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
        masked = masked.replace("/private" + run, "<run>").replace(run, "<run>").replace(home, "~")
        masked = re.sub(r"\b" + re.escape(user) + r"\b", "<user>", masked)
        if masked != text:
            open(path, "w", encoding="utf-8").write(masked)' "$OUT" "$RUN" "$HOME" "$(id -un)"
  rm -rf "${RUN:?}"
  if [ "$code" = 0 ]; then echo "VERDICT: passed" | tee -a "$OUT/verdict.txt"; else echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"; fi
  exit "$code"
}
fail() { printf 'FAIL  %s\n' "$*" | tee -a "$OUT/verdict.txt"; finish 1; }
trap 'fail "interrupted"' INT TERM

# A member's state on the board, as one word: working, rest (running, not working, nothing unread),
# or other.
state() {
  cf --json board 2> /dev/null | python3 -I -c 'import json, sys
b = json.load(sys.stdin)["board"]
m = next((m for m in b["members"] if m["name"] == sys.argv[1]), None)
s = ((m or {}).get("status") or {}).get("state")
if m and m["running"] and s == "working":
    print("working")
elif m and m["running"] and s in ("idle", "done") and m["unread"] == 0:
    print("rest")
else:
    print("other")' "$1"
}
# Waits until each member named is at rest for 5 s in a row. After "turn", each must be seen
# working first: all are watched at once, so a turn that ends while another goes on is seen.
at_rest() {
  turn=no
  if [ "$1" = turn ]; then turn=yes; shift; fi
  seen=; i=0
  while :; do
    all=yes
    for who in "$@"; do
      s=$(state "$who")
      [ "$s" = working ] && case " $seen " in *" $who "*) ;; *) seen="$seen $who" ;; esac
      ok=no
      if [ "$s" = rest ]; then
        if [ "$turn" = no ]; then ok=yes; else case " $seen " in *" $who "*) ok=yes ;; esac; fi
      fi
      [ "$ok" = yes ] || all=no
    done
    if [ "$all" = yes ]; then still=$((${still:-0} + 1)); else still=0; fi
    [ "$still" -ge 5 ] && { still=0; return 0; }
    i=$((i + 1))
    after=; [ "$turn" = no ] || after=" after a turn"
    [ "$i" -le "$TURN_LIMIT" ] || fail "$* not at rest$after within $TURN_LIMIT s (seen working:${seen:- none})"
    sleep 1
  done
}

settings_times > "$OUT/settings-before.txt"
ditto "$OLD_APP" "$APP" || fail "the old app could not be copied"
OLD_BUILD="build $(defaults read "$APP/Contents/Info.plist" CFBundleVersion), $(defaults read "$APP/Contents/Info.plist" CF4SourceRevision | cut -c1-7)"

# U1. The old Candidate: a project, a Chief and counsel, each told a word.
host_up old
if cf project add "$PROJECT" --name "Upgrade check" --harness codex --model gpt-6.2-sol --effort low > "$OUT/before/project-add.txt" 2>&1; then
  cf project close > /dev/null 2>&1 || fail "the project could not be closed before its team was added"
  cf team add counsel --role counsel --harness pi --model openai/gpt-5.6-luna > "$OUT/before/team-add.txt" 2>&1 \
    || fail "team add: $(head -3 "$OUT/before/team-add.txt")"
else
  cf project add "$PROJECT" --name "Upgrade check" > "$OUT/before/project-add.txt" 2>&1 || fail "project add: $(head -2 "$OUT/before/project-add.txt")"
  cf project close > /dev/null 2>&1 || fail "the project could not be closed before its team was added"
  cf team add chief --role chief --harness codex --model gpt-6.2-sol --effort low > "$OUT/before/team-add.txt" 2>&1 \
    && cf team add counsel --role counsel --harness pi --model openai/gpt-5.6-luna >> "$OUT/before/team-add.txt" 2>&1 \
    || fail "team add: $(head -3 "$OUT/before/team-add.txt")"
fi
cf project resume > /dev/null 2>&1 || fail "the project could not be resumed"
at_rest chief counsel
cf say chief "Keep this word for later: amber. Start no task and write to no one. Reply with exactly one line: KEPT." > /dev/null 2>&1 || fail "say to chief"
cf say counsel "Keep this word for later: cobalt. Start no task and write to no one. Reply with exactly one line: KEPT." > /dev/null 2>&1 || fail "say to counsel"
at_rest turn chief counsel
for name in chief counsel; do cf screen "$name" > "$OUT/before/screen-$name.txt" 2>&1 || true; done
pass "U1 the old Candidate ($OLD_BUILD): \"Upgrade check\" with a Chief on Codex and counsel on Pi; each told its word through the board, and took its turn"

# U2. Its host stopped, as the install steps say.
cf --json board > "$OUT/before/board.json" 2>&1
cf messages --all > "$OUT/before/messages.txt" 2>&1
cf --json messages --all > "$OUT/before/messages.json" 2>&1
"$BIN/cf4" project list > "$OUT/before/project-list.txt" 2>&1
host_down
# The store's layout number (SQLite's user_version) of the old board: same-layout builds open it
# directly; incompatible older alpha layouts are refused without modifying the database bytes.
LAYOUT_OLD=$(sqlite3 "$CONSENSFLOW4_HOME/board.sqlite3" 'PRAGMA user_version' 2> /dev/null)
OLD_SHA=$(shasum -a 256 "$CONSENSFLOW4_HOME/board.sqlite3" | awk '{print $1}')
pass "U2 the old host stopped with its team running: $(grep -c '^m-' "$OUT/before/messages.txt") messages"

# U3. This HEAD packaged and put over the copy.
OUT="$RUN/new" sh "$ROOT/scripts/package-candidate.sh" > "$RUN/package.txt" 2>&1 \
  || fail "packaging failed: $(tail -5 "$RUN/package.txt")"
ditto "$RUN/new/ConsensFlow4 Candidate.app" "$APP" || fail "ditto over the old app failed"
codesign --verify --deep --strict "$APP" > "$OUT/codesign.txt" 2>&1 || fail "codesign --verify: $(head -2 "$OUT/codesign.txt")"
NEW_BUILD="build $(defaults read "$APP/Contents/Info.plist" CFBundleVersion), $(defaults read "$APP/Contents/Info.plist" CF4SourceRevision | cut -c1-7)"
tail -6 "$RUN/package.txt" > "$OUT/package.txt"
pass "U3 this Candidate ($NEW_BUILD) packaged and put over the copy with ditto; codesign --verify passed"

# U4. Opened on the old board.
EXPECTED_LAYOUT=$("$BIN/cf4" --json doctor 2> /dev/null | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["ledger"]["expected_schema_version"])' 2> /dev/null || true)
if [ -n "$LAYOUT_OLD" ] && [ -n "$EXPECTED_LAYOUT" ] && [ "$LAYOUT_OLD" != "$EXPECTED_LAYOUT" ]; then
  if "$BIN/cf-host" --socket "$CONSENSFLOW4_HOME/host.sock" > "$OUT/new-host-refused.log" 2>&1; then
    fail "host unexpectedly opened incompatible layout $LAYOUT_OLD (expected $EXPECTED_LAYOUT)"
  fi
  AFTER_SHA=$(shasum -a 256 "$CONSENSFLOW4_HOME/board.sqlite3" | awk '{print $1}')
  [ "$OLD_SHA" = "$AFTER_SHA" ] || fail "incompatible layout $LAYOUT_OLD database was modified on refusal"
  pass "U4 incompatible alpha layout $LAYOUT_OLD cleanly refused by layout $EXPECTED_LAYOUT with unchanged database bytes"
  exit 0
fi
host_up new
LAYOUT_NEW=$(sqlite3 "$CONSENSFLOW4_HOME/board.sqlite3" 'PRAGMA user_version' 2> /dev/null)
[ -n "$LAYOUT_OLD" ] && [ -n "$LAYOUT_NEW" ] || fail "the store's layout could not be read (old: $LAYOUT_OLD, new: $LAYOUT_NEW)"
[ "$LAYOUT_OLD" = "$LAYOUT_NEW" ] || fail "unexpected layout change ($LAYOUT_OLD -> $LAYOUT_NEW)"
KEPT_BESIDE="the same layout $LAYOUT_NEW"
cf --json board > "$OUT/after/board.json" 2>&1
cf messages --all > "$OUT/after/messages.txt" 2>&1
cf --json messages --all > "$OUT/after/messages.json" 2>&1
"$BIN/cf4" project list > "$OUT/after/project-list.txt" 2>&1
cmp -s "$OUT/before/messages.txt" "$OUT/after/messages.txt" || fail "the messages changed across the upgrade"
cmp -s "$OUT/before/project-list.txt" "$OUT/after/project-list.txt" || fail "the project list changed across the upgrade"
python3 -I -c 'import json, sys
old, new = (json.load(open(p))["board"] for p in sys.argv[1:3])
# What a running host says of its terminals now is not kept: the old was read running, the new
# paused. The change counter of the board is the own count of each host.
live = {"running", "status", "paneId", "held", "startedOn", "terminals", "unread"}
def same(a, b, at):
    if isinstance(a, dict):
        for k in a:
            if (at.endswith("members[]") and k in live) or at + "." + k in ("board.change", "board.project.paused"):
                continue
            if k not in b:
                sys.exit(f"{at}.{k} is gone")
            same(a[k], b[k], f"{at}.{k}")
    elif isinstance(a, list):
        if len(a) != len(b):
            sys.exit(f"{at} has {len(b)} entries, not {len(a)}")
        for x, y in zip(a, b):
            same(x, y, at + "[]")
    elif a != b:
        sys.exit(f"{at} is {b!r}, not {a!r}")
same(old, new, "board")
o, n = (json.load(open(p)) for p in sys.argv[3:5])
same(o, n, "messages")' "$OUT/before/board.json" "$OUT/after/board.json" "$OUT/before/messages.json" "$OUT/after/messages.json" \
  > "$OUT/after/same.txt" 2>&1 || fail "the board changed across the upgrade: $(cat "$OUT/after/same.txt")"
python3 -I -c 'import json, sys; b = json.load(open(sys.argv[1]))["board"]; sys.exit(0 if b["project"]["paused"] and not any(m["running"] for m in b["members"]) else 1)' "$OUT/after/board.json" \
  || fail "the project is not paused, with no terminal running, after the upgrade"
for name in chief counsel; do
  cf history --of "$name" > "$OUT/after/history-$name-before-resume.txt" 2>&1 || fail "history of $name: $(head -2 "$OUT/after/history-$name-before-resume.txt")"
  grep -q "^$(said_by "$name"): .*KEPT" "$OUT/after/history-$name-before-resume.txt" || fail "$name's history does not tell its KEPT from before the upgrade"
done
pass "U4 opened on the old board ($KEPT_BESIDE): the messages and the project list the same byte for byte; every field the old board had the same, but what a running host says of its terminals; paused; each history tells its turn from before the upgrade"

# U5. Resumed: each in its own conversation.
cf project resume > /dev/null 2>&1 || fail "the project could not be resumed"
at_rest chief counsel
cf say chief "Which word did I give you to keep earlier? Start no task and write to no one. Reply with exactly that word, in capital letters, and nothing else." > /dev/null 2>&1 || fail "say to chief"
cf say counsel "Which word did I give you to keep earlier? Start no task and write to no one. Reply with exactly that word, in capital letters, and nothing else." > /dev/null 2>&1 || fail "say to counsel"
at_rest turn chief counsel
sleep 3
for pair in chief:AMBER counsel:COBALT; do
  name=${pair%%:*}; word=${pair#*:}
  cf history --of "$name" > "$OUT/after/history-$name.txt" 2>&1 || fail "history of $name: $(head -2 "$OUT/after/history-$name.txt")"
  grep -q "^$(said_by "$name"): .*$word" "$OUT/after/history-$name.txt" || fail "$name did not answer $word: $(grep "^$(said_by "$name"): " "$OUT/after/history-$name.txt" | tail -2 | tr '\n' ' ')"
  python3 -I -c 'import sys
text = open(sys.argv[1], encoding="utf-8").read()
kept, word = text.find(sys.argv[2] + ": KEPT"), text.find(sys.argv[2] + ": " + sys.argv[3])
sys.exit(0 if 0 <= kept < word else 1)' "$OUT/after/history-$name.txt" "$(said_by "$name")" "$word" || fail "$name's KEPT is not told before its $word"
done
pass "U5 resumed: the Chief answered AMBER and counsel COBALT, the words from before the upgrade, which the questions did not hold; each history tells KEPT then the word"
finish 0
