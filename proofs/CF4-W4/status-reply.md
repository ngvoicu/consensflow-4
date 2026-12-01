# The status answer through ConPTY on Windows (2026-12-01)

**The question:** Claude Code, Muse Code and `agy` ask their terminal a status question. On Windows they never heard the board's answer through ConPTY, so they reported nothing (CF4-W1). Where is the answer lost, and can it be carried?

**The answer:**
- **Where it was lost:** Windows' own ConPTY (the console host that ships with the system, `conhost.exe` 10.0.26100.1 on this machine) answers DA1 itself and drops the pane's answer to the status question.
- **What carries it:** Microsoft's newer ConPTY (`conpty.dll` with its `OpenConsole.exe`, 1.25.2603) passes both questions to the pane and both answers back, in order. portable-pty uses it when it sits beside the program.
- **With a real harness:**
  - Claude Code 2.1.329 reported its status through it, in a bare terminal and through ConsensFlow's own host, where the board showed it.
  - With Windows' own ConPTY, Claude Code reported nothing.
- **Not yet seen with a real harness:** idle, working and turn-ended (below).

## Where it ran

- **Machine:** `zeewin2`, Windows 11 Home 25H2, build 26200. Over SSH, the logon is in session 0, with no desktop.
- **Windows' own ConPTY:** `C:\Windows\System32\conhost.exe` 10.0.26100.1.
- **The newer ConPTY:** `conpty.dll` and `OpenConsole.exe` 1.25.2603.03002.
  - They are the copy Visual Studio Code keeps for its own terminal on that machine, copied into the scratch folders. Nothing was downloaded or installed.
  - The JetBrains IDEs and Android Studio on that machine ship the same pair.
- **Harnesses:**
  - Claude Code 2.1.329;
  - Muse Code 1.4.23 (`muse-bin-1.4.23-R8977.1.exe`);
  - `agy` 1.5.14.
- **Folders:** `%LOCALAPPDATA%\Temp\cf4-win-status-2026-12-01\` and `...\cf4-win-status-check\`, which are left in place.

## What ran

| Run | What | Result |
|---|---|---|
| `runs/1-control-question.txt` | A program (node) asks the status question and DA1 in one write, as Claude Code does, and writes down what reaches its input | **Windows' own:** only the console host's own DA1 reply, `ESC[?61;6;7;…c`. The pane saw the status question, answered it, and never saw DA1. **Newer:** `ESC]7501;?:states=idle,working,done,blocked,error:…BEL`, then the pane's own DA1 answer `ESC[?62;c`, in that order |
| `runs/2-claude-and-muse-in-a-terminal.txt` | Claude Code in a new scratch folder, in a cf-panes terminal (the CF4-W1 probe) | **Windows' own:** it asked, and reported nothing. **Newer:** its first report at 729 ms: `blocked`, `kind=permission`, `app=claude-code`, "trust this folder". The question was not answered, and no trust was saved |
| the same | Muse Code with `--trust-workspace --approval-mode never` | **Muse Code on Windows never asks the status question**, with either ConPTY (`osc7501=0`). It reported nothing, and no line was typed |
| `runs/3-claude-through-the-board.txt` | Claude Code as a project's Chief, through ConsensFlow's own host (`cf-host.exe` with the newer ConPTY beside it), over SSH | The board showed `chief claude blocked: trust this folder` 1 s after the Chief was written to. The board held its line ("its harness has not reported idle yet"), and typed nothing into the question. The host said: "terminals use the ConPTY beside this program …" |
| `runs/4-windows-tests-and-pi-demo.txt` | `scripts/windows-tests.sh`, then `scripts/demo-windows.sh pi`, both on the newer ConPTY | All 27 Windows tests pass. With Windows' own ConPTY, the new test fails, hearing only `ESC[?61;6;…c`. The Pi demo still passes, in 27 s, with 0 processes left |
| `runs/5-agy-and-muse-sign-in.txt` | One small turn each from the SSH logon | `agy`: "Authentication required", with a Google sign-in link. **It is not signed in from this logon**, and nothing was signed in. Muse Code: "ok" in 13 s |

No harness settings file changed in any run (names and times only), except `~\.claude.json`. Claude Code wrote it itself, once, at 21:11:33 as it started in the first Claude run.

## What changed

| Commit | What | Where |
|---|---|---|
| `cbebe0e` | Whether the newer ConPTY is beside the running program (`cf_panes::conpty::beside_this_program`). The host says at its start which ConPTY its terminals use, and when it is Windows' own, that Claude Code, Muse Code and agy will report no status. Two Windows tests: a program that asks hears the status answer before DA1's, failing with Windows' own ConPTY; and a line typed into a pane reaches its program, which the board's typed door for those three needs | `crates/cf-panes/src/conpty.rs`, `crates/cf-host/src/main.rs` |
| `b284534` | The Windows scripts put `conpty.dll` and `OpenConsole.exe` beside the programs. They come from `CONPTY_DIR` on the Mac, or else from Visual Studio Code's copy on that machine. `scripts/status-check-windows.sh <harness>` runs one harness in a terminal there, types one line once it reports idle, and prints what it reported. It also prints the line for the desktop | `scripts/windows-conpty.sh`, `demo-windows.sh`, `windows-tests.sh`, `status-check-windows.{sh,ps1}` |

The newer ConPTY is what Visual Studio Code and the JetBrains IDEs on that machine ship beside their own terminals.

## What is left

- **Shipping it:** ConsensFlow's Windows build is to carry Microsoft's `conpty.dll` and `OpenConsole.exe` beside `cf-host.exe`. They come from Microsoft's ConPTY package (`Microsoft.Windows.Console.ConPTY`, MIT), at a pinned version. Fetching that package is a download, which waits for the owner's yes. Until then, the scripts use a copy already on the machine.
- **Claude Code: idle, working, turn ended.** In a new folder its first report is its own trust question. Answering that saves trust in the person's settings, so it was not done.
  - On the Mac, Claude Code works in a worktree of a project the person trusts.
  - On Windows that needs the same, or the owner's yes to trust one scratch folder once.
  - About half a day, then one Chief→worker task, as the Pi and Codex demos do.
- **`agy`:** it asks beside DA1 as Claude Code does (`research/six-harness-probes-2026-11-26.md`), so the newer ConPTY should answer it. It is not signed in from an SSH logon.
  - The check runs from the desktop. The files are already on zeewin2:

    `powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Users\AGV\AppData\Local\Temp\cf4-win-status-check\status-check-windows.ps1" -Harness agy -Conpty beside`
  - Then a ConsensFlow demo with `agy`, about one day. Over SSH, PowerShell 5.1 strips the quotes inside `--settings` JSON, so the demo passes a settings file instead, as this check does.
- **Muse Code on Windows asks no status question at all.** No ConPTY can answer a question that isn't asked.
  - Its Mac build asks. No switch for it was found in its program.
  - This needs Muse Code's own change, or a way to make it report that is not yet known. That is not estimated.

## Not done

- Nothing was installed, signed in, or set up on zeewin2. No folder was trusted.
- The only files placed outside the scratch folders are copies of the two ConPTY files, in the demo's own folder (`%LOCALAPPDATA%\Temp\cf4-win-demo\bin`, and `\tests`).
