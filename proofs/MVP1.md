# MVP1: a real project for a day, from the desktop app (checklist, kept up to date)

The owner, 2026-12-01: "For MVP1, I want to run a real project for a day entirely from the desktop app on Mac or Windows. I can set up the team in a plain folder, brief a Lead, choose 'do with your own hands' or delegate, route work by role and tier, handle questions and approvals, send work back, and reopen the app with its history and pending work intact." The owner's words are kept in `.specs/inputs/coordination/owner-2026-12-01-mvp1.txt`.

On 2026-12-02 he added: "Keep desktop and CLI results separate in the MVP checklist so we can see exactly what I can use on each platform."

**Marks:**
- ✅ shown with real agents (the run is linked)
- ◐ partly: on an earlier build, or with the stand-in harness only
- ✗ not yet, with what blocks it

**The four columns:**
- **The app** is the built ConsensFlow 4 window: you click and type in it.
- **The command line** is the host with `cf4` in a terminal, with no window.

What a column shows is what you can do on that platform, that way, today. The app runs scripted by its test door (`scripts/app-run.sh`), which presses only what a person could press. They were run in a build that has the door; the build you run (`scripts/app.sh`) has none, and is the same code otherwise.

Last updated 2026-12-02, after the models and no-arguments runs.

## 1. The day

