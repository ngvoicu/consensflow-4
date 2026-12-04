# The remote layer of scripts/app-run.sh (`RM-16`), sourced by it after the Windows layer when
# REMOTE_HOST names a remote machine in your ssh settings. The window is this machine's; the host,
# the project, and every team member's terminal live on the remote machine over one persistent
# multiplexed `ssh -T` session owned by the desktop shell (zero network listeners).
#
#   REMOTE_HOST=zeewin2 scripts/app-run.sh pi
#   REMOTE_HOST=zeewin2 SCENARIO=team scripts/app-run.sh pi
#   REMOTE_LEGACY_WMI=1 REMOTE_HOST=zeewin2 scripts/app-run.sh pi   # legacy WMI spike mode
#
# In default product mode (`REMOTE_LEGACY_WMI` unset):
#   1. Builds a signed host-only release archive into `$RUN/releases` via `scripts/package-host.sh`
#      and sets `CF4_HOST_RELEASES_DIR="$RUN/releases"`.
#   2. Launches the desktop window and drives the built-in `machine_add_install` / `machine_select`
#      flow (no manual WMI or hand-started `cf4 remote`), verifying the built-in persistent SSH
#      session and local authenticated CLI proxy (`cf4 --machine <REMOTE_HOST>`).
#   3. Verifies zero local `cf-host` processes hold sockets under `$RUN/` and that local
#      `cf4 --machine <REMOTE_HOST> project list` matches remote `cf4 project list` byte for byte.

REMOTE_SOCK=$RUN/remote.sock
REMOTE_PID=
OPENS=0
REMOTE_MACHINE_ID=

build_all() {
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    (cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc cargo build -q --release --target "$WTARGET" -p cf-host -p cf4)
  else
    REMOTE_TARGET=${REMOTE_TARGET:-windows-x64}
    (cd "$ROOT" && sh scripts/package-host.sh --target "$REMOTE_TARGET" --out "$RUN/releases" > /dev/null)
  fi
  (cd "$ROOT" && cargo build -q -p cf4)
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door cargo build -q --features pages-inside,test-door)
}

# In legacy WMI mode, copies binaries directly; in product mode, Install A uploads the signed bundle
# over SSH when the window runs `machine_add_install`.
make_project() {
  win "New-Item -ItemType Directory -Force '$WBIN', '$WRUN\\home', '$WRUN\\project' | Out-Null"
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    wbin=$(printf '%s' "$WBIN" | tr '\\' '/')
    scp -q "$ROOT/target/$WTARGET/release/cf-host.exe" "$ROOT/target/$WTARGET/release/cf4.exe" "$WIN:$wbin/"
    . "$ROOT/scripts/windows-conpty.sh"
    put_conpty "$WIN" "$wbin" > /dev/null
  fi
  PROJECT=$WRUN\\project
  win "Set-Content -NoNewline -Path '$PROJECT\\README.md' -Value 'demo'"
  settings_times > "$OUT/settings-before.txt"
  printf 'the window: this Mac; the host and the project: %s, %s (mode=%s)\n' \
    "$WIN" "$WRUN" "$([ "${REMOTE_LEGACY_WMI:-0}" = "1" ] && echo legacy-wmi || echo product-install-a)" >> "$OUT/where.txt"
}

remove_project() {
  remote_down
  if [ ! -d "$OUT/project-at-end" ]; then
    scp -r -q "$WIN:$(printf '%s' "$PROJECT" | tr '\\' '/')" "$OUT/project-at-end" 2> /dev/null || true
    find "$OUT/project-at-end" -mindepth 1 \( -name '.*' -o -name __pycache__ \) -prune -exec rm -rf {} + 2> /dev/null || true
  fi
  [ -f "$OUT/settings-after.txt" ] || settings_times > "$OUT/settings-after.txt" 2> /dev/null || true
  if [ -z "${LEFT_SAID:-}" ]; then
    LEFT_SAID=1
    there=$(win "@(Get-CimInstance Win32_Process | Where-Object { \$_.ExecutablePath -like '$WBIN\\*' }).Count" 2> /dev/null || echo '?')
    printf 'left running at the end: on %s, %s of the run'"'"'s programs; on this Mac, cf4 remote %s\n' \
      "$WIN" "$there" "$( [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null && echo running || echo ended)" >> "$OUT/where.txt"
  fi
}

door() { python3 "$ROOT/scripts/mac-app/door.py" "$RUN/door.sock" "$1"; }

