# Three leads, shared team members, a lead with its own hands, and a restart while a question waits for you (CAND-19, CAND-20)

Your words, 2026-12-03: "run the three-Lead scenario on Mac and Windows with shared workers, one Lead doing its own work, and a restart while a question waits for me."

`SCENARIO=leads` in [scripts/app-run-team.sh](../../scripts/app-run-team.sh), run by `scripts/app-run.sh` in the native app, driven through its test door. It is the whole-team scenario ([TEAM-39](../TEAM/whole-team.md)) with:
- a third lead, lead3, with "Do with its own hands" turned on in the New project form;
- a third feature for lead3, which writes `__version__` too;
- a brief that has the Chief ask you the package's version, and give lead3 its feature only once you have answered;
- a restart while that question waits for you.

## On the Mac ([record](runs/three-leads-mac/))

`SCENARIO=leads PROJECT_DIR=~/cf4-claude-check scripts/app-run.sh claude`, built at `a6fbecd`. ✅ 8 of 8, on the second run.

### The team, from the New project form

| Member | Role | Harness, model picked from its own list | Own hands |
|---|---|---|---|
| chief | Chief | Claude Code, `claude-sonnet-5-5` | off |
| lead1 | lead | Codex, `gpt-6.2-sol` at `low` | off |
| lead2 | lead | Pi, `openai/gpt-5.6-luna` | off |
| lead3 | lead | Claude Code, `claude-sonnet-5-5` | **on** |
| w1 | standard worker | Pi, `openai/gpt-5.6-luna` | |
| w2 | standard tester | Claude Code, `claude-haiku-5-5` | |

No member was given arguments. Muse Code was left out: its account is at its usage limit until 16:00 UTC, and a refusal moves work to a backup by itself, which is not what this run tests.

### What happened

| Step | What happened |
|---|---|
| W2 | The brief ([its words](runs/three-leads-mac/brief.txt)) typed into the Chief's terminal. The Chief asked you the name first (m-1); answered "textkit" in the inbox |
| W3 | The Chief gave T-1 (slugify) to lead1 and T-2 (to_roman) to lead2, then asked you the version (m-5). The run held that question for you. lead1 and lead2 each asked the Chief one question, and the Chief answered both. lead2 gave its code to w1 by role and tier (T-3). lead3 was given nothing yet |
| W4 | **The restart while m-5 waits for you.** The app quit and the host stopped, with T-1 (lead1, waiting), T-2 (lead2, working) and T-3 (w1, given, not read) in flight. lead1 had not read the Chief's answer m-9 yet: it was written about a second before the stop. Opened again, the project was paused: no terminal ran, nothing was written for 10 s, and every message from before the stop was the same byte for byte. m-5 was still unanswered, and For you showed a message waiting in the inbox. Resumed; you answered "4.7.2" once in the inbox (m-11) |
| W5 | After Resume, lead1 gave its code to w1 (T-5), with the Chief's answer m-9 in its brief. w1 asked each lead one question, each answered by the lead that gave the task. Each lead gave its test run to the standard tester, w2 (T-6, T-7). The Chief gave lead3 its feature (T-4) 10 s after your answer. lead3 asked the Chief one question, then wrote caesar.py, `__init__.py` and its tests itself, and finished. The Chief read each lead's result and checked it, then told you all three were done |
| W6 | The package does what was asked, as the run checks it itself (five slugify cases; nine Roman numerals and ValueError outside 1 to 3999; six caesar cases; `textkit.__version__ == "4.7.2"`, your answer), and the team's 22 tests pass |
| W7 | What reached whom, over all 32 messages ([team-checks.py](../../scripts/team-checks.py), tested first on eleven wrong boards): each of the 7 questions went to whoever gave its task, and each answer back to whoever asked. There was a question at every hop. **lead3 gave out no task.** Each of the 4 tasks the leads gave out went by role and tier. **w1 and w2 each took tasks from both lead1 and lead2.** Each feature had one result to the Chief, and its check. Nothing was written twice |
| W8 | Closed, quit, stopped and opened again: the 32 messages the same byte for byte, and each task's state, result and check, and each member's harness, model and role, the same |

