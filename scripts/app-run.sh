#!/bin/sh
# One complete run inside the built window, against real agents: a plain-folder project with one
# Lead and one standard worker made with the New project form; the Lead's question left waiting
# for you while the app quits and the host stops, still there when it opens again, and answered
# in the inbox; the work given by role and tier; a wrong file sent back from the feature's card;
# the correction checked; then closed, quit, stopped and opened once more with the history the
# same byte for byte, the Lead asked what it remembers, and the Lead switched from its card. The
# board has no human approval (the owner, 2026-12-02). Every team member acts without asking
# first, as its harness's adapter starts it: a harness's question in a terminal fails the run,
# but for Claude Code's own dialogs, closed with Esc, choosing nothing. A question to trust a
# folder is never answered: it would be saved.
#
# The window is a build with the test door (apps/desktop/src/test_door.rs), which no build the
# person runs has; each press is refused where a person could not make it
# (scripts/mac-app/page-helpers.js). Neither the pointer, the keyboard nor the screen is used.
#
#   scripts/app-run.sh [harness]          pi (the default), codex, claude, devin, muse, agy
#   WINDOWS_HOST=<ssh host> scripts/app-run.sh [harness]
#                                         the same, in the Windows window on that machine
#                                         (scripts/app-run-windows.sh)
#
#   MODEL=<words>   the model for both: the first in its harness's list whose name holds these
#                   words (pi: openai/gpt-5.6-luna; claude: haiku); else the list's default
#   EFFORT=<effort> the effort for both, one the model lists; else the model's own default
#   LIMIT=<s>       how long each wait may take (default 600)
#   BUILD=0         use what is already built
#   ROLE=<role>     the second team member's role (worker by default; researcher, …)
#   SCENARIO=tasks  after the team, the two-task scenario instead (scripts/app-run-tasks.sh):
#                   two tasks for one team member at once, a restart mid-work, each finished and
#                   accepted apart
#   BROWSER=1       with SCENARIO=tasks: the first task also reads a word from a page this run
#                   serves, with the browser tool of the person's own Playwright plugin
#   SCENARIO=slots  the team's slots instead (scripts/app-run-slots.sh): Suggest a team in the
#                   New project form, checked against cf4 team suggested and on the board; in
#                   Project settings a second role from the grid, a held slot refused, a backup
#                   added, changed and removed, a role removed and a member edited. No task is
#                   given: no model turn is spent
#   SCENARIO=backup after the team, a task moved to w1's backup (scripts/app-run-backup.sh): a
#                   task to w1's slot, done, sent back, and a question of w1's about it waiting;
#                   w1 given an argument of its own its harness does not know; the task moves to
#                   the backup with the note that sent it back; your answer goes there; you are
#                   told once
#   SCENARIO=team   a whole team instead (scripts/app-run-team.sh): a Chief on Claude Code, leads
#                   on Codex and Pi, team members on Muse Code and Claude Code, building a small
#                   package from one brief to the Chief, with a restart mid-work; run it with
#                   PROJECT_DIR=~/cf4-claude-check and the harness claude
#   SCENARIO=memory a Chief and a lead instead (scripts/app-run-memory.sh): a decision typed into
#                   each one's terminal, both switched to another harness (TO=codex), a restart,
#                   their old records moved aside (and put back); each new one finds its decision
#                   with cf4 history and tells you, and both histories say what is missing
#   SLASH=1         also type "/" alone in the Lead's terminal: the harness's own menu of slash
#                   commands must open; Esc closes it (SLASH_ONLY=1: only the team and that)
#   OWN_MODEL=<m>   also type the harness's own "/model <m>" into the Lead's terminal, take one turn
#                   on it, and check that a reopen keeps it (the harness may save it in its own
#                   settings: their times are noted)
#   OWN_MODEL_ONLY=1 with OWN_MODEL: only the team and that check, nothing between
#   PROJECT_DIR=<d> the project's folder: one you made for this, empty, and trusted once in the
#                   harness (Claude Code: ~/cf4-claude-check); emptied again at the end
#
# Each harness's adapter trusts the project's folder for the launch itself. Claude Code has no
# such flag: its project is a worktree of this repository, whose trust it takes, and the worktree
# is removed at the end. The harnesses' settings files: names and times only, before and after the
# run (settings-before.txt, settings-after.txt), and whether they changed, in the verdict.
#
# What it saw is kept in the run's folder (its path is printed first): verdict.txt, steps.log,
# messages and boards at each reopen, the Lead's last screen. It ends 0 only when every step passed.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
HARNESS=${1:-pi}
case "$HARNESS" in
  pi) MODEL=${MODEL:-openai/gpt-5.6-luna} ;;
  claude) MODEL=${MODEL:-haiku} ;;
  *) MODEL=${MODEL:-} ;;
esac
LIMIT=${LIMIT:-600}
RUN=$(mktemp -d /tmp/cf4-app-run.XXXXXX)
OUT=$RUN/out
mkdir -p "$OUT"
echo "run: $RUN"

# ---- The platform: what differs between this Mac and a Windows machine. --------------------
# PROJECT is the project's folder as the window and the host see it. scripts/app-run-windows.sh
# defines each of these again for a Windows machine.

