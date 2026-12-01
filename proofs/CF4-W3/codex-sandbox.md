# Codex with its own sandbox on Windows (2026-12-01)

**The question:** on a real Windows machine, under Codex's `-s workspace-write` sandbox, does a real Codex worker write the file and finish its turn, and does a real Codex Chief read the file and say what it checked?

**The answer: yes from the desktop; not from an SSH logon.**

- **From the desktop** (the owner ran the demo in a PowerShell window on zeewin2, session 1, 2026-12-01 20:47): **DEMO PASSED** in about 52 s.
  - The Codex worker wrote `hello.txt` with its sandbox on: bytes `68 69 0a`, written 33 s in. It reported T-1 done and its turn ended.
  - The Codex Chief read the file itself, accepted T-1, and wrote to the person: "T-1 was completed and accepted. I checked hello.txt myself in the project folder; it contains exactly the word hi (with the normal trailing newline)."
  - No settings file changed, and nothing of the run was left running.
  - The run's messages are in `runs/6-codex-desktop-passed.txt`. The board's changes, as the script printed them, were in the owner's window and are not kept here.

- **Over SSH**, Codex's sandbox can't start anything but `cmd.exe`, whichever of its three kinds is used:
  - PowerShell, and Codex's own helper that writes files for its patches, end before they run with `0xC0000142` (`STATUS_DLL_INIT_FAILED`).
  - The elevated sandbox, which this machine is set to, never hears from its runner ("timed out after 15000ms connecting runner pipe-in").
  - So no Codex worker can write a file there, through ConsensFlow or without it.
- **Through the board**, everything ConsensFlow does for Codex on Windows worked in that run. Both terminals reported working and idle. The task, the worker's questions and the Chief's answers went through the board's tools. Nothing was left running. The worker said truthfully, twice, that its writes failed.
- **From the desktop** it works (above). Running it from SSH in the desktop session would need a change to the machine (below), which was not made: the owner ran it there himself.

## What ran, and on what

- `zeewin2`: Windows 11 Home 25H2, build 26200.9974, x64. The SSH logon lands in session 0 at high integrity. The person (AGV) is logged on at the desktop, in session 1.
- Codex 0.169.0.
  - Its sandbox log says "MXC availability: true" for every run, and "Windows sandbox selection: elevated" when nothing else is given.
  - The elevated sandbox's users (`CodexSandboxOffline`, `CodexSandboxOnline`) have been on this machine since 2026-10-01.
