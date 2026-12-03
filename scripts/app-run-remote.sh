# The remote layer of scripts/app-run.sh (the candidate spec's CAND-26), sourced by it after the
# Windows layer when REMOTE_HOST names a Windows machine in your ssh settings. The window is this
# Mac's; the host, the project and every team member's terminal are that machine's. The two are
# joined as the spike joined them (proofs/REMOTE/mac-window-windows-host.md): `cf4 remote` serves
# a socket here and pipes each connection through its own ssh to `cf4 relay` there, which joins
# it to the host. Nothing listens on the network.
#
#   REMOTE_HOST=zeewin2 scripts/app-run.sh pi
#   REMOTE_HOST=zeewin2 SCENARIO=team scripts/app-run.sh pi
#
# From the Windows layer (scripts/app-run-windows.sh): the machine's folders, the host's and
# cf4's programs built for it, the project there, every look at the board through cf4 there, its
# files and Python, the host's stop and its process. Of this Mac's: the window, with the test
# door as the Mac's own run has it, started with CF4_SOCKET at the socket `cf4 remote` serves and
# with no host program beside it or named, so that it never starts a host of its own.
#
# Remote mode has no way yet to start the host on the far machine: the run starts it each time
# the window is opened and none answers there, through WMI (as the spike did), so that it
# outlives the ssh that starts it. It runs in session 0, which needs no desktop.
#
# At each opening the run also says where.txt that no cf-host on this Mac holds a socket of the
# run's, and asks the board through the remote socket with this Mac's cf4 too: the project list
# must be what cf4 on the far machine says, byte for byte. What this Mac's cf4 says with the far
# host stopped is kept (remote-with-host-down-<n>.txt).

REMOTE_SOCK=$RUN/remote.sock
REMOTE_PID=
OPENS=0

build_all() {
  (cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc cargo build -q --release --target "$WTARGET" -p cf-host -p cf4)
  (cd "$ROOT" && cargo build -q -p cf4)
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door cargo build -q --features pages-inside,test-door)
}

# The host's and cf4's programs copied over, the run's folder made there, and the project in it.
make_project() {
  win "New-Item -ItemType Directory -Force '$WBIN', '$WRUN\\home', '$WRUN\\project' | Out-Null"
  wbin=$(printf '%s' "$WBIN" | tr '\\' '/')
  scp -q "$ROOT/target/$WTARGET/release/cf-host.exe" "$ROOT/target/$WTARGET/release/cf4.exe" "$WIN:$wbin/"
  . "$ROOT/scripts/windows-conpty.sh"
  put_conpty "$WIN" "$wbin" > /dev/null
  PROJECT=$WRUN\\project
  win "Set-Content -NoNewline -Path '$PROJECT\\README.md' -Value 'demo'"
  settings_times > "$OUT/settings-before.txt"
  printf 'the window: this Mac; the host and the project: %s, %s\n' "$WIN" "$WRUN" >> "$OUT/where.txt"
}

remove_project() {
  remote_down
  if [ ! -d "$OUT/project-at-end" ]; then
    scp -r -q "$WIN:$(printf '%s' "$PROJECT" | tr '\\' '/')" "$OUT/project-at-end" 2> /dev/null || true
    find "$OUT/project-at-end" -mindepth 1 \( -name '.*' -o -name __pycache__ \) -prune -exec rm -rf {} + 2> /dev/null || true
  fi
  [ -f "$OUT/settings-after.txt" ] || settings_times > "$OUT/settings-after.txt" 2> /dev/null || true
  # What is left running of the run: the host's and cf4's programs there (a relay is cf4.exe),
  # and ssh started by this Mac's cf4 remote.
  if [ -z "${LEFT_SAID:-}" ]; then
    LEFT_SAID=1
    there=$(win "@(Get-CimInstance Win32_Process | Where-Object { \$_.ExecutablePath -like '$WBIN\\*' }).Count" 2> /dev/null || echo '?')
    printf 'left running at the end: on %s, %s of the run'"'"'s programs; on this Mac, cf4 remote %s\n' \
      "$WIN" "$there" "$( [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null && echo running || echo ended)" >> "$OUT/where.txt"
  fi
}

door() { python3 "$ROOT/scripts/mac-app/door.py" "$RUN/door.sock" "$1"; }

# This Mac's cf4, through the remote socket.
cf_here() { CF4_SOCKET="$REMOTE_SOCK" "$ROOT/target/debug/cf4" --project "$PROJECT" "$@"; }