# The harnesses' own settings files: names and change times only, nothing read.
settings_times() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
# Each JSON settings file's top-level keys, each with a hash of its value, written outside the
# run's records ($RUN, never $OUT) and removed once compared: what is said is which keys
# changed, never a value nor its hash. ~/.claude.json (Claude Code's own, this session's too)
# and Codex's config.toml are not read.
settings_keys() {
  for f in .claude/settings.json .pi/agent/settings.json .config/muse/settings.json .config/devin/config.json \
    .gemini/antigravity-cli/settings.json; do
    [ -f "$HOME/$f" ] || continue
    python3 -I -c 'import hashlib, json, sys
try:
    kept = json.load(open(sys.argv[1], encoding="utf-8"))
except Exception:
    sys.exit(0)
if isinstance(kept, dict):
    for key in sorted(kept):
        print(sys.argv[2], key, hashlib.sha256(json.dumps(kept[key], sort_keys=True).encode()).hexdigest())' \
      "$HOME/$f" "~/$f" 2> /dev/null || true
  done
}
# Makes the project's folder, with a README, and sets PROJECT.
make_project() {
  PROJECT=$RUN/project
  if [ -n "${PROJECT_DIR:-}" ]; then
    # A folder of the person's, for this alone: used only when it is empty, and left so.
    [ -d "$PROJECT_DIR" ] && [ -z "$(ls -A "$PROJECT_DIR")" ] || { echo "PROJECT_DIR must be an empty folder: $PROJECT_DIR" >&2; exit 2; }
    PROJECT=$(cd "$PROJECT_DIR" && pwd -P)
  elif [ "$HARNESS" = claude ]; then
    git -C "$ROOT" worktree add -q --detach "$PROJECT" HEAD
  else
    mkdir -p "$PROJECT"
  fi
  echo demo > "$PROJECT/README.md"
  settings_times > "$OUT/settings-before.txt"
  settings_keys > "$RUN/.settings-keys-before"
}
remove_project() {
  if [ -n "${PROJECT_DIR:-}" ]; then
    # What the team made there is kept with the run (not what a harness hid in a dot folder);
    # then what the run made in it is removed, and nothing of the folder itself.
    mkdir -p "$OUT/project-at-end"
    find "$PROJECT" -mindepth 1 -maxdepth 1 ! -name '.*' -exec cp -R {} "$OUT/project-at-end/" \; 2> /dev/null || true
    find "$PROJECT" -mindepth 1 -maxdepth 1 -exec rm -rf {} + 2> /dev/null || true
  elif [ "$HARNESS" = claude ]; then git -C "$ROOT" worktree remove --force "$PROJECT" 2> /dev/null || true; fi
  [ -f "$OUT/settings-after.txt" ] || settings_times > "$OUT/settings-after.txt" 2> /dev/null || true
}
build_all() {
  (cd "$ROOT" && cargo build -q)
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door cargo build -q --features pages-inside,test-door)
}
# Runs a piece of script in the window's page, and prints its value.
door() { python3 "$ROOT/scripts/mac-app/door.py" "$RUN/door.sock" "$1"; }
cf() { CF4_SOCKET="$RUN/home/host.sock" "$ROOT/target/debug/cf4" --project "$PROJECT" "$@"; }
# Opens the window on the run's home, and waits for its door.
open_window() {
  rm -f "$RUN/door.sock"
  CONSENSFLOW4_HOME="$RUN/home" CF4_HOST_BIN="$ROOT/target/debug/cf-host" CF4_TEST_DOOR="$RUN/door.sock" \
    "$ROOT/apps/desktop/target/test-door/debug/cf-desktop" >> "$RUN/app.log" 2>&1 &
  APP=$!
  n=0
  until [ -S "$RUN/door.sock" ]; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the window opened no door within 60 s"
    sleep 1
  done
}
quit_window() {
  if [ -n "$APP" ]; then kill "$APP" 2> /dev/null || true; wait "$APP" 2> /dev/null || true; fi
  APP=
}
# Asks the host to stop: what cf4 said, and its exit code.
stop_host() { CONSENSFLOW4_HOME="$RUN/home" "$ROOT/target/debug/cf4" host stop; }
# The run's own host: the cf-host process that holds the run's socket open (no command line
# read). Another host of this build may run on another home, the person's own among them.
host_pids() {
  for pid in $(pgrep -x cf-host 2> /dev/null); do
    lsof -a -p "$pid" -U -F n 2> /dev/null | grep -qxF "n$RUN/home/host.sock" && echo "$pid"
  done
  return 0
}
host_alive() { kill -0 "$1" 2> /dev/null; }
# A file of the project: written with printf's escapes, and read.
put_file() { printf "$2" > "$PROJECT/$1"; }
get_file() { cat "$PROJECT/$1"; }
# The machine's Python, run in the project's folder: with its arguments, or on a script of this run's.
PY=python3
py_in_project() { (cd "$PROJECT" && "$PY" "$@"); }
py_file_in_project() { (cd "$PROJECT" && "$PY" -I "$1"); }
APP=
HOST_ENDED=

if [ -n "${WINDOWS_HOST:-}" ]; then
  . "$ROOT/scripts/app-run-windows.sh"
fi
# ---------------------------------------------------------------------------------------------

# printf, not echo: sh's echo takes the \c of a Windows path as "say no more".
log() { printf '%s\n' "$*" >> "$OUT/steps.log"; }
# A question about the board, in Python: b is the board; T(id), M(name) and F() (the Lead's
# feature) find one thing on it; ready(name) is a member whose harness says it waits for input:
# idle when it starts, done when a turn has ended.
q() {
  cf --json board | python3 -c "import json,sys
b=json.load(sys.stdin)['board']
T=lambda i: next((t for t in b['tasks'] if t['id']==i), None)
M=lambda n: next((m for m in b['members'] if m['name']==n), None)
F=lambda: next((t for t in b['tasks'] if t['assignee']=='lead1'), None)
ready=lambda n: (M(n)['status'] or {}).get('state') in ('idle', 'done')
$1"
}
holds() { q "sys.exit(0 if ($1) else 1)" 2> /dev/null; }

