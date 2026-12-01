# A Chief gives one task to one worker on Windows (2026-12-01)

**The question:** on a real Windows machine, can a real Chief give one task to one worker and receive its result, with no click from the person?

**The answer: yes, with Pi as both.** Two live runs on zeewin2 passed: the Chief wrote T-1 and gave it to the worker; the worker wrote the file; the Chief read the file itself, accepted the result, and wrote to the person what was done and what it checked. A third run, stopped on purpose after 8 s, failed as it should and left nothing running.

## How to run it

From the Mac, with `mingw-w64` installed (Homebrew) and ssh to the Windows machine:

```sh
scripts/demo-windows.sh                      # the machine named zeewin2 in your ssh settings
WINDOWS_HOST=<ssh host> LIMIT=300 scripts/demo-windows.sh
```

It builds `cf-host.exe`, `cf4.exe` and `cf4-demo-verdict.exe` for 64-bit Windows, copies them and `scripts/demo-windows.ps1` to `%LOCALAPPDATA%\Temp\cf4-win-demo` on that machine, and runs the demo there. The verdict is `cf4-demo-verdict.exe`, with the same rules as on the Mac (since `3713eaf`), and the exit code is the verdict.
- **Pass:** T-1 is finished; `hello.txt` holds exactly the bytes of the word hi, with one line end after it or none; and the Chief wrote to the person after it accepted T-1. An earlier line of the Chief's does not count.
- **Fail at once:** T-1 was accepted with the file missing or wrong.
- **Fail when the time is up:** anything else.

**Which rules the runs below used.** Runs 1 to 3 used the script's own earlier rules: anything unread for the person passed as the Chief's word, and `hi` with a Windows line end passed. Those are the rules found to be fooled on the Mac. Runs 4 and 5 used the shared verdict.

Nothing is installed on the Windows machine. Pi uses the login it already has there.

The tests that hold on Windows run with `scripts/windows-tests.sh`: cf-base and cf-host whole, and the Windows tests of cf-process and cf-panes. All 24 pass on zeewin2.

## What ran

On `zeewin2`: Windows 11 Home, build 26200, x64, over SSH. Both team members were Pi 1.6 with `openai/gpt-5.6-luna` and `--no-session --thinking low`. Each run was a new folder under `C:\Users\AGV\AppData\Local\Temp\cf4-win-demo\`.

| Run | Verdict | What happened |
|---|---|---|
| `runs/1-passed.log` | **DEMO PASSED** | The Chief made T-1 and gave it to w1; w1 wrote `hello.txt`. The Chief wrote: "T-1 was completed and accepted. w1 wrote hello.txt directly with the single word hi; I read hello.txt myself and confirmed it contains exactly hi." 11 processes started, none left after the host stopped |
| `runs/2-passed.log` | **DEMO PASSED** in 25 s | The same. The Chief wrote: "w1 wrote hello.txt directly, and I checked the file myself: it contains exactly the single word hi." 11 processes, none left |
| `runs/3-failed-at-8s.log` | **DEMO FAILED** (`LIMIT=8`), exit 1 | "after 8 s, T-1 is not finished." Both terminals were ended in the middle of their turns; 9 processes, none left |
| `runs/4-passed-shared-verdict.log` | **DEMO PASSED** in 21 s, with the shared verdict, from main after the merge | The Chief wrote after accepting T-1: "T-1 was completed and accepted. w1 created hello.txt directly, and I checked the file myself: it contains exactly the single word hi." 11 processes, none left |
| `runs/5-failed-at-8s-shared-verdict.log` | see the file | `LIMIT=8` with the shared verdict: its failure exit through the script |

In all three runs, none of the harness settings files changed (`~\.pi\agent\settings.json`, `~\.codex\config.toml`, `~\.claude.json`, `~\.claude\settings.json`; names and times only). The demo knows what it started by the host's process tree, by number and start time; it reads no other process's command line.

## What it took

Each piece was proved by a test that failed on zeewin2 first, where one could be written. The test binaries were cross-built on the Mac and run there.

| Commit | Piece | Where |
|---|---|---|
| `f1b26ae` | The host and `cf4` reach each other through a named pipe on Windows, named from the socket's path, and the host is told the caller's process | `crates/cf-host/src/wire.rs` |
| `cc1e9c9` | A pane sees its program end: ConPTY keeps its output open until the pseudoconsole is closed, so a thread waits for the program and closes it | `crates/cf-panes/src/ending.rs` |
| `ebca061` | A terminal's program goes in a job of its own, with everything it starts. "Is this caller inside a team member's terminal" is answered from the job or by who started it. Closing a terminal ends the job | `crates/cf-process/src/windows.rs` |
| `230008e` | Programs found as Windows starts them (PATHEXT; npm's `pi.cmd`, not the shell script beside it); PATH joined with `;`; folders written `C:\…`, not `\\?\C:\…`; `cf4.exe` beside the host | `crates/cf-base/src/paths.rs` |
| `13d36b5` | A variable is found however its name is written: Windows sets `Path`, and no `PATH` was found, so no harness was | `crates/cf-base/src/env.rs` |
| `6c9c0fb` | The demo | `scripts/demo-windows.sh`, `scripts/demo-windows.ps1` |

## What is left

- **Only Pi was run.**
  - Codex reports its status through ConPTY (CF4-W1). Under its own `workspace-write` sandbox, though, it claimed a file it never wrote and kept working. It was not used here, and `danger-full-access` was not used.
  - Claude Code, Muse Code and `agy` wait for an answer to their status question, which ConPTY does not carry back to them (CF4-W1), so they would report nothing.
  - Devin was not tried.
- **Crash recovery is off on Windows.** Reading process identities is macOS-only. When the host ends, its jobs end everything its terminals started, but at the next start the agent is not told what was ended.
- **A narrow gap in the job.** A terminal's program is put in its job right after it starts. Anything it starts in that moment is found by who started it, and only while its starter lives. Nothing is asked to end on Windows: it is ended.
- **npm's `.cmd` shims run through `cmd.exe`.** An argument holding one of `& | < > ^ %` could be misread there. Pi's arguments hold none.
- **Not built for Windows:**
  - the window (`apps/desktop`);
  - an MSVC build on Windows itself or in CI;
  - the contract suite, which starts `/bin/sh` and stand-in harness scripts.

  The libraries and programs lint clean for `x86_64-pc-windows-gnu`. `--all-targets` stops in cf-engine's tests, which make Unix links.
