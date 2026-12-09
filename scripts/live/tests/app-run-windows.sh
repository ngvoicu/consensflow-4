#!/bin/sh
# Tests of scripts/live/app-run-windows.sh, the Windows layer of scripts/live/app-run.sh: what a command run
# on the Windows machine said reaches the run whole, and its exit code with it. The run judges the
# host stopped by `cf4 project list` failing; through a layer that lost the exit code, a host that
# was gone still seemed to answer (2026-12-02: 2 on the machine, 0 through the layer).
#
#   scripts/live/tests/app-run-windows.sh                  a stand-in for ssh: no machine needed
#   WINDOWS_HOST=zeewin2 scripts/live/tests/app-run-windows.sh
#                                                     and on that machine, with no host running
#
# Exits 1 when any check fails.
set -u

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
SCRATCH=$(mktemp -d /tmp/cf4-app-run-windows-test.XXXXXX)
trap 'rm -rf "$SCRATCH"' EXIT
FAILED=0
ok() { printf 'ok    %s\n' "$1"; }
not_ok() { printf 'FAIL  %s\n' "$1"; FAILED=1; }
# Checks that the last command exited $1 and printed $2 (a fixed string), for the check named $3.
expect() {
  if [ "$CODE" = "$1" ] && printf '%s' "$SAID" | grep -qF -- "$2"; then ok "$3"; else not_ok "$3: exit $CODE, said: $SAID"; fi
}

# The layer, loaded as scripts/live/app-run.sh loads it: its functions, on a run's folder of its own.
# What it needs of scripts/live/app-run.sh is set here.
load_layer() {
  RUN=$(mktemp -d "$SCRATCH/cf4-app-run.XXXXXX")
  OUT=$RUN/out
  mkdir -p "$OUT"
  HARNESS=pi
  log() { :; }
  fail() { not_ok "the layer failed: $*"; exit 1; }
  . "$ROOT/scripts/live/app-run-windows.sh" > /dev/null
  PROJECT=$WRUN\\project
}

# ---- With a stand-in for ssh: it answers as PowerShell there does, with Windows' line ends. ----
mkdir -p "$SCRATCH/bin"
cat > "$SCRATCH/bin/ssh" << 'EOF'
#!/bin/sh
# ssh -o BatchMode=yes <host> <command>
command=$4
case "$command" in
  *Join-Path*) printf 'C:\\Users\\someone\\AppData\\Local\\Temp\\cf4-win-app\r\n' ;;
  *"cf4.exe' host stop"*) printf 'cf4: no ConsensFlow host is running on C:\\run\\home\\host.sock\r\n' >&2; exit 2 ;;
  *"cf4.exe' --project"*"'project' 'list'"*) printf 'cf4: no ConsensFlow host is running on C:\\run\\home\\host.sock\r\n' >&2; exit 2 ;;
  *"exit 7"*) printf 'first\r\nsecond\r\n'; exit 7 ;;
  *) exit 0 ;;
esac
EOF
chmod +x "$SCRATCH/bin/ssh"

(
  PATH=$SCRATCH/bin:$PATH
  WINDOWS_HOST=stand-in
  load_layer

  SAID=$(win 'exit 7'); CODE=$?
  if [ "$CODE" = 7 ] && [ "$SAID" = "$(printf 'first\nsecond')" ]; then
    ok "win keeps the exit code of the command there, and its output without Windows' line ends"
  else
    not_ok "win keeps the exit code of the command there, and its output without Windows' line ends: exit $CODE, said: $(printf '%s' "$SAID" | od -c | head -2)"
  fi

  SAID=$(cf project list 2>&1); CODE=$?
  expect 2 "no ConsensFlow host is running" "cf project list with no host running exits 2 through the layer, as cf4 does there"

  SAID=$(stop_host 2>&1); CODE=$?
  expect 2 "no ConsensFlow host is running" "stop_host gives back what cf4 host stop said, and its exit code"

  exit "$FAILED"
) || FAILED=1

# ---- On the machine itself, with no host running (a home no host was ever started on). ----
if [ -n "${WINDOWS_HOST:-}" ]; then
  (
    load_layer
    if [ -z "$(win "if (Test-Path -LiteralPath '$WBIN\\cf4.exe') { 'there' }")" ]; then
      not_ok "cf4.exe is in $WBIN on $WIN (a run of scripts/live/app-run.sh copies it there)"
      exit 1
    fi
    # cf4 there, straight over ssh, not through the layer.
    SAID=$(ssh -o BatchMode=yes "$WIN" "\$env:CF4_SOCKET = '$WRUN\\home\\host.sock'; & '$WBIN\\cf4.exe' --project '$PROJECT' project list; exit \$LASTEXITCODE" 2>&1); CODE=$?
    expect 2 "no ConsensFlow host is running" "on $WIN, cf4 project list with no host running exits 2 straight over ssh"

    SAID=$(cf project list 2>&1); CODE=$?
    expect 2 "no ConsensFlow host is running" "on $WIN, cf project list with no host running exits 2 through the layer"

    SAID=$(stop_host 2>&1); CODE=$?
    expect 2 "no ConsensFlow host is running" "on $WIN, stop_host with no host running gives back what cf4 said, and exit 2"
    exit "$FAILED"
  ) || FAILED=1
fi

[ "$FAILED" = 0 ] && echo "PASSED" || echo "FAILED"
exit "$FAILED"