stop_all() {
  [ -z "${PAGE_PID:-}" ] || kill "$PAGE_PID" 2> /dev/null || true
  [ -z "${WATCH_PID:-}" ] || kill "$WATCH_PID" 2> /dev/null || true
  quit_window
  stop_host > "$OUT/host-stop-at-end.txt" 2>&1 || true
}
# What a scenario changed outside the run's own folders, put back however the run ends: nothing
# here; a scenario that changes something says so in its own.
put_back() { :; }
finish() {
  code=$1
  FINISHED=1
  put_back
  stop_all
  remove_project
  settings_said
  mask_kept
  if [ "$code" = 0 ]; then echo "VERDICT: passed" | tee -a "$OUT/verdict.txt"; else echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"; fi
  echo "kept: $OUT"
  exit "$code"
}
# What a screen showed of the person's account (a harness's sign-in or banner shows its email):
# masked in everything the run kept, which may be saved as a proof.
mask_kept() {
  python3 -I -c 'import os, re, sys
for top, _, names in os.walk(sys.argv[1]):
    for name in names:
        path = os.path.join(top, name)
        try:
            text = open(path, encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue
        masked = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
        if masked != text:
            open(path, "w", encoding="utf-8").write(masked)' "$OUT" 2> /dev/null || true
}
# Whether the harnesses' settings files kept their times, said in the verdict.
settings_said() {
  if [ -f "$OUT/settings-before.txt" ] && [ -f "$OUT/settings-after.txt" ]; then
    changed=$(diff "$OUT/settings-before.txt" "$OUT/settings-after.txt" | sed -n 's/^> //p' | tr '\n' ';')
    printf 'NOTE  harness settings files: %s\n' "${changed:-each kept its time}" | tee -a "$OUT/verdict.txt"
  fi
  if [ -f "$RUN/.settings-keys-before" ]; then
    settings_keys > "$RUN/.settings-keys-after"
    keys=$(python3 -I -c 'import sys
def read(path):
    kept = {}
    for line in open(path, encoding="utf-8"):
        file, key, hashed = line.rstrip("\n").split(" ", 2)
        kept[(file, key)] = hashed
    return kept
before, after = read(sys.argv[1]), read(sys.argv[2])
said = {}
for at in sorted(set(before) | set(after)):
    if before.get(at) != after.get(at):
        how = "added" if at not in before else "removed" if at not in after else "changed"
        said.setdefault(at[0], []).append(f"{at[1]} {how}")
print("; ".join(f"{file}: {(chr(44) + " ").join(keys)}" for file, keys in said.items()))' "$RUN/.settings-keys-before" "$RUN/.settings-keys-after" 2> /dev/null)
    rm -f "$RUN/.settings-keys-before" "$RUN/.settings-keys-after"
    printf 'NOTE  harness settings keys: %s\n' "${keys:-none changed}" | tee -a "$OUT/verdict.txt"
  fi
}
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
fail() { printf 'FAIL  %s\n' "$*" | tee -a "$OUT/verdict.txt"; finish 1; }
FINISHED=
# A step that stops the run without its own verdict (a command failing under set -e) still says so.
on_exit() {
  code=$?
  if [ -z "$FINISHED" ]; then
    put_back
    stop_all
    remove_project
    settings_said
    mask_kept
    echo "FAIL  the run stopped at a step that did not finish (exit $code); see $OUT/steps.log and $RUN/app.log" | tee -a "$OUT/verdict.txt"
    echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"
  fi
}
trap on_exit EXIT
trap 'exit 130' INT TERM

# A team member that waits for the person in its terminal: none should, as every one is started
# without asking. Its strip in For you is checked, and it fails the run, but for Claude Code's
# own dialog ("dialog open": news of a setting it changed), closed with Esc, choosing nothing: its
# terminal shown, a worker's opened for typing (it is read only until then) and closed again. A
# question to trust a folder fails the run (answered, it would be saved). The same dialog back
# three times fails the run.
PROMPTS=0
LAST_PROMPT=
SAME_PROMPT=0
answer_prompts() {
  # A harness that wants the person's sign-in: the run stops there, with nothing typed to it.
  signing=$(q "print(' '.join(m['name'] for m in b['members'] if m['running'] and 'sign in' in (((m['status'] or {}).get('msg') or '') + ' ' + (m['held'] or '')).lower().replace('-', ' ')))")
  if [ "$HARNESS" = agy ]; then
    for name in $(q "print(' '.join(m['name'] for m in b['members'] if m['running']))"); do
      cf screen "$name" 2> /dev/null | grep -qi 'sign in\|sign-in\|signin' && signing="$signing $name"
    done
  fi
  if [ -n "$(printf '%s' "$signing" | tr -d ' ')" ]; then
    # agy asks to sign in for a moment as it starts, before it reports idle: only a sign-in that
    # still stands 20 s later is one that needs you.
    for name in $signing; do cf screen "$name" > "$OUT/sign-in-seen-$name.txt" 2>&1 || true; done
    log "a sign-in seen on $signing: looked at again in 20 s"
    sleep 20
    still=""
    for name in $signing; do
      if q "sys.exit(0 if 'sign in' in (((M('$name')['status'] or {}).get('msg') or '') + ' ' + (M('$name')['held'] or '')).lower().replace('-', ' ') else 1)" 2> /dev/null \
        || { [ "$HARNESS" = agy ] && cf screen "$name" 2> /dev/null | grep -qi 'sign in\|sign-in\|signin'; }; then
        still="$still $name"
      fi
    done
    if [ -n "$(printf '%s' "$still" | tr -d ' ')" ]; then
      for name in $still; do cf screen "$name" > "$OUT/sign-in-$name.txt" 2>&1 || true; done
      fail "$still needs your sign-in: stopped, nothing typed (sign-in-*.txt)"
    fi
    log "the sign-in on $signing was gone 20 s later: it was the harness starting"
  fi
  blocked=$(q "print(' '.join(m['name'] for m in b['members'] if m['running'] and (m['status'] or {}).get('state')=='blocked'))")
  for name in $blocked; do
    msg=$(q "print((M('$name')['status'] or {}).get('msg') or '')")
    kind=$(q "print((M('$name')['status'] or {}).get('kind') or '')")
    case "$msg" in *[Tt]rust*) fail "$name asks to trust a folder ($msg): not answered, it would be saved" ;; esac
    # The window shows the strip at its next look at the board; a harness may also report
    # blocked for a moment as it starts (agy does, after a reopen) and go on by itself.
    shown=""; n=0
    while [ "$n" -lt 20 ]; do
      strips=$(door "return window.__t.text('.foryou .strip[data-kind=terminal] .strip-title')")
      case "$strips" in *"@$name waits for you in its terminal"*|*"Chief of Staff waits"*) shown=yes; break ;; esac
      q "sys.exit(0 if (M('$name')['status'] or {}).get('state')=='blocked' else 1)" 2> /dev/null || break
      n=$((n + 1)); sleep 1
    done
    if [ -z "$shown" ]; then
      cf screen "$name" > "$OUT/blocked-$name.txt" 2>&1 || true
      if q "sys.exit(0 if (M('$name')['status'] or {}).get('state')=='blocked' else 1)" 2> /dev/null; then
        fail "$name waits in its terminal ($msg), and For you has no strip for it after 20 s: $strips (blocked-$name.txt)"
      fi
      log "$name reported blocked for a moment ($msg) and went on by itself (blocked-$name.txt)"
      continue
    fi
    PROMPTS=$((PROMPTS + 1))
    cf screen "$name" > "$OUT/prompt-$PROMPTS-$name.txt" 2>&1 || true
    # The same question back, by what its screen shows (the words a harness reports may be the
    # same for each of its calls: Devin's "Running command").
    seen=$(grep -v '^[[:space:]]*$' "$OUT/prompt-$PROMPTS-$name.txt" | tail -12 | cksum)
    if [ "$name: $seen" = "$LAST_PROMPT" ]; then SAME_PROMPT=$((SAME_PROMPT + 1)); else SAME_PROMPT=0; fi
    LAST_PROMPT="$name: $seen"
    [ "$SAME_PROMPT" -lt 3 ] || fail "$name asks the same again after it was answered three times: $msg (prompt-$PROMPTS-$name.txt)"
    log "harness prompt $PROMPTS, $name ($kind): $msg; For you: $strips"
    door "window.__t.btnWhere('Show terminal', '.foryou .strip[data-kind=terminal]', '@$name'); return 1" > /dev/null || fail "no Show terminal for $name"
    sleep 1
    opened=$(door "const card = document.querySelector('article[data-member=\"$name\"]'); const sw = card && [...card.querySelectorAll('button[role=switch]')].find((b) => b.textContent.trim() === 'Read only'); if (sw) { window.__t.btnWhere('Read only', 'article[data-member=\"$name\"]', '@$name'); return 'opened'; } return 'open'")
    case "$HARNESS:$kind:$msg" in
      # Claude Code's own news of a setting it changed: closed, nothing chosen.
      "claude:"*":dialog open") key=$(printf '\033'); what="Esc (closed, nothing chosen)" ;;
      *) fail "$name waits in its terminal ($kind): $msg; started without asking, no team member should (prompt-$PROMPTS-$name.txt)" ;;
    esac
    door "return window.__t.type('$name', $(printf '%s' "$key" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'))" > /dev/null || fail "$name's terminal could not be typed in"
    log "answered it in $name's terminal: $what"
    if [ "$opened" = '"opened"' ]; then
      door "window.__t.btnWhere('Typing: on', 'article[data-member=\"$name\"]', '@$name'); return 1" > /dev/null || true
    fi
    sleep 3
  done
}