| | Mac: the app | Mac: the command line | Windows: the app | Windows: the command line |
|---|---|---|---|---|
| **Start it** | ✅ `scripts/app.sh` builds it and opens it on your home | ✅ `cf-host` and `cf4` (`cargo build`) | ◐ `cf-desktop.exe` is cross-built here with its pages inside, and copied to zeewin2 beside `cf-host.exe` and `cf4.exe`; there is no installer. It opens on the desktop, not over ssh (session 0). The test opens it through a small agent there ([W6](CF4-W6/windows-app.md)). Started by itself, it would not have found `cf-host.exe` beside it: fixed in `b7c321e`, not yet seen live | ✅ cross-built `cf-host.exe` and `cf4.exe`, with Microsoft's console host pinned and hash-checked beside them ([W5](CF4-W5/conpty-and-e2e.md)) |
| **The team in a plain folder** | ✅ New project: no Chief, a Lead, a standard worker, each on a model and effort picked from its harness's own list, with no arguments typed; human approval from Project settings ([models and no arguments](TEAM/models-and-dont-ask.md)) | ✅ `cf4 project add`, `cf4 team add … --role … --tier … --model … --effort …`, checked against the harness's list (`cf4 models <harness>`) ([reviewer by tier](LEAD/app/runs/reviewer-by-tier.txt)) | ✅ New project on the Windows desktop: no Chief, a Pi Lead, a standard worker, on `openai/gpt-5.6-luna` at `low` picked from Pi's list read there, no arguments; human approval from Project settings ([Windows Pi run with the picker](CF4-W6/windows-app.md#the-pi-scenario-with-the-model-picker-the-window-finding-its-own-host-13-of-13-2026-12-02)) | ✅ a Chief and a worker on Pi and on Codex ([W2](CF4-W2/chief-and-worker.md), [W3](CF4-W3/codex-sandbox.md)) |
| **Brief a Lead** | ✅ typed into its terminal in the window ([complete Pi run](LEAD/app/complete-pi-run.md)) | ✅ `cf4 say lead1 …` ([Lead demo](LEAD/finish-and-check.md)) | ✅ typed into its terminal in the window ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✗ no Lead run on Windows yet; a Chief briefed with `cf4 say` ✅ ([W5](CF4-W5/conpty-and-e2e.md)) |
| **Own hands, or delegate** | ◐ both, in the window's pages run in a browser, not the built window ([solo, solo2](LEAD/app/from-the-window.md)); the switch on a Lead's terminal | ◐ `cf4 team hands lead1 on\|off`: stand-in only (contract test) · ✅ delegate, live ([Lead demo](LEAD/finish-and-check.md)) | ◐ delegate ✅ ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)); own hands not run on Windows | ✗ |
| **Route work by role and tier** | ✅ tiers chosen in New project; a Pi Lead gave both its tasks by tier ([run 3](LEAD/app/complete-pi-run.md)); New task gives by role and tier | ✅ `cf4 task new … --tier --role`; a Pi reviewer given a review by tier went to the nearest tier held, found the planted `hi!`, changed nothing ([record](LEAD/app/runs/reviewer-by-tier.txt)) | ✅ the Pi Lead gave both its tasks by role and tier ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✗ not run on Windows; the host and `cf4` have it |
| **Questions** | ✅ a Lead's question to you, answered in the window's inbox ([complete Pi run](LEAD/app/complete-pi-run.md)) | ◐ `cf4 inbox`, `cf4 answer`; a worker's question to its lead, answered by that lead, was run in the window's pages ([three leads](LEAD/app/runs/three-leads.log)), not from the command line | ✅ the Lead's question to you, answered in the window's inbox ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✅ a Pi worker's question, answered by a Pi Chief, 2 runs ([W5](CF4-W5/conpty-and-e2e.md)) |
| **Board approvals** (what team members write to each other waits for you) | ✅ each handoff and result approved in For you → Review; yours never waited ([complete Pi run](LEAD/app/complete-pi-run.md)) | ◐ `cf4 approvals`, `cf4 approve`, `cf4 decline`: stand-in only (contract test) | ✅ each handoff and result approved in For you → Review ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✅ w1's result waited for you (`cf4 approvals`) and was approved (`cf4 approve`), on today's build ([run](CF4-W6/runs/e2e-pi-with-approval-passed.log)) |
| **A harness's permission prompt** | ✅ Every team member now starts without asking, in its harness's own mode: no harness question in the Pi, Codex, Muse Code and Devin runs ([models and no arguments](TEAM/models-and-dont-ask.md)). One that still comes, such as Claude Code's question to trust a folder, has its own strip in For you; earlier, with Claude Code told to ask, its 3 prompts were answered in its terminal ([each harness](LEAD/app/app-run-each-harness.md)) | ◐ the board shows the member "blocked"; you answer in its terminal (`cf4 screen` shows it) | ✗ not shown on Windows: Pi asks none, and no other harness ran in the window | ◐ Claude Code's trust question shown as waiting, through the board ([W5 run 2](CF4-W5/runs/2-claude-through-the-host.txt)) |
| **Send work back** | ✅ from a feature's card, then the check recorded ([complete Pi run](LEAD/app/complete-pi-run.md)) | ✅ `cf4 task rework`, `cf4 task check`; the Chief sent a defect to a Lead and checked the fix, 5 runs ([Lead demo](LEAD/finish-and-check.md)) | ✅ from the feature's card, then the check recorded ([Windows Pi run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✅ a Pi Chief sent back a planted wrong file and accepted the correction, 2 runs ([W5](CF4-W5/conpty-and-e2e.md)) |
| **Reopen with history and pending work** | ✅ the app quit and the host stopped with an approval waiting, which still waited when it opened; then closed, quit, stopped, opened: 9 messages the same byte for byte, the Lead recalling them ([complete Pi run](LEAD/app/complete-pi-run.md)) | ◐ `cf4 host stop`, start, `cf4 project resume`: the store and its messages come back whole ([store upgrade](LEAD/app/store-upgrade.md)), but no project was resumed with work pending from the command line on today's build | ✅ the app quit and the host stopped with an approval waiting. The original host process ended when asked; the reopened window started a new one from the `cf-host.exe` beside it, and the approval still waited, shown in For you. Then closed, quit, stopped, opened: 9 messages the same byte for byte, the Lead recalling them; 2 runs ([with the picker](CF4-W6/windows-app.md#the-pi-scenario-with-the-model-picker-the-window-finding-its-own-host-13-of-13-2026-12-02), [before it](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✅ the host stopped and started, the project resumed whole, the Pi Chief recalling its word, 2 runs ([W5](CF4-W5/conpty-and-e2e.md)) |
| **A small real project** | ✅ Pi: a Lead, a standard worker, a complex reviewer and a standard tester built a word-frequency tool with 7 tests. Every task was given by role and tier; I ran the tests and the tool myself ([wordfreq](LEAD/app/real-project-wordfreq.md)) | ✗ not run from the command line | ✗ | ✗ |

## 2. Each harness: assignment, question and answer, file change, send-back, verified correction

| | Mac: the app | Mac: the command line | Windows: the app | Windows: the command line |
|---|---|---|---|---|
| **Pi** | ✅ 14 of 14 with its model picked from its list and a Switch of its Lead from the card ([Switch and history](TEAM/coordinators-change-and-switch.md)) · 13 of 13 before Switch ([models and no arguments](TEAM/models-and-dont-ask.md)) · all five, and the reopen, 3 runs ([complete Pi run](LEAD/app/complete-pi-run.md)) · a small real project ([wordfreq](LEAD/app/real-project-wordfreq.md)) | ✅ all five ([Lead demo, 5 runs](LEAD/finish-and-check.md)) | ✅ all five, board approvals, the reopen with an approval pending, and a Switch of its Lead: 14 of 14 (`20c8521`) ([run](CF4-W6/runs/app-pi-windows-switch-passed/)); 13 of 13 with its model picked in the form and the window finding its own host (`963ee2b`) ([run](CF4-W6/windows-app.md#the-pi-scenario-with-the-model-picker-the-window-finding-its-own-host-13-of-13-2026-12-02)); 12 of 12 before the pickers (`5008caf`) ([run](CF4-W6/windows-app.md#the-pi-scenario-passes-in-the-windows-window-all-12-steps-2026-12-02)) | ✅ all five, board approval and the reopen, at the code with the model checked against Pi's list read on Windows, `--effort low` ([run](CF4-W6/runs/e2e-pi-model-checked-passed.log)); before, on the build of `df28149` ([run](CF4-W6/runs/e2e-pi-with-approval-passed.log)) and 2 earlier runs ([W5 run 3](CF4-W5/runs/3-e2e-pi-passed.log), [run 4](CF4-W5/runs/4-e2e-pi-passed.log)) |
| **Codex** | ✅ 13 of 13 with its model and effort picked from its list, no question asked ([models and no arguments](TEAM/models-and-dont-ask.md)) | ✅ all five but a question to you ([two-feature Lead demo](LEAD/runs/codex-1-passed.log)) | ✗ | ◐ assignment and file change from the desktop ([W3 run 6](CF4-W3/runs/6-codex-desktop-passed.txt)); question and answer over ssh ([W3 run 1](CF4-W3/runs/1-over-ssh-messages.txt)); send-back and correction ✗ |
| **Claude Code** | ✅ all five, the reopen in its own conversation, and 3 of its permission prompts answered: 13 of 13 ([each harness](LEAD/app/app-run-each-harness.md)). **Pending:** without asking, not run live yet (it needs a folder Claude Code trusts; the run's is a worktree of this repository) | ◐ 2026-11-29, on the board as it then was ([CF4-17](CF4-17/answer.md)) · the reopen in its own conversation needed the fix of 2026-12-02 (a parent session's variables) | ✗ | ◐ its first report reaches the board ("trust this folder"). **Blocked:** a folder you trust in it, once, on the desktop (the line is in `scripts/e2e-windows.sh`) |
| **Devin** | ◐ 11 of 12 with its model picked from its list, and no longer a question before each board command; its Lead does not come back in its own conversation after a restart (not kept for Devin yet, TEAM-33) ([models and no arguments](TEAM/models-and-dont-ask.md)) | ◐ 2026-11-29 ([CF4-17](CF4-17/answer.md)) | ✗ | ✗ not tried |
| **Muse Code** | ✅ 13 of 13 with its model and effort picked from its list, no question asked ([models and no arguments](TEAM/models-and-dont-ask.md)) | ◐ 2026-11-29 ([CF4-17](CF4-17/answer.md)) | ✗ | ✗ **Blocked:** it never asks the status question on Windows |
| **agy** | ◐ **Pending:** one attempt with the new forms: 9 of 14, no sign-in needed, stopped by a race in the runner, now fixed; not run again ([attempt](TEAM/runs/app-agy-attempt/)). Before: stopped at step 2 with "Sign in required" ([each harness](LEAD/app/app-run-each-harness.md)) | ◐ 2026-11-29 ([CF4-17](CF4-17/answer.md)) | ✗ | ✗ **Blocked:** a sign-in on the desktop |

## 3. One mixed-harness project with three Leads

| | Mac: the app | Mac: the command line | Windows: the app | Windows: the command line |
|---|---|---|---|---|
| Three Leads, mixed harnesses, a shared worker's question reaching the right Lead | ◐ lead1 Pi, lead2 Codex, lead3 Pi, w1 Pi, w2 Codex, each question to the Lead that gave the task, in the window's pages run in a browser ([three leads](LEAD/app/runs/three-leads.log)); you ran three real Leads sharing one worker yourself | ◐ the same model through the host, stand-in only | ✗ | ✗ |

## What blocks a full day

**On the Mac, from the app.** You can run a project for a day with Pi, Codex or Claude Code. What is missing:
1. **Devin** keeps no conversation across a restart; **Claude Code** without asking is not run live yet; **agy** was not run, to spare its sign-in. Muse Code passes.
2. **Reopening with several Leads mid-work** is not run live; one Lead with work pending across a host restart is.
3. **Own hands** is shown only in the window's pages run in a browser, not in the built window.
4. **ConsensFlow 3's other five roles** are not built (the team spec's phase 4) (frontend designer, architect, researcher, integrator, image designer), nor backups or quota.
5. **The app is unsigned** and built from source (`scripts/app.sh`).

**On Windows, from the app** (as of `963ee2b`, with the model pickers). The Pi scenario passes whole in the window on the Windows desktop, 2 runs: the team made in New project with its model and effort picked from Pi's list, a question, approvals, a send-back, and the reopen with an approval pending and the history intact, the old host's process ended each time. The window started as Explorer would, with nothing telling it where its host is, and found `cf-host.exe` beside itself each time ([W6](CF4-W6/windows-app.md)). What is missing:
1. **One harness.** Codex, Claude Code, Devin, Muse Code and agy have not run in the window there.
2. **No installer.** The files are cross-built on the Mac and copied; the runs' window is a build with the test door, given its run's home.
3. **Own hands** is not run there.
4. **The earlier "the host does not stop" was my test's error, not the product's.** The Windows runner lost every exit code; fixed with a test (`5008caf`).

**On Windows, from the command line.**
- Pi works: all five, and the reopen.
- Codex works only from the desktop.
- Claude Code waits on a folder you trust in it, once, on the desktop.
- agy needs a sign-in.
- Muse Code never reports its status there.
- Devin has not been tried.
- `scripts/e2e-windows.sh pi` passes all seven steps at this code, board approval among them, its model checked against Pi's own list read there (56 s, [run](CF4-W6/runs/e2e-pi-model-checked-passed.log)).
