# A whole team at work, on the Mac and on Windows (TEAM-39)

The owner, 2026-12-02: "we need to simulate after that a whole team working". A Chief, two leads and two team members, on four harnesses, built a small Python package from one brief typed to the Chief, with a restart mid-work.

**The run** ([record](runs/whole-team-mac/)): `SCENARIO=team PROJECT_DIR=~/cf4-claude-check scripts/app-run.sh claude`, built at `fa7994c`, in the native app. ✅ every step passed, on the first run.

## The team, from the New project form

| Member | Role | Harness, model picked from its own list |
|---|---|---|
| chief | Chief | Claude Code, `claude-sonnet-5-5` |
| lead1 | lead | Codex, `gpt-6.2-sol` at `low` |
| lead2 | lead | Pi, `openai/gpt-5.6-luna` |
| w1 | standard worker | Muse Code, `muse-wonder-1.0` at `high` (its own default) |
| w2 | standard tester | Claude Code, `claude-haiku-5-5` |

No member was given arguments. "Do with your own hands" was off for the Chief and both leads.

## The brief ([its words](runs/whole-team-mac/brief.txt))

Typed into the Chief's terminal, as a person would. It names the package's two features and which lead takes which. It also asks for what the run must see:
- the Chief asks you the name first;
- each lead asks the Chief one question before giving out work;
- each lead gives the code to a standard worker and the test run to a standard tester, by role and tier;
- each worker asks its lead one question before writing.

So the questions at each hop, and the routing by role and tier, were asked for. What the run shows is where each one went and that nothing was lost or doubled, not that the team chose to ask. The brief does not say how a feature reaches a lead (`--to`): the Chief's own text says that now.

## What happened

| Step | What happened |
|---|---|
| W2 | The brief typed into the Chief's terminal. The Chief asked you the package's name first (m-1); answered "textkit" in the inbox |
| W3 | The Chief gave feature T-1 (slugify) to lead1 and T-2 (to_roman) to lead2, by name. Each lead asked the Chief one question about its feature, and the Chief answered it. Each lead gave its code to the standard worker by role and tier: w1 held T-3 and T-4 at once |
| W4 | The app quit and the host stopped with both leads' features open and both of w1's tasks given but not read yet. Opened again, the project was paused, with no member's first terminal running, and the messages the same byte for byte. Resumed |
| W5 | w1 asked each lead one question, each answered by the lead that gave the task. lead2 found `tests/__init__.py` missing and sent T-4 back; lead1 then had its tester's run (T-5) done again. Both leads gave their test runs to the standard tester. Each lead finished its feature with one result to the Chief, who read the code, ran the tests, and checked each |
| W6 | The package does what was asked, as the run checks it itself (five slugify cases; nine Roman numerals; ValueError for 0, -1 and 4000), and the team's 14 tests pass |
| W7 | What reached whom, over all 29 messages ([team-checks.py](../../scripts/team-checks.py), tested first on eight wrong boards): each of the 5 questions went to whoever gave its task; each answer went back to whoever asked; a question at every hop (the Chief to you, each lead to the Chief, a team member to each lead); each of the leads' 4 tasks given by role and tier; each feature's one result to the Chief, and its check; nothing written twice |
| W8 | Closed, quit, stopped and opened again: the 29 messages the same byte for byte, and each task's state, result and check, and each member's harness, model and role, the same |

From the Chief's first question to its last note to you: about three minutes, restart included (by the messages' times, and the run's own files: your answer saved at 22:45:31, the last messages read at 22:48:40).

## Fixed on the way

- **The Chief was never told how a feature goes to a lead** (`5d4d74f`). Its text said a lead's result comes back, not how to give one a feature. A Chief whose team has leads is now told: by name, with `--to`. The run's brief named which lead takes which feature, as a person would, and did not say how.

## What it does not show

- **Results queued for the Chief.** lead2's result came after the Chief had checked lead1's, so one result never waited behind another.
- **An answer crossing the restart, on the Mac.** At the Mac's restart, the work in flight was two tasks given and not yet read. On Windows an answer was written as the host stopped, and read after Resume.
- **Every task's terminal stopped at the restart.** The check looked at each member's first terminal only, and w1 held two tasks. The scenario now checks each task's terminal too.

**Settings files.** Only `~/.claude.json` changed, which this Claude Code session writes too. `~/cf4-claude-check` was emptied at the end; what the team made there is kept in the record (`project-at-end/`).

## On Windows ([record](runs/whole-team-windows/))

`WINDOWS_HOST=zeewin2 SCENARIO=team scripts/app-run.sh pi`, built at `de93111`, in the native app on the Windows machine, driven from this Mac. ✅ 8 of 8, on the second run.

- **The team:** the same five members, each on Pi (`openai/gpt-5.6-luna`), the one harness shown in the window there. Its tests were run with `python`, Windows' own.
- **The first run** failed W4 on the run's own check, not on the product. The team works on until the host stops, and a tester's question came after the run's last look at the messages. The check wanted both looks identical. It now wants every message from before the restart unchanged, in order, at the front; on the Mac run both rules hold. Added since: a second read 10 s into the pause must equal the first, so nothing is written while paused.
- **The restart (W4)** came with work in flight under both leads: two tasks working and two waiting for answers. One answer (m-19, lead2 to the tester) was written about 0.7 s after the run's last look and before `cf4 host stop` returned, by its time (the Windows clock runs 0.9 s ahead of the Mac's). After Resume the tester went on from it; its next note says it "checked again after your response". The board told each worker whose task was under way that its terminal had started again, and to go on.
- **The team at work:** both leads gave out the code and the tests at once. The tester found no files yet, asked its lead, and was sent back; it reran once the worker had finished: 13 tests, OK. 6 questions, each to whoever gave its task, and 6 answers back.
- **Seen, not checked:** the tester wrote two notes to you ("Checked again after your response…"), not to its lead, which had answered it.
- **W6–W8:** the package does what was asked as the run checks it on that machine; the team's tests pass; reopened, the 36 messages, the tasks and the team the same.
- Every settings file there kept its time. The desktop agent was started by a one-run scheduled task, deleted after the run, with no agent left running.