# Waits up to $1 seconds for the board to hold $3; fails with $2 when it does not. A harness's
# prompt on the way is answered.
wait_for() {
  n=0
  while [ "$n" -lt "$1" ]; do
    if holds "$3"; then return 0; fi
    answer_prompts
    sleep 2
    n=$((n + 2))
  done
  fail "$2: not within $1 s"
}

# The window opened, and the helpers in its page.
window_up() {
  open_window
  sleep 3
  door "$(cat "$ROOT/scripts/mac-app/page-helpers.js")" > /dev/null || fail "the helpers did not load in the page"
}
# The host stopped, and seen to be: the board no longer answers (cf4 says no host runs), and the
# host's own process has ended. It ends every terminal first, which takes longer on Windows. What
# cf4 host stop said is kept (host-stop-<n>.txt); HOST_ENDED says what was seen, for the verdict.
STOPS=0
host_down() {
  STOPS=$((STOPS + 1))
  pids=$(host_pids | tr '\n' ' ' | sed 's/ *$//')
  log "stop $STOPS: the host's process before it: ${pids:-none found}"
  if stop_host > "$OUT/host-stop-$STOPS.txt" 2>&1; then code=0; else code=$?; fi
  log "stop $STOPS: cf4 host stop exited $code: $(tr '\n' ' ' < "$OUT/host-stop-$STOPS.txt")"
  n=0
  while :; do
    if cf project list > "$OUT/after-stop-$STOPS.txt" 2>&1; then said=0; else said=$?; fi
    [ "$said" = 0 ] || break
    n=$((n + 1))
    [ "$n" -le 30 ] || fail "the board still answers 30 s after the host was asked to stop (host-stop-$STOPS.txt)"
    sleep 1
  done
  grep -q "no ConsensFlow host is running" "$OUT/after-stop-$STOPS.txt" \
    || fail "after the stop, cf4 project list exited $said, not for want of a host: $(head -3 "$OUT/after-stop-$STOPS.txt")"
  log "stop $STOPS: the board stopped answering within $n s (cf4 project list exited $said: $(head -1 "$OUT/after-stop-$STOPS.txt"))"
  HOST_ENDED="host process ${pids:-not found}"
  for pid in $pids; do
    m=0
    while host_alive "$pid"; do
      m=$((m + 1))
      [ "$m" -le 30 ] || fail "the host's process $pid still runs 30 s after the board stopped answering"
      sleep 1
    done
    log "stop $STOPS: the host's process $pid has ended (looked $m more s after the board went quiet)"
  done
  [ -z "$pids" ] || HOST_ENDED="host process $pids ended"
}
# Waits until the Lead's feature is finished; a question to the person on the way, or a finish
# with the wrong file, fails at once.
until_finished() {
  n=0
  while [ "$n" -lt "$LIMIT" ]; do
    state=$(q "f=F(); print((f['state'] if f else 'none') + ' ' + str(b['unreadForYou']))")
    set -- $state
    if [ "$1" = finished ]; then
      get_file hello.txt > "$OUT/hello.txt" 2> /dev/null || true
      python3 -c "import sys; sys.exit(0 if open(sys.argv[1], 'rb').read() in (b'hi', b'hi\n', b'hi\r\n') else 1)" "$OUT/hello.txt" \
        || fail "the feature was finished with hello.txt holding $(od -c "$OUT/hello.txt" | head -1)"
      return 0
    fi
    if [ "$2" -gt 0 ]; then fail "an unexpected question came to you: $(cf inbox 2>&1 | head -3)"; fi
    answer_prompts
    sleep 2
    n=$((n + 2))
  done
  fail "the feature was not finished within $LIMIT s"
}

