# shellcheck shell=sh
# The remote layer of scripts/live/app-run.sh (`RM-16`), sourced by it after the Windows layer when
# REMOTE_HOST names a remote machine in your ssh settings. The window is this machine's; the host,
# the project, and every team member's terminal live on the remote machine over one persistent
# multiplexed `ssh -T` session owned by the desktop shell (zero network listeners).
#
#   REMOTE_HOST=zeewin2 scripts/live/app-run.sh pi
#   REMOTE_HOST=zeewin2 SCENARIO=team scripts/live/app-run.sh pi
#   REMOTE_LEGACY_WMI=1 REMOTE_HOST=zeewin2 scripts/live/app-run.sh pi   # legacy WMI spike mode
#
# In default product mode (`REMOTE_LEGACY_WMI` unset):
#   1. Packages a signed `windows-x64` host-only bundle (including pinned ConPTY) into
#      `$RUN/releases` via `scripts/package-host.sh` and exports `CF4_HOST_RELEASES_DIR`.
#   2. Drives the real desktop UI (`MachineSwitcher` -> `+ Add machine…` -> `Install & connect`
#      -> `Switch to <REMOTE_HOST>`), installing into isolated `$WRUN\home` (`CF4_REMOTE_HOME_OVERRIDE`
#      + `CF4_REMOTE_NO_REGISTER=1` so the remote machine's personal `~/.consensflow4` and
#      Scheduled Tasks stay untouched).
#   3. Verifies zero local `cf-host` processes hold sockets under `$RUN/` and that local
#      `cf4 --machine <REMOTE_HOST> project list` (via the desktop app's built-in CLI proxy)
#      matches remote `cf4 project list` byte for byte.

REMOTE_SOCK=$RUN/remote.sock
REMOTE_PID=
OPENS=0

build_all() {
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    (cd "$ROOT" && CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc cargo build -q --release --target "$WTARGET" -p cf-host -p cf4)
  else
    REMOTE_TARGET=${REMOTE_TARGET:-windows-x64}
    (cd "$ROOT" && sh scripts/package-host.sh --target "$REMOTE_TARGET" --out "$RUN/releases")
  fi
  (cd "$ROOT" && cargo build -q -p cf4)
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door cargo build -q --features pages-inside,test-door)
}

if [ "${REMOTE_LEGACY_WMI:-0}" != "1" ]; then
  # Override Windows layer commands to use Install A's isolated `$WRUN\home\current\cf4.exe`.
  cf() {
    args=""
    for a in "$@"; do args="$args '$(printf '%s' "$a" | sed "s/'/''/g")'"; done
    win "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \$env:CF4_SOCKET = '$WRUN\\home\\host.sock'; & '$WRUN\\home\\current\\cf4.exe' --project '$PROJECT'$args; exit \$LASTEXITCODE"
  }
  stop_host() {
    win "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \$env:CONSENSFLOW4_HOME = '$WRUN\\home'; if (Test-Path '$WRUN\\home\\current\\cf4.exe') { & '$WRUN\\home\\current\\cf4.exe' host stop; exit \$LASTEXITCODE } else { exit 0 }"
  }
  host_pids() {
    win "Get-CimInstance Win32_Process -Filter \"Name = 'cf-host.exe'\" | Where-Object { \$_.ExecutablePath -like '$WRUN\\home\\*' } | ForEach-Object { \$_.ProcessId }"
  }
fi

make_project() {
  win "New-Item -ItemType Directory -Force '$WBIN', '$WRUN\\home', '$WRUN\\project' | Out-Null"
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    wbin=$(printf '%s' "$WBIN" | tr '\\' '/')
    scp -q "$ROOT/target/$WTARGET/release/cf-host.exe" "$ROOT/target/$WTARGET/release/cf4.exe" "$WIN:$wbin/"
    . "$ROOT/scripts/live/windows-conpty.sh"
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
    if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
      there=$(win "@(Get-CimInstance Win32_Process | Where-Object { \$_.ExecutablePath -like '$WBIN\\*' }).Count" 2> /dev/null || echo '?')
    else
      there=$(win "@(Get-CimInstance Win32_Process | Where-Object { \$_.ExecutablePath -like '$WRUN\\home\\*' }).Count" 2> /dev/null || echo '?')
    fi
    printf 'left running at the end: on %s, %s of the run'"'"'s programs; on this Mac, cf4 remote start %s\n' \
      "$WIN" "$there" "$( [ -n "$REMOTE_PID" ] && kill -0 "$REMOTE_PID" 2> /dev/null && echo running || echo ended)" >> "$OUT/where.txt"
  fi
}