# This Mac's cf4: uses `--machine` through the desktop app's built-in CLI proxy in product mode,
# or `CF4_SOCKET=$REMOTE_SOCK` in legacy mode.
cf_here() {
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    CF4_SOCKET="$REMOTE_SOCK" "$ROOT/target/debug/cf4" --project "$PROJECT" "$@"
  else
    CONSENSFLOW4_HOME="$RUN/home" "$ROOT/target/debug/cf4" --machine "${REMOTE_MACHINE_ID:-$WIN}" --project "$PROJECT" "$@"
  fi
}

# Legacy WMI fallback host start (only used when REMOTE_LEGACY_WMI=1).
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

remote_up() {
  [ "${REMOTE_LEGACY_WMI:-0}" = "1" ] || return 0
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

# Opens the window on this Mac and connects it to the remote machine.
open_window() {
  OPENS=$((OPENS + 1))
  rm -f "$RUN/door.sock"
  mkdir -p "$RUN/home"
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    if [ -z "$(host_pids)" ] && [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null; then
      if cf_here project list > "$OUT/remote-with-host-down-$OPENS.txt" 2>&1; then code=0; else code=$?; fi
      log "with no host on $WIN, this Mac's cf4 through the remote socket exited $code: $(head -1 "$OUT/remote-with-host-down-$OPENS.txt")"
    fi
    far_host_up
    remote_up
    env -u CF4_HOST_BIN CONSENSFLOW4_HOME="$RUN/home" CF4_SOCKET="$REMOTE_SOCK" CF4_TEST_DOOR="$RUN/door.sock" \
      "$ROOT/apps/desktop/target/test-door/debug/cf-desktop" >> "$RUN/app.log" 2>&1 &
  else
    env -u CF4_HOST_BIN CONSENSFLOW4_HOME="$RUN/home" CF4_HOST_RELEASES_DIR="$RUN/releases" CF4_TEST_DOOR="$RUN/door.sock" \
      "$ROOT/apps/desktop/target/test-door/debug/cf-desktop" >> "$RUN/app.log" 2>&1 &
  fi
  APP=$!
  n=0
  until [ -S "$RUN/door.sock" ]; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the window opened no door within 60 s"
    sleep 1
  done

  # In product mode, bootstrap Install A on first open and switch via the built-in machine switcher.
  if [ "${REMOTE_LEGACY_WMI:-0}" != "1" ]; then
    if [ "$OPENS" -eq 1 ]; then
      REMOTE_MACHINE_ID=$(door "
        const inv = window.__TAURI_INTERNALS__.invoke;
        const ch = new window.__TAURI_INTERNALS__.Channel();
        const out = await inv('machine_add_install', {
          label: '$WIN', sshTarget: '$WIN', runMode: 'user', askpassReply: null, progress: ch
        });
        await inv('machine_select', { machineId: out.profile.id });
        return out.profile.id;
      " | tr -d '"')
      log "bootstrapped & selected remote machine '$REMOTE_MACHINE_ID' via built-in Install A"
    else
      door "await window.__TAURI_INTERNALS__.invoke('machine_select', { machineId: '${REMOTE_MACHINE_ID:-$WIN}' });" > /dev/null
    fi
    # Trigger UI reconnect after machine_select via the built-in switcher state.
    door "window.location.reload();" > /dev/null || true
    sleep 2
  fi

  # Prove no local cf-host holds a socket under $RUN/.
  here=""
  for pid in $(pgrep -x cf-host 2> /dev/null); do
    lsof -a -p "$pid" -U -F n 2> /dev/null | grep -q "^n$RUN/" && here="$here $pid"
  done
  printf 'opening %s: the window on this Mac (process %s); a host on this Mac on the run'"'"'s sockets: %s; the host on %s: %s\n' \
    "$OPENS" "$APP" "${here:-none}" "$WIN" "$(host_pids | tr '\n' ' ')" >> "$OUT/where.txt"
  [ -z "$here" ] || fail "a host on this Mac holds a socket of the run's:$here"

  cf project list > "$OUT/project-list-there-$OPENS.txt" 2>&1 || true
  cf_here project list > "$OUT/project-list-here-$OPENS.txt" 2>&1 || true
  cmp -s "$OUT/project-list-there-$OPENS.txt" "$OUT/project-list-here-$OPENS.txt" \
    || fail "this Mac's cf4 through the remote proxy says another project list than cf4 on $WIN (project-list-here-$OPENS.txt)"
  log "opening $OPENS: this Mac's cf4 through the remote proxy matches cf4 on $WIN byte for byte"
}
quit_window() {
  if [ -n "$APP" ]; then kill "$APP" 2> /dev/null || true; wait "$APP" 2> /dev/null || true; fi
  APP=
}