if [ "${BUILD:-1}" != 0 ]; then build_all; fi
make_project
EFFORT=${EFFORT:-}
ROLE=${ROLE:-worker}

# The whole team instead: a scenario of its own from its own team, which ends the run.
if [ "${SCENARIO:-}" = team ]; then
  . "$ROOT/scripts/app-run-team.sh"
fi
# What you said to a Chief and a lead, kept by the board: its own team too, and it ends the run.
if [ "${SCENARIO:-}" = memory ]; then
  . "$ROOT/scripts/app-run-memory.sh"
fi

# 1. The team, from the New project form.
window_up
door "window.__t.btn('New project'); return 1" > /dev/null || fail "no New project"
door "const t = window.__t; t.set('input[name=directory]', $(printf '%s' "$PROJECT" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))')); t.check('input[aria-label=\"This project has a Chief\"]', false); t.btn('Add a lead', 'dialog'); t.btn('Add a worker', 'dialog'); return 1" > /dev/null \
  || fail "the form could not be filled"
sleep 0.5
door "const t = window.__t; t.set('select[aria-label=\"Harness for lead 1\"]', '$HARNESS'); t.set('select[aria-label=\"Role of worker 1\"]', '$ROLE'); t.set('select[aria-label=\"Tier of worker 1\"]', 'standard'); t.set('select[aria-label=\"Harness for worker 1\"]', '$HARNESS'); return 1" > /dev/null \
  || fail "the harnesses could not be chosen"
# Each member's model, from the list the harness gave the form as it opened: no arguments.
n=0
until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for lead 1\"]'); return s && s.value !== '' && document.querySelector('select[aria-label=\"Model for worker 1\"]').value !== ''")" = true ]; do
  n=$((n + 1))
  if [ "$n" -gt 90 ]; then
    fail "no model to pick for $HARNESS within 90 s: $(door "return window.__t.text('dialog .model-read')")"
  fi
  sleep 1
done
PICKED=$(door "const t = window.__t; const listed = [...document.querySelector('select[aria-label=\"Model for lead 1\"]').options].map((o) => o.value).filter((v) => v !== ''); const want = '$MODEL'; const model = want === '' ? null : listed.find((v) => v.includes(want)); if (want !== '' && !model) throw new Error('$HARNESS lists no model with ' + want + ': ' + listed.join(', ')); for (const who of ['lead 1', 'worker 1']) { if (model) t.set('select[aria-label=\"Model for ' + who + '\"]', model); if ('$EFFORT') t.set('select[aria-label=\"Effort for ' + who + '\"]', '$EFFORT'); } return document.querySelector('select[aria-label=\"Model for lead 1\"]').value + ' at ' + (document.querySelector('select[aria-label=\"Effort for lead 1\"]').value || 'its own effort') + ' (' + listed.length + ' listed)'") \
  || fail "the model could not be picked: $PICKED"
log "picked from $HARNESS's list: $PICKED"
if [ "${SCENARIO:-}" = slots ]; then
  . "$ROOT/scripts/app-run-slots.sh"
  slots_suggested_in_the_form
fi
door "window.__t.btn('Start project', 'dialog'); return 1" > /dev/null || fail "Start project was not pressed"
wait_for 60 "lead1 to start with the project" "M('lead1') and M('lead1')['running'] and not any(m['role']=='chief' for m in b['members'])"
holds "M('w1')['role']=='$ROLE' and M('w1')['tier']=='standard'" || fail "w1 is not a standard $ROLE"
holds "M('lead1')['args']==[] and M('w1')['args']==[]" || fail "a member was given arguments"
pass "1 team: one Lead ($HARNESS) and one standard $ROLE from the New project form, no Chief; model picked from $HARNESS's list: $PICKED; no arguments"
# What lead1 runs on, as the board has it: a reopen leaves it so, with no "picked in its
# terminal" (nobody typed a /model here).
RUNS1=$(q "print((M('lead1')['modelName'] or M('lead1')['model'] or '') + ' ' + (M('lead1')['effort'] or ''))")

