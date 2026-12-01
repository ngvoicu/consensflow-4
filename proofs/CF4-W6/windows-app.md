# The Windows desktop app: built, opened, and what it needs to run the Pi scenario (2026-12-02)

The owner: "build and launch the Windows desktop app and run the same Pi scenario there, including approval pending across a host restart."

**Where it stands.**
- **Built:** yes.
- **Opened over ssh:** no. ssh lands in session 0, where WebView2 cannot make the window's view.
- **The Pi scenario on Windows:** not run yet. It needs the window opened on the desktop. One line pasted there starts a small agent that opens it on request, and the run goes on from the Mac with no other step from you.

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

**Step 9 failed in both.** After the window was closed, `cf4 host stop` did not stop the host the window had started.
- In the first run the board was read right after the stop. In the second, after 30 s of asking each second, it still answered.
- A host started over ssh (session 0), with no terminals, stopped within 3 s of the same command, asked by its home.
- So a host started from the desktop window, with Pi terminals running under Microsoft's console host, does not end within 30 s. To be looked into on its own; not looked into further today.

**Cleaned up.**
- The task was stopped and deleted (`Unregister-ScheduledTask`).
- The agent was asked to stop, and both runs' folders were removed.
- No `cf-desktop` or `cf-host` process of ours was left; only the `bin` folder stays.