- Model `gpt-5.6-luna`, effort low.
- Scratch folders:
  - `C:\Users\AGV\AppData\Local\Temp\cf4-win-codex-2026-12-01\` for Codex alone;
  - `...\Temp\cf4-win-demo\run-*` for the demo.

| Run | What | Result |
|---|---|---|
| `runs/0-sandbox-probes.log` | `codex sandbox` with one command, each of the three sandboxes; then one `codex exec` turn under each | Elevated: no command runs (the runner pipe times out after 15 s). MXC and unelevated: `cmd /c echo` writes its file; `powershell.exe`, `pwsh.exe` and Codex's own `codex.exe` end at once with `0xC0000142`. Every `codex exec` turn: `apply_patch` "Failed to write file", PowerShell `-1073741502`, no file. Under unelevated, Codex still said "Created `hello.txt` containing `hi`." |
| `runs/0-codex-alone-in-a-terminal-mxc.txt` | Codex alone in a ConPTY terminal (the CF4-W1 probe), `-s workspace-write --enable prefer_mxc` | Idle, Working, Done at 15.8 s. The screen: "Failed to apply patch", then "Created hello.txt containing hi." No file anywhere |
| `runs/1-over-ssh.log` (`ANY_SESSION=1 LIMIT=240 scripts/demo-windows.sh codex`) | The demo through the board, Codex as Chief and worker, both `-a never -s workspace-write` | **DEMO FAILED: after 240 s, T-1 is waiting.** The Chief wrote T-1 and gave it to w1. w1 read it at 23 s and worked. At 187 s it asked the Chief: "I attempted to create hello.txt with apply_patch … both writes failed." The Chief answered; w1 tried again and reported the exact error; the Chief told it to report T-1 blocked. No file. Nothing was accepted. 42 processes started, 0 left. The board's messages are in `runs/1-over-ssh-messages.txt` |
| `runs/2-codex-refused-over-ssh.log` (`scripts/demo-windows.sh codex`) | The demo as it now is, over SSH | Stops at once, saying why, and prints the line to run in a PowerShell window on the desktop. Exit 3. Nothing started |
| `runs/3-pi-passed-script-error.log` | The Pi demo, first try of the changed script | The verdict passed in 22 s. The script then asked for w1's screen after its terminal had ended, and reported a failure. Fixed |
| `runs/4-pi-passed.log`, `runs/5-pi-passed.log` | The Pi demo with the changed script | **DEMO PASSED** in 26 s and 25 s; `hello.txt` is `68 69`; 11 processes, 0 left |
| (not kept whole; its verdict line below) | The Pi demo from main after the merge (`dce434a`: wire version 6, store layout 19, the Lead's finish and check) | **DEMO PASSED**: "T-1 is finished, hello.txt holds hi, and the Chief wrote to you after accepting it (m-4)". 11 processes, 0 left; no settings file changed |

**Settings files** (names and times only): none changed in any run. They were checked before and after each run, as in CF4-W2.

**Through the board, from the over-SSH run.** The worker terminal's reports, as the board showed them:

| When | w1 | T-1 |
|---|---|---|
| 14 s | started, "reports nothing" until idle | queued |
| 15 s | working (Codex starting) | |
| 17 s | idle | |
| 18 s | working | |
| 23 s | | working |
| 187 s | | waiting (its question) |
| 189 s | idle (turn ended) | |
| 204 s | working (the answer brought) | working |
| 228 s | | waiting |
| 230 s | idle (turn ended) | |

The Chief's terminal went the same way: working, then idle when its turn ended, each time it was brought something.

## Why it stalls: the cause

Codex's Windows sandbox puts what it runs on a private desktop of its own, in the window station of the logon that started Codex. **An SSH logon on Windows has no desktop: it runs in session 0, with a window station of its own.**

- Under the sandbox's token, a program that loads user32 can't start there:
  - PowerShell 5.1 and 7, which run every shell command the agent sends;
  - `codex.exe --codex-run-as-fs-helper`, which writes the files of `apply_patch`.
  - `cmd.exe`, which avoids user32, can.
- The elevated sandbox runs its runner as another user, and that runner never connects back.

The earlier stall (CF4-W1 `codex-live2`, still Working at 120 s) was this: the patch's write failed and the agent kept trying.

0.169 ignores `windows.sandbox_private_desktop=false`: "legacy Windows sandboxes always use a private desktop". `--enable prefer_mxc` selects MXC, but MXC fails the same way. 0.169 also warns that `prefer_mxc` is "under development".

## What changed

| Piece | Where |
|---|---|
| The demo takes a harness: `scripts/demo-windows.sh [pi\|codex]`. Pi stays the default and passes as before. For Codex its own arguments are `-a never -s workspace-write -c model_reasoning_effort=low` and the project's folder trusted for the launch as a TOML literal string | `scripts/demo-windows.sh`, `scripts/demo-windows.ps1` |
| With Codex, from a logon with no desktop (session 0), the demo stops at once with the reason and the line to run on the desktop. `ANY_SESSION=1` (`-AnySession`) runs it anyway | `scripts/demo-windows.ps1` |
| The demo now shows each change on the board as it happens (each member's status, each task's state), `hello.txt`'s bytes, and what each terminal still running shows | `scripts/demo-windows.ps1` |

Nothing in ConsensFlow's own code changed: no launch argument of ConsensFlow's makes Codex's sandbox work in session 0. The two that bear on it switch the person's sandbox choice, and neither helped:

- `windows.sandbox=unelevated`, the weaker kind;
- `prefer_mxc`.

## What is left

- **Run it from the desktop.** In a PowerShell window on zeewin2's desktop, after `scripts/demo-windows.sh codex` has copied everything:

  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Users\AGV\AppData\Local\Temp\cf4-win-demo\demo-windows.ps1" -Bin "C:/Users/AGV/AppData/Local/Temp/cf4-win-demo/bin" -Harness codex
  ```

  From SSH, the one way I know to reach the desktop's session is a scheduled task set to run only when the user is logged on, as AGV. It would be made, run once and deleted: a Task Scheduler entry for about two minutes. I did not make it. Whether Codex's elevated sandbox works at the desktop on this machine is not known. Before today its log names one sandboxed command, on 2026-10-02, and it does not log whether a command succeeded.
- **If it doesn't work at the desktop either,** Codex's own sandbox setup is the place: `codex sandbox setup` or Codex's desktop app. That changes the machine and is the person's to run.
- **On a logon with no desktop,** the board could say so when it starts a Codex team member, instead of the worker finding out by failing. Not built.
- **Codex says a write it never made succeeded.** It did so twice outside the board (`e2-unelevated`, `t1-mxc`). Through the board, the Chief reads the file itself, and the verdict compares its bytes.

## Done on zeewin2 outside the scratch folders

- **No setting, user, group, firewall rule or scheduled task was made or changed by me.**
- **Codex itself, on each sandboxed run, runs its "setup refresh".** In its log:
  - it grants read ACEs for its sandbox users on folders in `C:\Users\AGV` (today: `.claude.json` and `consensflow-build`);
  - it grants write ACEs on the run's own folder.

  It does this whenever it runs with its elevated sandbox on this machine. Earlier runs today did it too: CF4-W1's at 13:01.
- **One of those runs was a mistake of mine:** `codex sandbox windows --help`, which ran `windows --help` in the sandbox rather than printing help.
- **Read:** `~\.codex\.sandbox\sandbox.2026-12-01.log` (today's lines), the names and times of that folder's files, local user names, and process names and session ids. Not read: `config.toml`, `.sandbox-secrets`, and any process's command line.