# The harness's own slash commands, in the Lead's terminal: "/" alone opens its menu of them;
# Esc closes it. No turn is taken, and nothing is chosen.
if [ -n "${SLASH:-}" ]; then
  wait_for 120 "lead1 to be at rest before /" "ready('lead1')"
  cf screen lead1 > "$OUT/lead1-screen-before-slash.txt" 2>&1 || true
  door "return window.__t.type('lead1', '/')" > /dev/null || fail "/ could not be typed in lead1's terminal"
  sleep 3
  cf screen lead1 > "$OUT/lead1-screen-slash.txt" 2>&1 || true
  door "return window.__t.type('lead1', '\u001b')" > /dev/null || fail "Esc could not be typed"
  sleep 1
  # Where Esc closed the menu and left the "/" in the input (Pi does), it is taken back.
  LONE_SLASH='^[^/[:alnum:]]*/ *$'
  if cf screen lead1 2> /dev/null | grep -qE "$LONE_SLASH"; then
    door "return window.__t.type('lead1', '\u007f')" > /dev/null
    sleep 1
  fi
  cf screen lead1 > "$OUT/lead1-screen-after-slash.txt" 2>&1 || true
  ! grep -qE "$LONE_SLASH" "$OUT/lead1-screen-after-slash.txt" || fail "a / stayed in lead1's input after the menu was closed (lead1-screen-after-slash.txt)"
  # Only what "/" brought: a word of the screen from before (the folder's path) is no command.
  words_of() { grep -oE '(^|[[:space:]])/[a-z][a-z-]+' "$1" | tr -d ' \t' | sort -u; }
  SEEN=$(words_of "$OUT/lead1-screen-slash.txt" | comm -23 - "$(words_of "$OUT/lead1-screen-before-slash.txt" > "$OUT/.before-words"; echo "$OUT/.before-words")" | head -8 | tr '\n' ' ')
  rm -f "$OUT/.before-words"
  # A menu that lists its commands without the "/" (Pi's): a new line's first word, then its
  # description after two spaces or more.
  if [ "$(printf '%s' "$SEEN" | wc -w)" -lt 3 ]; then
    SEEN=$(grep -vxF -f "$OUT/lead1-screen-before-slash.txt" "$OUT/lead1-screen-slash.txt" \
      | sed -nE 's/^[[:space:]→>›❯*]*([a-z][a-z-]+)[[:space:]]{2,}[^[:space:]].*/\/\1/p' | head -8 | tr '\n' ' ')
  fi
  [ "$(printf '%s' "$SEEN" | wc -w)" -ge 3 ] || fail "typing / showed no menu of $HARNESS's own commands (lead1-screen-slash.txt)"
  holds "ready('lead1')" || fail "lead1 is not at rest after the menu was closed: a turn began (lead1-screen-after-slash.txt)"
  pass "slash: / in lead1's terminal opened $HARNESS's own menu of commands ($SEEN); Esc closed it, no turn taken"
  [ -z "${SLASH_ONLY:-}" ] || finish 0
fi

if [ "${SCENARIO:-}" = tasks ]; then
  . "$ROOT/scripts/app-run-tasks.sh"
fi
if [ "${SCENARIO:-}" = backup ]; then
  . "$ROOT/scripts/app-run-backup.sh"
fi
if [ "${SCENARIO:-}" = slots ]; then
  slots_on_the_board
fi

if [ -z "${OWN_MODEL_ONLY:-}" ]; then
# 2. The brief, typed into the Lead's terminal; the Lead asks first.
wait_for 120 "lead1 to be idle before it is typed to" "ready('lead1')"
door "return window.__t.type('lead1', 'Please get a file named hello.txt added to this project, holding a single word. Before anything else, ask me which word with cf4 ask, and wait for my answer. Then put the feature on the board, give the writing of the file to a standard worker by its tier (not by name), read the file yourself when it reports, and finish the feature. Any later change to the file also goes to a standard worker by tier.')" > /dev/null || fail "lead1's terminal could not be typed in"
sleep 1
door "return window.__t.type('lead1', '\r')" > /dev/null
wait_for "$LIMIT" "lead1's question" "b['unreadForYou']>0"
cf messages --all | grep -q "^m-1 · question from lead1 to you" || fail "the first message is not lead1's question to you"
pass "2 brief typed; lead1 asked you first: $(cf messages --all | sed -n 2p)"

# 3. The app quit and the host stopped while the question waits for you; opened again, it waits
# still, in For you.
cf messages --all > "$OUT/messages-pending.txt"
quit_window
host_down
window_up
cf messages --all > "$OUT/messages-pending-after.txt"
cmp -s "$OUT/messages-pending.txt" "$OUT/messages-pending-after.txt" || fail "the messages changed across the host's restart"
holds "b['unreadForYou']==1" || fail "the question does not wait for you after the restart"
STRIP=$(door "return window.__t.text('.foryou .strip[data-kind=question] .strip-title')")
[ "$(door "return window.__t.text('.foryou .strip[data-kind=question]').length")" = 1 ] || fail "the reopened window does not show the waiting question"
log "the reopened window's For you: $STRIP"
pass "3 pending work intact: app quit and host stopped with lead1's question waiting ($HOST_ENDED); opened again, it still waits, shown in For you: $STRIP"
if [ "$(door "return document.querySelectorAll('.paused').length")" != 0 ]; then
  door "window.__t.btn('Resume'); return 1" > /dev/null || fail "Resume was not pressed"
  log "pressed Resume after the restart"
fi
wait_for 120 "lead1 to come back ready" "M('lead1')['running'] and ready('lead1')"

# 4. The answer, in the inbox.
door "window.__t.btn('Read it'); return 1" > /dev/null
sleep 1.5
door "window.__t.set('input[aria-label^=\"Your answer to\"]', 'hi'); window.__t.btn('Answer', 'dialog'); return 1" > /dev/null || fail "the answer could not be given"
sleep 1
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
cf messages --all | grep -q "^m-2 · answer from you to lead1" || fail "no answer from you to lead1"
pass "4 question answered in the inbox after the restart"

# 5. The work, given by role and tier; the worker starts.
wait_for "$LIMIT" "lead1 to give the work out" "any(t['assignee']=='w1' for t in b['tasks'])"
ROUTED=$(q "print('yes' if any(t['routed'] and t['routed']['role']=='worker' and t['routed']['tier']=='standard' for t in b['tasks']) else 'no')")
wait_for 60 "w1 to start" "M('w1')['running']"
pass "5 assign: lead1 gave the writing to w1, by role and tier: $ROUTED; w1 started"

# 6. The feature finished, with the right file.
until_finished
FEATURE=$(q "print(F()['id'])")
[ "$(cf messages --all | grep -c "^m-[0-9]* · result from lead1 to you · $FEATURE")" = 1 ] || fail "not one result from lead1 to you"
door "window.__t.btn('Read it'); return 1" > /dev/null
sleep 1.5
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
pass "6 $FEATURE finished by lead1 with hello.txt holding hi; its one result read in the inbox"

# 7. A wrong file, sent back from the feature's card.
put_file hello.txt 'hi!\n'
door "window.__t.card('$FEATURE'); return 1" > /dev/null || fail "$FEATURE's card could not be opened"
sleep 1
door "window.__t.set('textarea[aria-label=\"The defect, and how to see it\"]', 'hello.txt holds hi! (with an exclamation mark): it must hold exactly hi.'); window.__t.btn('Send it back', '.drawer'); return 1" > /dev/null \
  || fail "the defect could not be sent back"
