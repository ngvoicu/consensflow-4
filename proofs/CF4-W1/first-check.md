# The first native Windows check (2026-12-01)

**The question:** on a real Windows machine, does ConsensFlow 4's terminal layer get a real coding agent's idle, working and done reports through ConPTY?

**The answer: yes, from Pi and from Codex.** The reports arrived as bytes and cf-panes' own scanner read them; nothing was typed into the terminal. ConPTY has two gaps that matter for what comes next. A program's end is not seen. The board's answer to a harness's status question does not reach the program.

## Where it ran

- **The machine:** `zeewin2`, the laptop's Windows side, reached over SSH. Windows 11 Home, build 26200, x64. SSH lands in PowerShell 5.1, and the logon is elevated.
- **Folders:** everything ran in `C:\Users\AGV\AppData\Local\Temp\cf4-win-check-2026-12-01\`, which is left in place.
- **The probe:** `crates/cf-panes/examples/conpty_probe.rs`. It starts one program in a cf-panes terminal (portable-pty, which is ConPTY on Windows) and writes three files: every chunk of output with its time (`raw.log`), every status report cf-panes read (`status.log`), and the queries the pane answered (`summary.txt`).
  - It was cross-built on the Mac for `x86_64-pc-windows-gnu`, with Homebrew's `mingw-w64` installed on the Mac for it, and copied over.
  - Nothing was installed on the Windows laptop.
- **The runs:** each one's `summary.txt` and `status.log` are in `runs/`.

## What ran

| Run | What | What came back |
|---|---|---|
| `control-ps` | PowerShell writes the four reports by hand (working; idle with a message; done; blocked on a permission), then asks the status question | All four parsed, in order. The pane saw the question and answered it |
| `control-query` | node asks the status question, then records what reaches its input | Only conhost's own reply to a DA1 query reached node (`query-reply.out`). **The pane's answer did not reach the program** |
| `control-exit` | `cmd /c exit 3` | **The pane never saw the program end:** still alive after 12 s |
| Pi | `node <pi cli.js> --no-session --model openai/gpt-5.6-luna --thinking low "Write a file named hi.txt containing hi, then stop."`, with `PI_PROGRAM_STATUS=1` | Idle at 393 ms, Working at 483 ms, Done at 3,170 ms. `hi.txt` holds hi. Nothing typed |
| Codex | native `codex.exe --no-daemon --no-alt-screen -m gpt-5.6-luna -c model_reasoning_effort=low -a never -s danger-full-access -c projects={'<scratch>'={trust_level='trusted'}}`, same prompt | Idle at 1.3 s, Working at 1.4 s, Done at 6.4 s. `hi.txt` holds hi |
| Codex under `-s workspace-write` (`codex-live2`) | the same, with Codex's own sandbox on | Idle and Working arrived, and Codex printed that it added `hi.txt`. **No file was written,** and it was still Working at 120 s: Codex's own Windows sandbox, not ConPTY |

- **Logins:** before each live run, one non-interactive turn checked the harness's login from the SSH logon. Pi and Codex both passed.
- **Cleanup:** every process was checked gone after each run.
- **Settings files** (names and times only): Pi's `settings.json` changed once, during the interactive Pi run. Pi wrote it itself; no preference flag was passed. Codex's and Claude Code's did not change.

## What the two ConPTY gaps mean

- **No end is seen:** ConPTY keeps its output pipe open after the program ends, so the pane's read loop never gets to the program's exit. The pane has to wait on the program's own handle.
- **The answer does not arrive:** Claude Code, Muse Code and `agy` start reporting only after the board answers their status question (V0-02). On Windows they would report nothing. Pi, Codex and Devin report without asking. This is shown by the control run and was not run live with those three.

## What builds for Windows today

| Crate | `x86_64-pc-windows-msvc` | `x86_64-pc-windows-gnu` | What stops it |
|---|---|---|---|
| cf-base, cf-proto, cf-panes, cf-harness | builds | builds | – |
| cf-process | builds | builds | Its Unix parts have Windows stand-ins that know nothing. `tree.rs`'s `known`, `known_session_leader`, `is_under` and `end` answer None or Unknown, and `identity.rs` reads processes on the Mac only |
| cf-ledger, cf-engine | no: SQLite's C needs the Windows SDK's headers | builds | – |
| cf-host, cf4 | no | no | `tokio::net::UnixListener` and `UnixStream` (`server.rs`, `client.rs`) and `peer_cred` (`server.rs`). With stand-ins for those, both type-check with nothing else in the way |

Three things build but would not work on Windows:

- `find_program` in `cf-host/src/board.rs` looks for `/` and does not use `PATHEXT`, so it finds npm's extensionless `pi` shim, which Windows cannot start.
- The process stand-ins above.
- Hook commands are quoted for `sh`.

## The shortest path to a Windows Chief giving one task to one worker and getting its result

This is the command line, with Pi or Codex for both team members and no window.

| Piece | Where | Days |
|---|---|---|
| The host and `cf4` over a named pipe, with the caller's process id | `cf-host/src/server.rs`, `client.rs`, the socket paths | 1 |
| The pane sees its program end: wait on its handle, close the pseudoconsole | `cf-panes/src/pty.rs` | 0.5 |
| Windows process identity (parent chain and start time) and one Job Object per terminal. Without them every live terminal is "unknown", so the person's own `cf4` calls are refused while one runs | `cf-process/src/tree.rs` | 2 |
| Programs found with `PATHEXT`, Windows paths and npm's shims | `cf-host/src/board.rs` | 0.5 |
| Pi and Codex on Windows: Codex's trust value as a TOML literal, Codex's sandbox, the board's MCP server from each | `cf-harness` | 1 |
| A cross-build, a PowerShell demo script, one live run and what it finds | `scripts/` | 1.25 |

**About 6 to 8 days.** Not in it:

- Claude Code, Muse Code and `agy`: they need ConPTY's passthrough or another way to get the answer to them. That's 1 to 3 days, and it isn't known yet whether it can be done.
- Crash recovery on Windows.
- The window.

## Raw evidence

- **On the Mac:** `/private/tmp/claude-501/-Users-gabrielvoicu-Projects-ngvoicu-consensflow-4/85fed61a-9942-467e-a8dd-a78009282685/scratchpad/win/` (a scratch folder, and may be cleared). It has the compile logs, every run's `raw.log`, and the settings times.
- **On zeewin2:** the scratch folder above, with the probe and the scripts.
