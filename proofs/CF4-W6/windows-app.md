# The Windows desktop app: built, opened, and what it needs to run the Pi scenario (2026-12-02)

The owner: "build and launch the Windows desktop app and run the same Pi scenario there, including approval pending across a host restart."

**Where it stands (2026-12-02, last run).**
- **Built:** yes.
- **Opened over ssh:** no. ssh lands in session 0, where WebView2 cannot make the window's view. It opens on the desktop.
- **The Pi scenario in the window on the Windows desktop: all 12 steps passed** ([below](#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02), [run](runs/app-pi-windows-passed/)). The approval left pending across the host's restart came back, the history came back byte for byte, and each host process ended when asked.
- **The earlier "the host does not stop" was my test's error, not the product's.** The runner lost every exit code on the way back from Windows. Fixed in `5008caf`, with a test.
- **Started by itself on Windows, the window does not find its host.** It looks for `cf-host` beside it, not `cf-host.exe`. The test agent names the host's program, so the runs did not meet this. [Below](#started-by-itself-on-windows-the-window-does-not-find-its-host).

## What was built

**`cf-desktop.exe` for 64-bit Windows**, built on this Mac with mingw-w64, the toolchain `scripts/e2e-windows.sh` already uses (`x86_64-pc-windows-gnu`). It has its pages inside and the test door: 29 MB, with `WebView2Loader.dll` beside it.
- **The crates.** The app's lockfile pins every crate. One of them, `jiff-tzdb 1.0.0` (with `jiff-tzdb-platform 1.0.0`), was not in the local cache and was fetched from crates.io at its pinned version (`cargo fetch --locked`). Nothing else was downloaded: no SDK, no `cargo-xwin`.
- **`icons/icon.ico`.** The Windows resource needs it. It is made from `icons/icon.png`, a 256×256 PNG stored in the .ico as it is.
- **The build you run has no door.** `strings` finds `test_door_said` in neither `scripts/app.sh`'s Mac build nor the build without the feature; it finds it 3 times in the Windows test build.

**The test door on Windows** (`apps/desktop/src/test_door.rs`).
- **Where it listens.** `CF4_TEST_DOOR=\\.\pipe\<name>` opens a named pipe. It refuses other machines, and only its own user and the machine's administrators may write to it.
- **The same protocol.** One line of `{"js": …}` in, one line of JSON out, handled by the same code as the Unix socket (`serve`).
- **Tests on the Mac:**
  - each line is answered with one line, a line that is not JSON says so, and a Windows line end (`\r\n`) is read;
  - the script handed to the page carries its own number.
- **They bite.** Leaving a line that is not JSON unanswered makes the first test fail in 5 s.

**The Mac drives it over ssh** (`scripts/app-run-windows.sh`, which `scripts/app-run.sh` sources when `WINDOWS_HOST` is set).
- **The door.** `scripts/windows-app/door.ps1` connects to the pipe there, sends the line, and writes the answer as raw UTF-8 bytes.
- **`cf4` there.** Its output passes "·" through unchanged.
- **The project's files.** They are written and read in base64, byte for byte.
- **The window.** It is asked of the desktop agent (`scripts/windows-app/ask-open.ps1`) and closed by its process number.
- **Pi.** Its arguments are the ones `scripts/e2e-windows.ps1` gives it (`--thinking low`), with ConsensFlow 3's pinned ConPTY files beside `cf-host.exe`.

## Session 0: why the window needs the desktop

Started over ssh (session 0), directly or through WMI, the window ends at once with exit code 101. Its panic:

```
Failed to setup app: runtime error: failed to create webview: WebView2 error:
WindowsError(Error { code: HRESULT(0x80070578), message: "Invalid window handle." })
```

Session 0 has no desktop the person sees, and WebView2 cannot host a view there.

**Reaching the desktop.** A process in session 0 cannot start one on the desktop without a scheduled task, a service, or a tool such as PsExec. Each of those needs your yes, so none was made. Instead, `scripts/windows-app/desktop-agent.ps1` runs on the desktop and opens the window when the Mac asks for one, by a file:
- it starts only `cf-desktop.exe` from its own folder;
- it starts it only on a home inside `%LOCALAPPDATA%\Temp\cf4-win-app`, with a door named `cf4-door-<letters and digits>`;
- it stops when its window is closed, when the Mac asks, or after two hours with nothing asked;
- it saves nothing.

## What was run, without the desktop

| Tried | Seen |
|---|---|
| The window, started over ssh and through WMI | exit 101, the panic above |
| A process started through WMI | it outlives the ssh call, in session 0 |
| `open_window` with no agent running | the run stops with the line to paste, whole |
| The agent itself, started in session 0 through WMI, asked for a window | it took the ask and started the window; the window ended (session 0), and "no door: the window ended" came back; asked to stop, it stopped |
| `cf4` over ssh, against a host there | `m-1 · note from you to you`: the "·" arrives as UTF-8 |
| `door.ps1` against a pipe server there | a line with "·" arrives as 14 characters; all 4,617 characters of `page-helpers.js` arrive |

Nothing of these runs is left on the machine. Their folders were removed, and no `cf-host` or `cf-desktop` of `cf4-win-app\bin` is running. No harness ran, so the harnesses' settings files were not touched.

## To run the Pi scenario on Windows

1. **Once, on the Windows desktop, in PowerShell:**

   ```
   powershell -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\cf4-win-app\bin\desktop-agent.ps1"
   ```

   It says it is waiting, and opens each window there as the run asks. Leave it open.

2. **On the Mac:**

   ```
   WINDOWS_HOST=zeewin2 scripts/app-run.sh pi
   ```

   It runs the same twelve steps as on the Mac. Step 9 quits the window and stops the host with a handoff waiting for approval, then opens both again.

## The command line on Windows, on today's build (2026-12-02)

`scripts/e2e-windows.sh pi`, cross-built from `df28149` (after the change to what each terminal inherits), over ssh: **E2E PASSED in 52 s**, all seven steps ([run](runs/e2e-pi-with-approval-passed.log)).

- **The board approval step now runs.** Human approval is required while the Chief is away. w1's result to the Chief (m-5) waited, was listed by `cf4 approvals`, and was approved with `cf4 approve`; then approval was turned off again.
- **The rest passed as before:** the assignment, a question and its answer, a file change, a wrong file sent back, the verified correction, and the reopen with every message, the Chief back in its own conversation.
- **Nothing left behind.** No process was left running, and the harness settings files kept their times.
- **One run before it failed on my script, not the board.** `cf4 approvals` listed "m-5 · result from w1 to chief · T-1", but PowerShell reads cf4's UTF-8 "·" in the console's own code page, so a match that included the "·" missed it. The match now leaves it out.

## The app scenario in the Windows window, on the desktop (2026-12-02)

The owner said "you do it", so I created one scheduled task on zeewin2 (`cf4-desktop-agent`). It had no trigger and no stored password, and ran as you, only in your logged-in desktop session (session 1). It started the desktop agent, and `WINDOWS_HOST=zeewin2 scripts/app-run.sh pi` drove the real window there.

**Two runs; in both, steps 1 to 8 passed in the window on the desktop:**
- the team from the New project form, and human approval switched on;
- the Lead's question answered in the inbox;
- the handoff waiting until approved in Review;
- the feature finished with hello.txt holding hi;
- a wrong file sent back from the card.

**Step 9 failed in both.** _Corrected below: this was the test runner's error, not the host's._ After the window was closed, `cf4 host stop` did not stop the host the window had started.
- In the first run the board was read right after the stop. In the second, after 30 s of asking each second, it still answered.
- A host started over ssh (session 0), with no terminals, stopped within 3 s of the same command, asked by its home.
- So a host started from the desktop window, with Pi terminals running under Microsoft's console host, does not end within 30 s. To be looked into on its own; not looked into further today.

**Cleaned up.**
- The task was stopped and deleted (`Unregister-ScheduledTask`).
- The agent was asked to stop, and both runs' folders were removed.
- No `cf-desktop` or `cf-host` process of ours was left; only the `bin` folder stays.

## The Pi scenario passes in the Windows window: all 12 steps (2026-12-02)

The owner: "fix the Windows test runner … rerun native Windows Pi through restart with an approval pending. Record whether the original host process exited and whether the reopened app recovered the approval and history."

**The runner's error.**
- `win()` in `scripts/app-run-windows.sh` ran each command on Windows as `ssh … | tr -d '\r'`. A pipeline's exit code is its last command's, so every command there ended 0, `tr`'s.
- With no host running, `cf4 project list` exits 2 on zeewin2 straight over ssh, and exited 0 through `win()`.
- So the run's check "the board still answers" could only ever say yes. The two earlier failures at step 9 said nothing about the host.

**The fix** (`5008caf`).
- `win()` keeps ssh's exit code (`pipefail`, in a subshell for that pipeline only).
- `scripts/tests/app-run-windows.sh` checks it twice: with a stand-in for ssh, and on zeewin2 with no host running. It failed before the fix (exit 0 where cf4 said 2) and passes after.
- The stop now keeps what `cf4 host stop` said (`host-stop-<n>.txt`) with its exit code. It waits until cf4 says no host runs, then for the host's own process to end. That process is found before the stop, by its program's path under the run's `bin` folder.

**The run** (`WINDOWS_HOST=zeewin2 scripts/app-run.sh pi`, built from `5008caf`; [records](runs/app-pi-windows-passed/)).
- **Where.** The window ran on the Windows desktop (session 1), opened by the desktop agent. The agent was started by the same one-run scheduled task as before, deleted after the run. The Mac pressed only through the window's door, from ssh (session 0).
- **All 12 steps passed**, 05:20 to 05:23:
  - the team made in New project, and human approval switched on;
  - the Lead's question answered in the inbox;
  - each handoff approved in Review, given by role and tier;
  - a wrong file sent back from the card;
  - the correction finished and checked;
  - the Lead's recall after the last reopen: "You chose “hi”; you sent back the defect that it contained an exclamation mark."

**The restart with an approval pending (step 9).**

| What | Seen |
|---|---|
| Waiting for approval as the app quit | `m-7 · task from lead1 to w1 · T-3` |
| The original host, after the window was closed | still running, process 32984 (the host outlives the window, as meant) |
| `cf4 host stop` | exit 0: "The host is ending, with every terminal it ran." |
| The board after it | at once: `cf4 project list` exit 2, "no ConsensFlow host is running" |
| Process 32984 | already gone at the first look, right after the board went quiet |
| The reopened window | started a new host (process 22856); `m-7` still waited, byte for byte the same, shown in For you as "One message waits for your approval"; approved there, and the fix went on |

**The second restart (step 11).**
- Closed, quit, and stopped: host 22856 ended the same way.
- Opened again and resumed: all 9 messages were the same byte for byte, the feature still checked, and the Lead came back in its own conversation.

**Nothing left behind.**
- The harnesses' settings files there kept their times (`settings-before.txt`, `settings-after.txt`).
- The scheduled task was deleted, and the agent stopped.
- No process of the `bin` folder is running, and the run's folder was removed.

## Started by itself on Windows, the window did not find its host (fixed)

**Found while reading the code for the run above; not seen live then.**
- The window starts a host when none answers. It uses the program named by `CF4_HOST_BIN`, or else "the one beside this program": `cf-host` (`apps/desktop/src/main.rs`).
- On Windows the file is `cf-host.exe`, so nothing was found beside it. Opened by a double-click, the window would have said it does not know where the host's program is.
- The test agent set `CF4_HOST_BIN`, so the runs never met this.
- **The fix:** `host_beside(dir, EXE_SUFFIX)` looks for `cf-host.exe` on Windows, with a test (`b7c321e`). The run below shows it live.

## The Pi scenario with the model picker, the window finding its own host: 13 of 13 (2026-12-02)

The owner: "rerun Pi in the native Windows app with the new picker, starting the app normally so it finds cf-host.exe itself."

**How the window was started.**
- The desktop agent no longer sets `CF4_HOST_BIN`, and clears it if it was inherited (`scripts/windows-app/desktop-agent.ps1`). It starts the window as Explorer would (`Start-Process`), with its working folder in the run's home, not its own folder. So only the window's own `host_beside` could find the host.
- Nor is `CF4_HOST_BIN` set for the account or the machine (`where.txt`: both empty).
- **What still differs from a double-click:** the build has the test door; the window is given its run's home (`CONSENSFLOW4_HOME`) and its door's name (`CF4_TEST_DOOR`), so that the run does not touch a ConsensFlow 4 home of the person's there; and the desktop agent was started by a one-run scheduled task, deleted after the run.

**The run** (`WINDOWS_HOST=zeewin2 scripts/app-run.sh pi`; [records](runs/app-pi-windows-picker-passed/)). Built from the working tree at that time: `963ee2b` with the agent change, and perhaps one more method in `crates/cf-engine/src/telling.rs` (`Telling::at_rest`, written during the build and not yet called by anything).

| What | Seen |
|---|---|
| Model and effort | picked in the New project form from Pi's own list, read on Windows: `openai/gpt-5.6-luna` at `low` (47 listed); no arguments |
| Each window's host | started by the window itself, as its child process, from `…\cf4-win-app\bin\cf-host.exe`, beside `cf-desktop.exe`: host 408 (first opening), 60992 (after the first restart), 12196 (after the second) |
| Restart with an approval pending (step 9) | `m-7 · task from lead1 to w1 · T-3` waited as the app quit. `cf4 host stop` said "The host is ending, with every terminal it ran."; host 408 had ended at the first look after the board went quiet. The reopened window started its own host (60992); `m-7` still waited, shown in For you, and was approved there |
| Second restart (step 11) | host 60992 ended the same way; the reopened window's host (12196) showed the 9 messages byte for byte the same, and the feature still checked |
| The Lead's recall (step 12) | "You chose “hi”; you sent back the exclamation mark defect (“hi!” instead of exactly “hi”)." |
| Harness questions (step 13) | none: each member was started without asking |
| Settings files there | each kept its time |

**Left behind:** nothing. The agent was asked to stop and did; the scheduled task was deleted; no `cf-host`, `cf-desktop`, `cf4` or `pi` process runs; the run's folder was removed; only the `bin` folder stays, as before.