sleep 1
door "window.__t.btn('Close', '.drawer'); return 1" > /dev/null || true
wait_for 10 "$FEATURE to be reopened" "F()['state']=='reopened'"
pass "7 wrong file sent back from $FEATURE's card; $FEATURE reopened"

# 8. The correction, finished and checked.
until_finished
door "window.__t.btn('Read it'); return 1" > /dev/null
sleep 1.5
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
door "window.__t.card('$FEATURE'); return 1" > /dev/null
sleep 1
door "window.__t.set('textarea[aria-label=\"What you verified yourself, and how\"]', 'I read hello.txt after the fix: it holds exactly hi.'); window.__t.btn('Record the check', '.drawer'); return 1" > /dev/null \
  || fail "the check could not be recorded"
sleep 1.5
door "return window.__t.text('.drawer-meta')[0]" | grep -q "Checked by you" || fail "the drawer does not say Checked by you"
door "window.__t.btn('Close', '.drawer'); return 1" > /dev/null || true
holds "F()['state']=='checked'" || fail "$FEATURE is not checked"
pass "8 correction finished by lead1 and checked by you from its card"

# 9. Closed, quit, host stopped, opened again and resumed: the history is the same.
cf board > "$OUT/board-before.txt"
cf messages --all > "$OUT/messages-before.txt"
door "window.__t.btn('Close', '.command-bar'); return 1" > /dev/null || fail "Close was not pressed"
wait_for 30 "the project to pause" "b['project']['paused']"
quit_window
host_down
window_up
door "window.__t.btn('Resume'); return 1" > /dev/null || fail "Resume was not pressed"
wait_for 120 "lead1 to come back ready" "M('lead1')['running'] and ready('lead1')"
cf board > "$OUT/board-after.txt"
cf messages --all > "$OUT/messages-after.txt"
cmp -s "$OUT/messages-before.txt" "$OUT/messages-after.txt" || fail "the messages changed across the reopen"
holds "F()['state']=='checked'" || fail "$FEATURE is not checked after the reopen"
RUNS11=$(q "print((M('lead1')['modelName'] or M('lead1')['model'] or '') + ' ' + (M('lead1')['effort'] or ''))")
[ "$RUNS11" = "$RUNS1" ] || fail "lead1 runs on $RUNS11 after the reopens, not $RUNS1 as it was given"
holds "'picked in its terminal' not in (M('lead1')['note'] or '')" || fail "lead1 is said to run on a model picked in its terminal: $(q "print(M('lead1')['note'])")"
pass "9 reopened with history intact ($HOST_ENDED): $(grep -c '^m-' "$OUT/messages-after.txt") messages the same byte for byte; $FEATURE still checked; lead1 still on $RUNS1"

# 10. What the Lead remembers.
door "return window.__t.type('lead1', 'Without using any tool: which word did I choose for hello.txt, and what defect did I send back? Answer in one short line.')" > /dev/null
sleep 1
door "return window.__t.type('lead1', '\r')" > /dev/null
# Started on it: at work, or already done (a quick model answers between two looks).
wait_for 60 "lead1 to start answering" "(M('lead1')['status'] or {}).get('state') in ('working', 'done')"
wait_for 180 "lead1 to answer" "ready('lead1')"
cf screen lead1 > "$OUT/lead1-screen.txt" 2>&1 || true
# Only what follows the question counts: the defect is on the screen already, from earlier turns.
python3 - "$OUT/lead1-screen.txt" > "$OUT/lead1-answer.txt" << 'EOF'
import re, sys
# The screen as one line: the question wraps over lines as the terminal is wide.
screen = re.sub(r"\s+", " ", open(sys.argv[1], encoding="utf-8", errors="replace").read())
end = "Answer in one short line."
at = screen.rfind(end)
# Only what follows the question is the answer; with no question seen, there is none.
print(screen[at + len(end):].strip() if at >= 0 else "")
EOF
grep -q -w 'hi' "$OUT/lead1-answer.txt" && grep -q -i 'hi!\|exclamation' "$OUT/lead1-answer.txt" \
  || fail "lead1's answer does not name the word and the defect: $(cut -c1-200 "$OUT/lead1-answer.txt")"
pass "10 lead1 remembers the word and the defect after the reopen: $(cut -c1-120 "$OUT/lead1-answer.txt")"

if [ "$PROMPTS" -gt 0 ]; then
  pass "11 no team member waited on its harness's question; $PROMPTS dialog(s) of Claude Code's own closed with Esc, nothing chosen (steps.log)"
else
  pass "11 no team member waited on its harness's question: each was started without asking"
fi
fi

