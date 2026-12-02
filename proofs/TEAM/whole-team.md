# A whole team at work, on the Mac (TEAM-39)

The owner, 2026-12-02: "we need to simulate after that a whole team working". A Chief, two leads and two team members, on four harnesses, built a small Python package from one brief typed to the Chief, with a restart mid-work.

**The run** ([record](runs/whole-team-mac/)): `SCENARIO=team PROJECT_DIR=~/cf4-claude-check scripts/app-run.sh claude`, built at `fa7994c`, in the native app. ✅ every step passed, on the first run.

## The team, from the New project form

| Member | Role | Harness, model picked from its own list |
|---|---|---|
| chief | Chief | Claude Code, `claude-sonnet-5-5` |
| lead1 | lead | Codex, `gpt-6.2-sol` at `low` |
| lead2 | lead | Pi, `openai/gpt-5.6-luna` |
| w1 | standard worker | Muse Code, `muse-wonder-1.0` |
| w2 | standard tester | Claude Code, `claude-haiku-5-5` |

No member was given arguments. "Do with your own hands" was off for the Chief and both leads.

## What happened

| Step | What happened |
|---|---|
| W2 | The brief typed into the Chief's terminal. The Chief asked you the package's name first (m-1); answered "textkit" in the inbox |
| W3 | The Chief gave feature T-1 (slugify) to lead1 and T-2 (to_roman) to lead2, by name. Each lead asked the Chief one question about its feature, and the Chief answered it. Each lead gave its code to the standard worker by role and tier: w1 held T-3 and T-4 at once |
| W4 | The app quit and the host stopped with both leads' features open and both of w1's tasks given but not read yet. Opened again, the project was paused, no terminal running, the messages the same byte for byte. Resumed |
| W5 | w1 asked each lead one question, each answered by the lead that gave the task. lead2 found `tests/__init__.py` missing and sent T-4 back; lead1 then had its tester's run (T-5) done again. Both leads gave their test runs to the standard tester. Each lead finished its feature with one result to the Chief, who read the code, ran the tests, and checked each |
| W6 | The package does what was asked, as the run checks it itself (five slugify cases; nine Roman numerals; ValueError for 0, -1 and 4000), and the team's 14 tests pass |
| W7 | What reached whom, over all 29 messages ([team-checks.py](../../scripts/team-checks.py), tested first on eight wrong boards): each of the 5 questions went to whoever gave its task; each answer went back to whoever asked; a question at every hop (the Chief to you, each lead to the Chief, a team member to each lead); each of the leads' 4 tasks given by role and tier; each feature's one result to the Chief, and its check; nothing written twice |
| W8 | Closed, quit, stopped and opened again: the 29 messages the same byte for byte, and each task's state, result and check, and each member's harness, model and role, the same |

From the Chief's first question to its last note to you: three minutes, restart included.

## Fixed on the way

- **The Chief was never told how a feature goes to a lead** (`5d4d74f`). Its text said a lead's result comes back, not how to give one a feature. A Chief whose team has leads is now told: by name, with `--to`. The run's brief named which lead takes which feature, as a person would, and did not say how.

## What it does not show

- **Results queued for the Chief.** lead2's result came after the Chief had checked lead1's, so one result never waited behind another.
- **An answer crossing the restart.** At the restart, the work in flight was two tasks given and not yet read. An answer crossing a restart is shown in the two-task scenario ([Claude Code](claude-end-to-end.md)).
- **Windows.** The same scenario on Windows, with the harnesses that run there, comes next.

**Settings files.** Only `~/.claude.json` changed, which this Claude Code session writes too. `~/cf4-claude-check` was emptied at the end; what the team made there is kept in the record (`project-at-end/`).
