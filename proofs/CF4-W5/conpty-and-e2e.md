# ConsensFlow 3's ConPTY on Windows, and the end-to-end scenario (2026-12-01)

The owner: "Yes to using CF3's pinned, hash-verified Microsoft ConPTY package. On Windows, rerun Claude with those exact files, then use the same end-to-end scenario to start filling the checklist."

## The ConPTY files

`crates/cf-conpty` takes `Microsoft.Windows.Console.ConPTY` **1.25.260930003**, ConsensFlow 3's pin, SHA-256 `02b07b349af66d801159bdf9e440d4a1ce78bb951f37fc8609731665afdae7ee`, as ConsensFlow 3 does (its `cargo xtask conpty`):

- **Checked before use:** the package's SHA-256 is checked before anything in it is used, and again each time it is used.
- **What goes beside `cf-host.exe`:** `conpty.dll` (from `runtimes/win-x64/native/`), `OpenConsole.exe` (from `build/native/runtimes/x64/`), and Microsoft's MIT licence as `OpenConsole-LICENSE.txt`.
- **Where it comes from:** the package is kept in `.cache/conpty` (not in git). When the cache lacks it, it is copied from a ConsensFlow 3 checkout beside this one, used only when its SHA-256 is the pin's; this run was seeded that way, and nothing was downloaded. Otherwise it is fetched from nuget.org.
- **What is refused:** a cached package that was cut short or changed is taken again. A package taken that is not the pinned one is refused, and nothing in it is used.

Tests: `cargo test -p cf-conpty` (6). The three hash tests failed first, against a `prepare` that checked nothing.

As shipped:

| File | SHA-256 |
|---|---|
| `conpty.dll` | `feeef341d891643c62d30b6b07800bc70f0bc148f44cb8c3bee84aa557ae805a` |
| `OpenConsole.exe` | `3d66b23d0a71bb8eed2b77edc8b9df9bf54ce6c8fb74c863a30e760997f80586` |

`scripts/windows-conpty.sh` (used by `demo-windows.sh`, `status-check-windows.sh`, `windows-tests.sh` and `e2e-windows.sh`) now puts these files beside the host. It no longer borrows Visual Studio Code's copy, which was a preview build (1.25.260303002-preview).

## Claude Code with those files

On zeewin2: Windows 11 build 26200, session 0 over SSH. Claude Code 2.1.329.

| Run | Where | What reached the board |
|---|---|---|
| `runs/1-claude-in-a-terminal.txt` | a bare terminal (the probe) | "blocked: trust this folder", at 1.9 s. Both questions were answered: status (osc7501=1) and DA1 (da1=2) |
| `runs/2-claude-through-the-host.txt` | ConsensFlow's host, Claude Code as a Chief | "blocked: trust this folder", at 1 s. The host said its terminals use the ConPTY beside it |

| Report | Seen |
|---|---|
| blocked (its trust question) | yes |
| idle | no |
| working | no |
| turn ended | no |

The trust question was not answered, because that would save the folder's trust in Claude Code's own settings. No settings file changed in either run.

**To go further,** Claude Code needs a folder you trust, made once on the Windows desktop:

```
mkdir "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; cd "$env:LOCALAPPDATA\Temp\cf4-claude-trusted"; claude
```

Choose "Yes, I trust this folder", then `/exit`. Then `scripts/e2e-windows.sh claude` runs the scenario below in that folder.

## The end-to-end scenario

```sh
scripts/e2e-windows.sh          # Pi
scripts/e2e-windows.sh claude   # Claude Code, in the folder you trusted
```

A Chief and a worker on one harness, in a plain folder, with no click. Each step is checked from the board's own record (`cf4 messages --all`, `cf4 board`) and the folder:

1. **Assignment:** the Chief gives T-1 to w1.
2. **Question and answer:** w1 asks which word to write, and the Chief answers.
3. **File change:** the Chief is stopped (away), and w1 writes hello.txt and reports.
4. **Board approval of the handoff:** marked, and passed over. Board approvals are not built yet.
5. **Send-back of a wrong file:** the script makes hello.txt `hi!` before the Chief reads the result, then starts the Chief again. The Chief must send T-1 back.
6. **Verified correction:** w1 reports again, and the Chief reads hello.txt, accepts, and tells you. The file must be exactly `hi`, with one line end or none.
7. **Reopen with history:**
   - the host is stopped and a new one started on the same home, and the project is resumed;
   - the tasks and every message must be as they were;
   - the Chief must not be on a new conversation, and asked what word it gave w1, without reading anything, it says "hi".

| Run | Harness | Verdict | Time |
|---|---|---|---|
| `runs/3-e2e-pi-passed.log` | Pi (`openai/gpt-5.6-luna`, `--thinking low`) | **E2E PASSED**, steps 1–3 and 5–7; step 4 not built | 49 s |
| `runs/4-e2e-pi-passed.log` | the same | **E2E PASSED** | 48 s |

In both runs:
- The Chief's send-back named the defect itself: "hello.txt contains `hi!` with an exclamation mark, but it must contain exactly the single word `hi`".
- 22 processes started and none were left running.
- No harness settings file changed.

Pi kept its sessions in its own folder for the Chief to come back to, so this run does not pass `--no-session`, unlike the demo.

The Pi demo (`scripts/demo-windows.sh pi`) also passed with these files beside the host.

## What is left

- **Claude Code:** idle, working, turn-ended and the scenario need the trusted folder above; then about an hour.
- **agy:** a sign-in on the desktop first, then about a day.
- **Muse Code:** it never asks the status question on Windows. That needs a Muse change or another way to report; no estimate.
- **Devin:** untried.
- **Codex:** the scenario from the desktop. Over SSH, Codex's sandbox writes nothing (CF4-W3). About an hour, once `e2e-windows.ps1` takes Codex the way `demo-windows.ps1` does.
- **The app on Windows:** not built.
- **Board approvals:** step 4, once they are built (the Mac side).