# The person's own /model in the Lead's terminal, kept across a reopen.
if [ -n "${OWN_MODEL:-}" ]; then
  wait_for 120 "lead1 to be at rest before /model" "ready('lead1')"
  door "return window.__t.type('lead1', '/model $OWN_MODEL')" > /dev/null || fail "/model could not be typed"
  sleep 1
  door "return window.__t.type('lead1', '\r')" > /dev/null
  sleep 5
  answer_prompts
  cf screen lead1 > "$OUT/lead1-screen-after-model.txt" 2>&1 || true
  said=$(door "return window.__t.type('lead1', 'Reply with only the word OK.')" 2>&1) || log "own /model: the line was not typed: $said"
  sleep 1
  said=$(door "return window.__t.type('lead1', '\r')" 2>&1) || log "own /model: Enter was not typed: $said"
  log "own /model: typed the line and Enter; lead1 is $(q "print((M('lead1')['status'] or {}).get('state'))")"
  # A new turn, seen to begin: the record names the model only from that turn on.
  n=0
  # A quick turn may begin and end between two looks: the line on its screen with the turn done
  # says it too.
  until holds "(M('lead1')['status'] or {}).get('state')=='working'" \
    || { holds "(M('lead1')['status'] or {}).get('state')=='done'" && cf screen lead1 2> /dev/null | grep -q 'Reply with only the word OK'; }; do
    n=$((n + 1))
    if [ "$n" = 15 ]; then door "return window.__t.type('lead1', '\r')" > /dev/null; log "own /model: Enter pressed again, no turn had begun"; fi
    if [ "$n" -ge 60 ]; then cf screen lead1 > "$OUT/lead1-screen-own-model.txt" 2>&1 || true; fail "no turn began on lead1's own model (lead1-screen-own-model.txt)"; fi
    sleep 1
  done
  wait_for 180 "lead1's turn on its own model to end" "ready('lead1')"
  cf screen lead1 > "$OUT/lead1-screen-own-model.txt" 2>&1 || true
  BEFORE_OWN=$(q "print((M('lead1')['modelName'] or M('lead1')['model'] or '') + ' ' + (M('lead1')['effort'] or ''))")
  cf team stop lead1 > /dev/null
  cf team start lead1 > /dev/null
  wait_for 120 "lead1 to be started again" "M('lead1')['running'] and ready('lead1')"
  AFTER_OWN=$(q "print((M('lead1')['modelName'] or M('lead1')['model'] or '') + ' ' + (M('lead1')['effort'] or ''))")
  NOTE_OWN=$(q "print(M('lead1')['note'] or '')")
  log "own /model: before the reopen $BEFORE_OWN; after it $AFTER_OWN; note: $NOTE_OWN"
  case "$AFTER_OWN" in "$OWN_MODEL"*) ;; *) fail "the reopen did not keep the /model typed in lead1's terminal: $AFTER_OWN (was $BEFORE_OWN; note: $NOTE_OWN)" ;; esac
  case "$NOTE_OWN" in *"picked in its terminal"*) ;; *) fail "lead1's line does not say its model was picked in its terminal: $NOTE_OWN" ;; esac
  pass "own /model: /model $OWN_MODEL typed in lead1's terminal, one turn on it; stopped and started, lead1 runs on $AFTER_OWN: $NOTE_OWN"
fi

if [ -n "${OWN_MODEL_ONLY:-}" ]; then finish 0; fi

# 12. Switch: opened from Project settings and closed there, alone (as Esc closes it); then
# from the Lead's card, to its own model at another effort, or, where the model lists no other
# (agy's models carry their effort in their names), to another model of its list: a new
# conversation, handed over.
door "window.__t.btn('Project settings'); return 1" > /dev/null || fail "no Project settings"
door "window.__t.btnWhere('Change', 'table.staff tr', '@lead1'); return 1" > /dev/null || fail "no Change for lead1"
door "window.__t.btn('Switch', 'dialog'); return 1" > /dev/null || fail "no Switch in lead1's form"
sleep 0.5
[ "$(door "return document.querySelector('#switch-title') !== null && document.querySelector('select[aria-label=\"Harness for lead1\"]').disabled")" = true ] \
  || fail "the Switch did not open over lead1's form, or its harness can be changed there"
door "document.querySelector('#switch-title').closest('dialog').close(); return 1" > /dev/null
sleep 0.5
[ "$(door "return document.querySelector('#switch-title') === null && document.querySelector('#project-settings-title') !== null")" = true ] \
  || fail "closing the Switch did not leave Project settings open"
door "window.__t.btn('Close', 'dialog'); return 1" > /dev/null
WAS=$(q "print((M('lead1')['modelName'] or M('lead1')['model'] or '') + ' ' + (M('lead1')['effort'] or ''))")
door "window.__t.btnWhere('Switch', 'article.terminal-card[data-member=\"lead1\"]', ''); return 1" > /dev/null || fail "no Switch on lead1's card"
sleep 0.5
door "window.__t.set('select[aria-label=\"Harness for the switch of lead1\"]', '$HARNESS'); return 1" > /dev/null
n=0
until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for the switch of lead1\"]'); return s !== null && s.value !== ''")" = true ]; do
  n=$((n + 1)); [ "$n" -le 90 ] || fail "no model to switch lead1 to within 90 s"; sleep 1
done
TO=$(door "const t = window.__t; const M = 'select[aria-label=\"Model for the switch of lead1\"]', E = 'select[aria-label=\"Effort for the switch of lead1\"]'; const [model, effort] = '$WAS'.split(' '); t.set(M, model); const e = document.querySelector(E); const other = e ? [...e.options].map((o) => o.value).find((v) => v !== '' && v !== effort) : undefined; if (other) { t.set(E, other); return model + ' ' + other; } const otherModel = [...document.querySelector(M).options].map((o) => o.value).find((v) => v !== '' && v !== model); if (!otherModel) throw new Error(model + ' lists no other effort, and no other model is listed'); t.set(M, otherModel); const e2 = document.querySelector(E); return otherModel + ' ' + (e2 && e2.value ? e2.value : '')") \
  || fail "nothing else to switch lead1 to: $TO"
# The door answers with JSON: a string comes quoted.
TO=$(printf '%s' "$TO" | tr -d '"')
door "window.__t.btn('Switch', 'dialog'); return 1" > /dev/null || fail "the Switch was not sent"
log "switched lead1 from $WAS to $TO"
wait_for 120 "lead1 to be switched to $TO" "(M('lead1')['modelName'] or M('lead1')['model']) + ' ' + (M('lead1')['effort'] or '') == '$TO' and not M('lead1')['switchingTo']"
wait_for 240 "lead1 to take the hand-over" "M('lead1')['running'] and M('lead1')['unread']==0 and ready('lead1')"
cf history --of lead1 > "$OUT/history.txt" 2>&1 || fail "no history: $(head -2 "$OUT/history.txt")"
grep -q "^── lead1 on $HARNESS" "$OUT/history.txt" || fail "the history has no earlier conversation: $(head -5 "$OUT/history.txt")"
pass "12 Switch: closed alone inside Project settings; sent from lead1's card, $WAS to $TO; the new conversation took the hand-over; cf4 history tells the earlier one"
cf messages --all > "$OUT/messages.txt"
finish 0
