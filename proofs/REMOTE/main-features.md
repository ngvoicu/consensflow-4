# The main features in remote host mode (CAND-26, 2026-12-03)

You said yes to testing the main features with the window on one machine and the host on another. Until now only the spike had run that way ([spike](mac-window-windows-host.md)).

**Verdict: every main feature works with the window on this Mac and the host on zeewin2 (Windows 11).**
- **The 12-step run:** 12 of 12.
- **The whole-team run:** 8 of 8.
- **Both passed first time,** built at `c4c0707`.

## How it runs

`REMOTE_HOST=zeewin2 scripts/app-run.sh pi` (and `SCENARIO=team`), through [scripts/app-run-remote.sh](../../scripts/app-run-remote.sh):

```
Mac window ──Unix socket──▶ cf4 remote ──one ssh per connection──▶ cf4 relay (on Windows) ──named pipe──▶ cf-host (on Windows)
```

| Where | What |
|---|---|
| **This Mac** | **The window**, the same test build the Mac's own runs use, driven through its test door. It is started with `CF4_SOCKET` at the socket `cf4 remote` serves, and with no host program beside it or named, so it cannot start a host of its own. `cf4 remote` itself also runs here |
| **zeewin2** | **The host, the project folder and every team member's terminal** (Pi, `openai/gpt-5.6-luna` at `low`). Also `cf4 relay`, one for each connection |

**The run itself starts the far host.** Remote mode has no way yet to start the host on the other machine. Each time the window opens and no host answers there, the run starts one through WMI, as the spike did, after both restarts too. The host runs in session 0, which needs no desktop. Every look the run takes at the board goes through `cf4` on Windows, as a person there would.

**Proof it really was remote.** At each of the three openings of each run, no `cf-host` on this Mac held a socket of the run, and the host was a process on zeewin2 ([where.txt](../CANDIDATE/runs/remote-app-run-pi/where.txt)). Also at each opening, this Mac's `cf4`, through the remote socket, gave the same project list as `cf4` on Windows, byte for byte. At the end nothing of the run was left running: none of its programs on zeewin2, and `cf4 remote` ended on the Mac.

## The 12-step run ([record](../CANDIDATE/runs/remote-app-run-pi/))

| Step | What happened |
|---|---|
| 1 | A Lead and a standard worker made in the Mac window's New project form, the model picked from Pi's list as read on Windows ("47 listed"), the project folder typed as Windows writes it |
| 2 to 4 | lead1 asked you the word. **The Mac window quit and the far host stopped, with the question waiting.** Opened again, it still waited, and was answered in the inbox |
| 5 to 8 | lead1 gave the writing to w1 by role and tier, finished T-1, took the wrong file back from the card, and finished the correction, which you checked from the card |
| 9 | Closed, quit, stopped, opened again: the messages the same byte for byte, T-1 still checked, lead1 still on its model |
| 10 | lead1 remembered without tools: "You chose “hi”; the defect was an exclamation mark after it." Its conversation was taken up on Windows across both restarts |
| 11 | No harness question in any terminal |
| 12 | **Switch from lead1's card**, from `low` to `off`: the new conversation took the hand-over, and `cf4 history` tells the earlier one |

## The whole team ([record](../CANDIDATE/runs/remote-team/))

`SCENARIO=team`: a Chief, two leads and two workers, all on Pi, made in the Mac window. They built a small Python package of two features, from one brief typed into the Chief's terminal in the Mac window.

| Step | What happened |
|---|---|
| W2 | The Chief asked you the package's name; answered in the inbox |
| W3 | The Chief gave each lead a feature, and each lead gave its tasks out |
| W4 | **Restarted with six tasks in flight** under both leads. Opened again: paused, nothing written for 10 s, every message the same byte for byte. Then resumed |
| W5, W6 | Both features finished and checked by the Chief. The package does what was asked, and the team's 7 tests pass |
| W7 | Over all 39 messages: each of the 7 questions went to whoever gave its task, each answer came back, and there was a question at every hop |
| W8 | Closed, quit, stopped and opened again: the 39 messages, the tasks and the team the same |

**Settings files on zeewin2:** each kept its time, in both runs.

## Findings

- **With the far host stopped, this Mac's `cf4` through the remote socket says** "cf4: no ConsensFlow host is running on /tmp/…/remote.sock" ([its words](../CANDIDATE/runs/remote-app-run-pi/remote-with-host-down-2.txt)). That is right, but it names the local socket, not zeewin2, and a person would not know to look there.
- **Nothing starts the far host but the run.** A person would have to start `cf-host.exe` on Windows by hand, as the spike said. This is the first thing the "Add machine by ssh" feature needs ([spike](mac-window-windows-host.md#what-it-would-take-as-a-product-feature)).
- **Everything else is as the spike found:**
  - one ssh per connection, so each `cf4` command from the Mac pays for starting ssh;
  - the project folder is typed as the far machine writes it;
  - the far `cf4`'s path is typed into `cf4 remote`'s command.

## What these runs do not show

- **Losing ssh in the middle of the run.** The spike killed the ssh under an open window and the window asked again by itself. These runs did not.
- **Other harnesses on the far host.** Only Pi ran there: it is the one harness these Windows runs use.
- **The three-Lead scenario remotely.** It ran on Windows in the Windows window ([three leads](../CANDIDATE/three-leads.md), its "On Windows" section). Its parts are covered here: a restart while your question waits (step 3), shared workers and several leads (W3 to W7).
- **A Mac host with a Windows window,** or two Macs.
