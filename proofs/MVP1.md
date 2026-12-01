# MVP1: a real project for a day, from the desktop app (checklist, kept up to date)

The owner, 2026-12-01: "For MVP1, I want to run a real project for a day entirely from the desktop app on Mac or Windows. I can set up the team in a plain folder, brief a Lead, choose 'do with your own hands' or delegate, route work by role and tier, handle questions and approvals, send work back, and reopen the app with its history and pending work intact." The owner's words are kept in `.specs/inputs/coordination/owner-2026-12-01-mvp1.txt`.

✅ shown with real agents (the run is linked) · ◐ partly, or on an earlier build · ✗ not yet, with what blocks it

Last updated 2026-12-01, at `98b29a7`.

## 1. The day, from the app

| | Mac | Windows |
|---|---|---|
| Open the app | ✅ `scripts/app.sh` builds and opens it on your own home ([picture](LEAD/app/pictures/app-opened-by-scripts-app-sh.png)) | ✗ **The app is not built for Windows.** Only the host and `cf4` are (cross-built). Blocks every Windows row below that says "from the app" |
| Set up the team in a plain folder | ✅ New project: no Chief, one to three leads, workers ([solo](LEAD/app/runs/solo.log), [three leads](LEAD/app/runs/three-leads.log)). The form ran in the window's pages in a test browser; the built app shows the same pages | ✗ no app. From the command line: ✅ a Chief and a worker on Pi and on Codex ([W2](CF4-W2/chief-and-worker.md), [W3](CF4-W3/codex-sandbox.md)) |
| Brief a Lead | ✅ typed into the lead's terminal ([solo](LEAD/app/runs/solo.log)) | ✗ no app; no lead run on Windows yet |
| Do with your own hands, or delegate | ✅ both ([solo](LEAD/app/runs/solo.log) delegates, [solo2](LEAD/app/runs/solo2.log) does it itself); a switch on the lead's terminal, told once per change (stand-in test) | ✗ no app |
| Route work by role and tier | ✗ **Not built.** The board knows roles (Chief, lead, worker), and the coordinator names the worker itself. ConsensFlow 3's tiers (critical, complex, standard, light for every role, with the coordinator choosing the tier and the board choosing the member) are not in ConsensFlow 4 | ✗ the same |
| Questions | ✅ a worker's question to its lead, answered by that lead ([three leads](LEAD/app/runs/three-leads.log)). ◐ a lead's question to the Chief or to you: stand-in tests only. ◐ answering from the window's inbox: built, not run today | ✅ from the command line, not the app: a Pi worker's question, answered by a Pi Chief, 2 runs ([W5](CF4-W5/conpty-and-e2e.md)). ◐ a Codex worker's questions over SSH, in a run that failed for a sandbox reason ([W3 run 1](CF4-W3/runs/1-over-ssh-messages.txt)) |
| Approvals (a harness's permission prompt) | ◐ the board shows "Waiting for you" and holds back what would type into it, and you answer in the terminal. Not run today | ◐ Claude Code's trust question was shown as waiting, through the board, with ConsensFlow 3's ConPTY files ([W5 run 2](CF4-W5/runs/2-claude-through-the-host.txt)). Board approvals are not built: the end-to-end script marks the step and passes over it |
| Send work back | ✅ the Chief sent a defect to a lead and checked the fix, 5 runs on Pi ([proof](LEAD/finish-and-check.md)). ◐ you sending back from a feature's drawer: built and tested, not run live | ✅ from the command line, not the app: a Pi Chief found a wrong file planted before it read the result, sent it back, and accepted the correction after reading it, 2 runs ([W5](CF4-W5/conpty-and-e2e.md)) |
| Reopen the app with history and pending work | ◐ Close, Quit, Reopen, Resume and a killed host, in the built app, with a Chief and a worker ([CF4-17](CF4-17/app-close-reopen-resume.md)). Two leads and no Chief across a killed host: both back with one Resume (one holding nothing, ready to brief), a lead in its own conversation, what you wrote while paused waiting, a worker mid-task going on: stand-in test only (`a_project_with_leads_and_no_chief_comes_back_whole_after_a_host_that_was_killed`) | ✗ no app. From the command line: ✅ the host stopped and started again, the project resumed, its task and every message as they were, and the Pi Chief back in its own conversation (it recalled the word it had given), 2 runs ([W5](CF4-W5/conpty-and-e2e.md)) |

## 2. Each harness: assignment, question and answer, file change, send-back, verified correction

| | Mac | Windows |
|---|---|---|
| **Pi** | ✅ assignment, file, send-back, verified correction ([Lead demo, 5 runs](LEAD/finish-and-check.md)) · ✅ question and answer ([three leads](LEAD/app/runs/three-leads.log)) | ✅ all five in one run, from the command line: assignment, question and answer, file change, send-back of a wrong file, verified correction; and reopened with history. 2 runs, 49 s and 48 s ([W5 run 3](CF4-W5/runs/3-e2e-pi-passed.log), [run 4](CF4-W5/runs/4-e2e-pi-passed.log)) |
| **Codex** | ✅ assignment, file, send-back, verified correction ([two-feature Lead demo on Codex](LEAD/runs/codex-1-passed.log)) · ✅ question and answer ([three leads](LEAD/app/runs/three-leads.log)) | ✅ assignment, file change, from the desktop ([W3 run 6](CF4-W3/runs/6-codex-desktop-passed.txt)) · ✅ question and answer over SSH ([W3 run 1](CF4-W3/runs/1-over-ssh-messages.txt)) · ✗ send-back, correction. Over SSH its sandbox writes nothing; from the desktop it works |
| **Claude Code** | ◐ assignment, file, send-back and correction passed on 2026-11-29, on the board as it then was, with a copy per task and git ([CF4-17](CF4-17/answer.md)) · ✗ question and answer · to be run again on today's board | ◐ with ConsensFlow 3's pinned ConPTY files beside the host, its first report reaches the board: "blocked: trust this folder", at 1 s ([W5 run 1](CF4-W5/runs/1-claude-in-a-terminal.txt), [run 2](CF4-W5/runs/2-claude-through-the-host.txt)) · ✗ idle, working, turn ended and the rest. **Blocked:** a folder it trusts, which only you can make (one line on the desktop, in `scripts/e2e-windows.sh`); then `scripts/e2e-windows.sh claude`, about an hour |
| **Devin** | ◐ as Claude Code, 2026-11-29 · ✗ question and answer | ✗ not tried |
| **Muse Code** | ◐ as Claude Code, 2026-11-29 · ✗ question and answer | ✗ **Blocked:** on Windows, Muse Code never asks the status question, with either ConPTY. It needs a Muse change or another way to report; no estimate |
| **agy** | ◐ as Claude Code, 2026-11-29 · ✗ question and answer | ✗ **Blocked:** a sign-in on the desktop first, then about a day ([W4](CF4-W4/status-reply.md)) |

A run that shows all five items for one harness in one project, on today's board, is still to be written: one live test per harness (worker and coordinator on that harness, with a planted defect), run on each OS.

## 3. One mixed-harness project with three Leads

| | Mac | Windows |
|---|---|---|
| Three leads, mixed harnesses, a shared worker's question reaching the right lead | ✅ lead1 Pi, lead2 Codex, lead3 Pi, w1 Pi, w2 Codex: w1 worked for lead3 and then lead1, and each question went to the lead that gave the task ([three leads](LEAD/app/runs/three-leads.log), [board](LEAD/app/pictures/three-leads-board.png)) | ✗ no app. From the command line it could run with Pi and Codex on the desktop; not run |

## What blocks a full day

1. **Windows has no app.** The desktop app is built for the Mac only.
2. **Routing by role and tier is not built.**
3. **A busy worker** (your yes of 2026-12-01): a task given to a worker that holds another now waits in line and goes to it, in order, when its task is accepted. Seen once with real agents: a Pi lead gave two tasks to one Pi worker at once, and the second waited "in line" until the first was accepted ([run](LEAD/app/runs/a-task-in-line.log)). Not yet seen across several leads.
4. **The six-harness matrix on today's board.** Only Pi and Codex have shown all five items today, and only on the Mac.
5. **Windows harnesses:**
   - Claude Code: a folder you have trusted in it (the ConPTY files now ship: ConsensFlow 3's pin, hash-checked);
   - agy: a sign-in;
   - Muse Code: no status question;
   - Devin: untried.
6. **Not run live today:**
   - you answering a question or an approval from the window;
   - you sending a feature back from its drawer;
   - reopening the app with leads mid-work.
7. **The app is built from source** (`scripts/app.sh`), unsigned. A store from an earlier build of this alpha is refused, not read.
