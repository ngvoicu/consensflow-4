# CF4-17 — Seats come back

**A project opens paused after the host was stopped or killed; one Resume brings back the Chief and each worker with unfinished work; a seat the person stopped stays stopped. On Claude Code, Pi and Codex a worker comes back to its own conversation: seen live through a host killed in the middle of the worker's command. Not built yet: the same on Devin, Muse Code and `agy`; ending what a killed host's terminal left running, which Codex and Devin need; Resume and Close in the window. Not looked at by a member who did not write it.**

The third piece of step 6, under way. Run on 2026-11-29 on macOS 27.0.1, at `0d8b557`. Written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** a script of mine, read-only unless it says otherwise; **[inf]** my inference.

## Run it

```sh
cargo test -p cf4 --test contract -- a_project_opens_paused        # the three sentences, on the stand-in
cargo test -p cf4 --test contract live_resume_pi -- --ignored --nocapture --exact   # live, on your login
```

The first kills a host that is a process of its own, opens another on the same store, and resumes. The second does it with a real Pi worker; put `claude` for `pi`.

## What the owner asked, and what is so

His words, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and each worker with unfinished work, in their own conversations. A seat I explicitly stopped stays stopped." And when it is done: "kill the host while a worker command is running, reopen, press Resume, and verify that the worker continues its task in the same conversation, the old command is gone, and an unrelated session stays running", "on all six".

| He asked | What is so |
|---|---|
| Projects reopen paused | Every project the store holds when a host opens it is paused for that run: no seat is started for what is unread, nobody is told that a seat was not reached, and the board and each seat's line say so [test] |
| One Resume brings back the Chief and each worker with unfinished work | `cf4 project resume`: the person's Start for each seat that has somewhere to work and that they did not stop. A worker in the middle of its task is written one line and reads its task with it [test] |
| In their own conversations | On Claude Code, Pi and Codex [test] [live]. On the other three each start is still a new conversation |
| A seat I stopped stays stopped | So [test] |
| The old command is gone | On Claude Code and Pi it goes with the host (0 left, each run) [live]. On Codex it was still running after the host was killed and after the worker had come back [live]; on Devin it is left too [probe]. Nothing ends it yet |
| An unrelated session stays running | Nothing ends any process yet, so nothing unrelated is touched. To be shown when the ender is built |
| Press Resume | `cf4 project resume` and `cf4 project close`. The window has no such button yet |

## How it is built

- **Paused** is kept for one run of the host and nowhere else: a host that is started again opens every project paused; a project added in the run is open [test].
- **Close** ends the project's terminals and pauses it. No seat is marked as stopped, and nobody is told that a terminal ended in the middle of a task [test].
- **The conversation** a launch is to be in is given to its harness's adapter: a new one under a name the host made, or an earlier one to take up. Its name is written down (store layout 12) once the harness has reported idle: the seat's own for the Chief, the task's for a worker; forgotten when the task is accepted and when the seat is changed [test].
- **A seat whose own arguments already say which conversation** (Claude Code's `--resume`, `--continue`, `--session-id` …; Pi's `--no-session`, `--session` …, each list from the harness's own `--help`) gets none added [test].
- **Claude Code:** `--session-id <uuid>` as it starts, `--resume <uuid>` to come back. **Pi:** `--session-id <id>` both times. **Codex** names its own session; the board hears the name with the agent's first call and writes it down then; it is taken up with Codex's own `resume <thread>` [test] [live].
- **A conversation that cannot be taken up:** Claude Code ends at once when asked to resume a name it has no conversation for [probe: one that never had a turn: "No conversation found with session ID"]. A terminal that was started to take a conversation up and ended before it got as far as idle is started once more on a new conversation, and its line says so; it is not counted as a start that failed [test]. Pi takes up a conversation that never had a turn [probe].

## Live: a real worker through a killed host

`live_resume_<harness>`, Pi and Claude Code at `faa79d5`, Codex at `0d8b557`, each on the first run. The worker is told a word that is written nowhere and asked to run a long command; the host (a process of its own) is killed while it runs; a new host opens the store, paused; one Resume; the worker is asked to write the word.

| Harness | The word after it came back | Taken up, or started anew | Of its command, left after the host was killed |
|---|---|---|---|
| Pi | mango | taken up | 0 |
| Claude Code | mango | taken up | 0 |
| Codex | mango | taken up | 1, still running when the worker had finished; the test ended it |

Settings files, by their times (names and times only; nothing read): `~/.claude.json` changed during the runs, as it does whenever this session, which is itself Claude Code, writes it. No other settings file of the six harnesses changed.

## What a killed host leaves, and what proves whose it is

Checked before any of the ending is built [probe: `leftover.sh`, `leftover2.sh`; Codex and Devin; each with the same harness started by hand in the same folder beside it].

- **On Codex and Devin the agent's running command outlives the host and the harness.** It is in a session and a process group of its own, has no terminal, and gets launchd for a parent. Nothing was left in the session the terminal's own program began.
- **Nothing on such a leftover says whose it is** to a host that comes later: not its session, its group, its folder (the seat's folder; for the Chief that is the person's own project), its name or its start time. A mark in its environment cannot be read either: macOS gives another process the arguments of a program of its own (`/bin/sleep`, `/bin/sh`, `/bin/bash`, `/usr/bin/tail`) and not its variables.
- **What the system itself keeps does:** each process has a unique id that is never reused in a boot, and keeps the unique id of whoever started it and the version of whoever forked it after that one is dead. On Codex the leftover names the terminal's own program; on Devin a helper of Devin's that is there from the start, before any turn. Neither program's version changed after launch.
- **The rule to be built is ConsensFlow 3's, unchanged** (its design D5, `owned-process-identity.md`): a process is the seat's when the host that is gone wrote its unique id down and it still runs, or when it names, as its starter or its forker, an identity that was written down. Written down with the boot's id; signalled only by number and version together; nothing ended on a name, a folder, a session or a start time. Where it cannot be proved, the process is left alone, the seat stays paused, and the reason is shown.

## Not done

- **Devin, Muse Code, `agy`:** each start is a new conversation. Their names are learnt after the launch, each its own way (probed on 2026-11-29; in the spec).
- **Ending what a killed host left,** and with it "an unrelated session stays running" and "uncertain: left alone, paused, reason shown".
- **The window:** no Resume, no Close, no "paused".
- **An old terminal's request after its replacement started** is not refused yet.
- **A read whose answer was lost, across a terminal or host that died.**
- **Seen on the stand-in only:** the Chief coming back to its conversation (the live run brings back a worker).
- **Not looked at** by a member who did not write it.