From the Chief's first question (14:55:48) to its last note to you (14:58:55): about three minutes, the restart included.

**The shared team members.** w1 held T-3 (lead2's) and T-5 (lead1's) at once: T-5 came before w1 reported T-3. w2 took T-6 (lead2's) and then T-7 (lead1's).

**The first run** stopped at W4 on the run's own script, not the app. The team worked as above until the restart. The script asked the board for its messages before the reopened host answered. `window_up` now waits up to 60 s for the board (`fe818d7`). The second run used the same build.

**Settings files.** Only `~/.claude.json` changed, which this Claude Code session writes too. `~/cf4-claude-check` was emptied at the end; what the team made there is kept in the record (`project-at-end/`).

### What it does not show

- **Results queued for the Chief.** lead3's result came first, then lead2's, then lead1's, and the Chief checked each before the next came. So one result never waited behind another.
- **A question of a team member's, waiting across the restart.** The question held was yours. The answer that crossed the restart unread was the Chief's to lead1.
- **The question's words in For you.** The reopened window's For you said one message was waiting in the inbox; For you does not show what a message says. The inbox showed m-5 with its answer field, and the answer went there.
- **A question you read but did not answer, across the restart.** The run answered every question at its first opening of the inbox, and never opened it while the version question waited. The board keeps such a question unread until it is answered: reading the inbox shows it and leaves it unread, so For you counts it and the next opening lists it again (`a_question_to_the_person_waits_for_them_until_they_answer_it_read_or_not`, in `crates/cf-engine`). A finding I reported here earlier, that a question read and not answered leaves the window, was wrong: I had read the window's code and the store's query, not the engine's read.

## On Windows ([record](runs/three-leads-windows/))

`WINDOWS_HOST=zeewin2 SCENARIO=leads scripts/app-run.sh pi`, built at `beeab8b`. The Windows app ran on zeewin2 and was driven from this Mac over ssh. ✅ **8 of 8, on the first run.** Every member ran on Pi (`openai/gpt-5.6-luna`), the one harness shown in the window there; its model was picked from Pi's own list. No member was given arguments, and lead3 had "Do with its own hands" on.

| Step | What happened |
|---|---|
| W2 | The Chief asked you the name first (m-1), answered "textkit" in the inbox |
| W3 | The Chief gave T-1 to lead1 and T-2 to lead2, then asked you the version (m-11), which the run held for you |
| W4 | **The restart while m-11 waits for you**, with six tasks in flight: T-1 and T-2 under their leads, and T-3 to T-6 under w1 and w2. Opened again, the project was paused: no terminal ran and nothing was written for 10 s. Each message from before the stop was the same byte for byte, and two more were written between the run's last look and the stop. m-11 was still unanswered and counted in For you. After Resume it was answered once, "4.7.2" |
| W5 | Every feature was finished and checked by the Chief. **It sent all three back once** (m-36, m-40, m-43): the tests used pytest, where the brief asks for the standard library alone. lead1 and lead2 gave the fixes to w2 and w1 (T-8, T-9), and wrote to each other to share `tests/__init__.py` (m-41, m-44). lead3 fixed its own |
| W6 | The package does what was asked, as the run checks it itself, with `__version__` 4.7.2. The team's 14 tests pass |
| W7 | Over all 57 messages: each of the 9 questions went to whoever gave its task, and each answer back. There was a question at every hop. lead3 gave out no task. Each of the 6 tasks the leads gave out went by role and tier. **w1 and w2 each took tasks from both lead1 and lead2** |
| W8 | Closed, quit, stopped and opened again: the 57 messages the same byte for byte, and the tasks and the team the same |

**Results waiting for the Chief.** The Mac run did not show this; this one did. The corrected results came over 26 s: lead1's (m-49), lead3's 6 s later (m-50), and lead2's 20 s after that (m-53). Each came while the Chief had not yet written after the one before. The Chief checked all three together, 12 s after the last (m-54 to m-56, written within 3 ms of each other).

**Settings files on zeewin2:** each kept its time.

**The helper on zeewin2's desktop**, which opens the window there, was started by a one-run scheduled task, as you allowed. After the run the task was stopped and deleted: no task, helper or ConsensFlow program was left running.