# The host there, started when none runs, and waited for until the board answers.
far_host_up() {
  [ -z "$(host_pids)" ] || return 0
  OPENS_HOST=$((${OPENS_HOST:-0} + 1))
  said=$(win "\$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = 'cmd.exe /d /c set \"CONSENSFLOW4_HOME=$WRUN\\home\" && \"$WBIN\\cf-host.exe\" > \"$WRUN\\host-$OPENS_HOST.log\" 2>&1' }; 'code ' + \$r.ReturnValue + ' pid ' + \$r.ProcessId")
  case "$said" in
    "code 0 "*) log "the host started on $WIN through WMI: $said" ;;
    *) fail "the host could not be started on $WIN through WMI: $said" ;;
  esac
  n=0
  until cf project list > /dev/null 2>&1; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the host started on $WIN does not answer within 60 s"
    sleep 1
  done
  log "the host on $WIN answers ($n s); its process: $(host_pids | tr '\n' ' ')"
}

# cf4 remote, serving the run's socket, while the run lasts.
remote_up() {
  if [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null; then return 0; fi
  rm -f "$REMOTE_SOCK"
  "$ROOT/target/debug/cf4" --socket "$REMOTE_SOCK" remote "$WIN" -- \
    "& '$WBIN\\cf4.exe' --socket '$WRUN\\home\\host.sock' relay" >> "$RUN/remote.log" 2>&1 &
  REMOTE_PID=$!
  n=0
  until [ -S "$REMOTE_SOCK" ]; do
    n=$((n + 1))
    [ "$n" -le 20 ] || fail "cf4 remote served no socket within 10 s: $(tail -2 "$RUN/remote.log")"
    sleep 0.5
  done
}
remote_down() {
  if [ -n "$REMOTE_PID" ]; then kill "$REMOTE_PID" 2> /dev/null || true; wait "$REMOTE_PID" 2> /dev/null || true; fi
}

# The window opened on this Mac, on the far host, and its door waited for.
open_window() {
  OPENS=$((OPENS + 1))
  # What this Mac's cf4 says through the remote socket while no host runs there.
  if [ -z "$(host_pids)" ] && [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null; then
    if cf_here project list > "$OUT/remote-with-host-down-$OPENS.txt" 2>&1; then code=0; else code=$?; fi
    log "with no host on $WIN, this Mac's cf4 through the remote socket exited $code: $(head -1 "$OUT/remote-with-host-down-$OPENS.txt")"
  fi
  far_host_up
  remote_up
  rm -f "$RUN/door.sock"
  mkdir -p "$RUN/home"
  env -u CF4_HOST_BIN CONSENSFLOW4_HOME="$RUN/home" CF4_SOCKET="$REMOTE_SOCK" CF4_TEST_DOOR="$RUN/door.sock" \
    "$ROOT/apps/desktop/target/test-door/debug/cf-desktop" >> "$RUN/app.log" 2>&1 &
  APP=$!
  n=0
  until [ -S "$RUN/door.sock" ]; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the window opened no door within 60 s"
    sleep 1
  done
  # That it is remote: no host on this Mac holds a socket of the run's.
  here=""
  for pid in $(pgrep -x cf-host 2> /dev/null); do
    lsof -a -p "$pid" -U -F n 2> /dev/null | grep -q "^n$RUN/" && here="$here $pid"
  done
  printf 'opening %s: the window on this Mac (process %s); a host on this Mac on the run'"'"'s sockets: %s; the host on %s: %s\n' \
    "$OPENS" "$APP" "${here:-none}" "$WIN" "$(host_pids | tr '\n' ' ')" >> "$OUT/where.txt"
  [ -z "$here" ] || fail "a host on this Mac holds a socket of the run's:$here"
  # The board through the remote socket is the board there.
  cf project list > "$OUT/project-list-there-$OPENS.txt" 2>&1 || true
  cf_here project list > "$OUT/project-list-here-$OPENS.txt" 2>&1 || true
  cmp -s "$OUT/project-list-there-$OPENS.txt" "$OUT/project-list-here-$OPENS.txt" \
    || fail "this Mac's cf4 through the remote socket says another project list than cf4 on $WIN (project-list-here-$OPENS.txt)"
  log "opening $OPENS: this Mac's cf4 through the remote socket says the project list cf4 on $WIN says"
}
quit_window() {
  if [ -n "$APP" ]; then kill "$APP" 2> /dev/null || true; wait "$APP" 2> /dev/null || true; fi
  APP=
}