door() { python3 "$ROOT/scripts/live/mac-app/door.py" "$RUN/door.sock" "$1"; }

cf_here() {
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    CF4_SOCKET="$REMOTE_SOCK" "$ROOT/target/debug/cf4" --project "$PROJECT" "$@"
  else
    CONSENSFLOW4_HOME="$RUN/home" "$ROOT/target/debug/cf4" --machine "$WIN" --project "$PROJECT" "$@"
  fi
}

# Brings the installed remote host back up after explicit `host_down` steps (3 & 9) in product mode,
# or starts via WMI in legacy mode.
far_host_up() {
  [ -z "$(host_pids)" ] || return 0
  if [ "${REMOTE_LEGACY_WMI:-0}" = "1" ]; then
    OPENS_HOST=$((${OPENS_HOST:-0} + 1))
    said=$(win "\$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = 'cmd.exe /d /c set \"CONSENSFLOW4_HOME=$WRUN\\home\" && \"$WBIN\\cf-host.exe\" > \"$WRUN\\host-$OPENS_HOST.log\" 2>&1' }; 'code ' + \$r.ReturnValue + ' pid ' + \$r.ProcessId")
    case "$said" in
      "code 0 "*) log "the host started on $WIN through WMI: $said" ;;
      *) fail "the host could not be started on $WIN through WMI: $said" ;;
    esac
  else
    win "& '$WRUN\\home\\current\\cf-host.exe' service install --mode user --from '$WRUN\\home\\current' --home '$WRUN\\home' --no-register" > /dev/null
    log "restarted installed remote host on $WIN via cf-host.exe service install --no-register"
  fi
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
  # A saved machine whose relay is the copied cf4.exe, served on $REMOTE_SOCK by `cf4 remote start`.
  mkdir -p "$RUN/legacy-home"
  python3 - "$RUN/legacy-home/machines.json" "$WIN" "& '$WBIN\\cf4.exe' --socket '$WRUN\\home\\host.sock' relay" <<'EOF'
import json, sys
path, target, relay = sys.argv[1:4]
machine = {"id": "legacy-wmi", "label": "legacy-wmi", "sshTarget": target, "remoteCf4": relay, "remoteShell": "powershell", "lastOs": "windows"}
with open(path, "w", encoding="utf-8") as out:
    json.dump({"version": 1, "machines": [machine]}, out)
EOF
  CONSENSFLOW4_HOME="$RUN/legacy-home" "$ROOT/target/debug/cf4" --socket "$REMOTE_SOCK" remote start legacy-wmi \
    >> "$RUN/remote.log" 2>&1 &
  REMOTE_PID=$!
  n=0
  until [ -S "$REMOTE_SOCK" ]; do
    n=$((n + 1))
    [ "$n" -le 20 ] || fail "cf4 remote start served no socket within 10 s: $(tail -2 "$RUN/remote.log")"
    sleep 0.5
  done
}
remote_down() {
  if [ -n "$REMOTE_PID" ]; then kill "$REMOTE_PID" 2> /dev/null || true; wait "$REMOTE_PID" 2> /dev/null || true; fi
}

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
    # On reopen after explicit host_down, bring the installed remote host back up cleanly.
    if [ "$OPENS" -gt 1 ]; then
      far_host_up
    fi
    env -u CF4_HOST_BIN CONSENSFLOW4_HOME="$RUN/home" CF4_HOST_RELEASES_DIR="$RUN/releases" \
      CF4_REMOTE_HOME_OVERRIDE="$WRUN\\home" CF4_REMOTE_NO_REGISTER=1 CF4_TEST_DOOR="$RUN/door.sock" \
      "$ROOT/apps/desktop/target/test-door/debug/cf-desktop" >> "$RUN/app.log" 2>&1 &
  fi
  APP=$!
  n=0
  until [ -S "$RUN/door.sock" ]; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the window opened no door within 60 s"
    sleep 1
  done
  sleep 2

  if [ "${REMOTE_LEGACY_WMI:-0}" != "1" ]; then
    door "$(cat "$ROOT/scripts/live/mac-app/page-helpers.js")" > /dev/null || fail "page helpers failed to load"
    if [ "$OPENS" -eq 1 ]; then
      # Drive the real UI Add Machine wizard (Install A over SSH).
      n=0
      until [ "$(door "return Boolean(document.querySelector('.machine-trigger'))")" = true ]; do
        n=$((n + 1))
        [ "$n" -le 30 ] || fail "MachineSwitcher did not mount within 15 s"
        sleep 0.5
      done
      door "
        document.querySelector('.machine-trigger').click();
        await new Promise((r) => setTimeout(r, 200));
        const addBtn = [...document.querySelectorAll('.machine-option')].find((b) => b.textContent.includes('Add machine'));
        if (!addBtn) throw new Error('Add machine menu item missing');
        addBtn.click();
        return 1;
      " > /dev/null || fail "could not open Add Machine dialog"
      sleep 0.5
      door "
        const t = window.__t;
        t.set('input[name=sshTarget]', '$WIN');
        t.set('input[name=label]', '$WIN');
        t.btn('Install & connect', 'dialog');
        return 1;
      " > /dev/null || fail "could not start Install & connect"
      n=0
      until [ "$(door "const b = [...document.querySelectorAll('dialog button')].find((x) => x.textContent.includes('Switch to $WIN')); return Boolean(b)")" = true ]; do
        err=$(door "const e = document.querySelector('dialog .dialog-refusal'); return e ? e.textContent : ''")
        if [ "$err" != '""' ] && [ -n "$err" ]; then
          fail "Add Machine Install A failed: $err"
        fi
        n=$((n + 1))
        [ "$n" -le 90 ] || fail "Add Machine Install A did not finish within 90 s"
        sleep 1
      done
      door "
        const b = [...document.querySelectorAll('dialog button')].find((x) => x.textContent.includes('Switch to $WIN'));
        b.click();
        return 1;
      " > /dev/null || fail "could not switch to $WIN"
      log "opening 1: installed & switched to $WIN through built-in Add Machine UI (Install A)"
    else
      # Reopen: select saved remote machine via the real MachineSwitcher UI.
      n=0
      until [ "$(door "return Boolean(document.querySelector('.machine-trigger'))")" = true ]; do
        n=$((n + 1))
        [ "$n" -le 30 ] || fail "MachineSwitcher did not mount on reopen within 15 s"
        sleep 0.5
      done
      door "
        document.querySelector('.machine-trigger').click();
        await new Promise((r) => setTimeout(r, 200));
        const opt = [...document.querySelectorAll('.machine-option')].find((b) => b.textContent.includes('$WIN'));
        if (!opt) throw new Error('saved machine $WIN missing in switcher');
        opt.click();
        return 1;
      " > /dev/null || fail "could not switch to $WIN on reopen"
      log "opening $OPENS: switched to saved machine $WIN through MachineSwitcher UI"
    fi
    # Wait for the window to report Connected on $WIN.
    n=0
    until [ "$(door "const s = document.querySelector('.machine-trigger'); return Boolean(s && s.textContent.includes('$WIN') && s.textContent.includes('Connected'))")" = true ]; do
      n=$((n + 1))
      [ "$n" -le 60 ] || fail "window did not reach Connected state on $WIN within 60 s: $(door "return document.querySelector('.machine-trigger')?.textContent || ''")"
      sleep 1
    done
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
  log "opening $OPENS: this Mac's cf4 --machine $WIN through the desktop proxy matches cf4 on $WIN byte for byte"
}
quit_window() {
  if [ -n "$APP" ]; then kill "$APP" 2> /dev/null || true; wait "$APP" 2> /dev/null || true; fi
  APP=
}
