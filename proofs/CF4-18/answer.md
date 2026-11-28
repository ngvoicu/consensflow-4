# CF4-18 — Make the board hold

**The board's accept, its one-change-at-a-time rule, its check of who is calling, and its delivery were checked three times by two other models. Every finding that could lose work, report something that did not happen, or leave a seat stuck with no reason shown is fixed, each from a test that failed first.**

Run on 2026-11-28 on macOS 27.0, git 2.56.1. Checked by GPT-6.2 Astra (Codex) and Claude Opus 5.5 (Claude Code); written by Claude Fable 5.2.

Tags: **[test]** a test in the suite that failed before the fix; **[live]** seen in a real pane on the owner's login; **[probe]** a reviewer's reproduction against commit `3262fd5`, kept with its output in `proofs/CF4-18/probes/`; **[inf]** my inference.

## Run it

```sh
cargo test                                   # 201 pass, 12 ignored, no model called
scripts/demo-step4.sh codex                  # claude | codex | pi | devin | muse | agy
cargo test -p cf4 --test contract -- --ignored --nocapture live_pi    # one real harness, by name
```

The suite passed ten times in a row with nothing left running afterwards. All six live tests passed on the code as it stands [live].

## What the owner must decide

1. **Accept makes the merge commit itself.** That is what lets git, not a check of mine, refuse to write over a file of yours. The cost: a project's own `pre-merge-commit` hook does not run for that commit, and `commit.gpgsign` does not sign it. `post-merge` still runs.
2. **Codex's `-c check_for_update_on_startup=false`.** It switches something of Codex's off for the launch, which your rule forbids. Without it, Codex's "Update available" chooser can hold a seat at start; it reports no status, and its default answer updates Codex.
3. **Whether this step is closed.**

## What you will notice

- **A copy is kept more often after accept.** It goes only when nothing in it exists nowhere else. A changed file in a folder you lend, a build folder the worker made, a program still running there: each keeps the copy, and the accept says which files. There is no command yet to remove a kept copy; `git worktree remove` does it.
- **A slash command you run in a seat's terminal holds its messages** until its harness reports something or you press Esc there. The board shows why.
- **A harness that ends twice in a row with nothing read is not started a third time** until you do something on the board. Before, it was started again for as long as something was unread, and each start can be a paid turn.
- **Enter is pressed again once** for a typed line that started no turn, not three times. If that is not enough the seat shows "it was told and has not started", and a key of yours in its terminal starts it afresh.
- **New reasons beside a held seat:** "its harness has not taken the message handed to it", "you ran a command of its harness's own in its terminal…", "its harness ended 2 times in a row without reading", and the unsent-text reason now says the way out.
- **A board store from before is upgraded** when the host opens it (layout 3).

## What was found and fixed, by cause

| Cause | What could happen | What it does now |
|---|---|---|
| **Accept trusted git's exit code** | With `--squash` in your branch's own merge options, git ended well and moved nothing; accept said "merged" [probe] | Your branch's merge options are set aside for the one step forward; the step counts only when the project is on the merge; "merged" is said in one place that checks the work is there [test] |
| **Ignore rules were read as "may be thrown away"** | A note changed by hand in a lent, ignored folder was deleted with the copy [probe] | Every lent file is compared with the project's before a copy goes [test] |
| **Lending was guessed from file names** | A file the worker made was taken for a lent one once the project had a file of that name, and deleted [probe] | What is lent is written down before it is copied; a file the copy already holds is never a lent one [test] |
| **A program was known only through whoever started it** | A save started as a terminal closed was still writing after the wait; a job left by a harness that ended by itself ran on in the copy; such a job with no pass counted as you [probe] | A terminal's programs are also known by the process group its program led, which outlasts it. Closing says whether everything is gone; if not, the copy is kept. A seat's program is written down the moment it starts and kept until nothing is left under it [test] |
| **Starting a terminal was not a board change** | A terminal being started for a seat could come up in a copy that accept had just removed [probe] | A start takes the board's turn, like accept: one waits for the other [test] |
| **"Told" was kept in two places** | A message could be never told when a harness ended while its line was typed; a late report could count for the next terminal [inf] | What a terminal was told is kept by its own delivery state and ends with it. The store keeps what was sent and what was read [test] |
| **A note that sends a task back was taken for the task** | A worker restarted after its task was sent back read only "needs more work", with no title or brief [probe] | A restarted seat is told the task as given, each earlier note, and what it reported, beside what it reads now [test] |

Smaller ones, each with a test:
- A line nobody pressed Enter on stays in the prompt when the harness starts a turn by itself; it is not typed a second time.
- A door whose file is never taken shows a reason.
- Your hand in a terminal ends "told and has not started".
- Each new message is told once more when it is not read (the second telling was spent on the first message only).
- A file name that begins with a new line is not taken for a lent file's name.
- A copy that git could not finish making (a failing `post-checkout` hook) leaves no folder and no branch. A branch or folder that was there before is refused and never removed.
- A harness's own command that hangs past its limit is not followed by a typed line on top.
- The adapters' flag lists are compared with what a launch adds by value, both ways. That found one wrong entry: Codex's list named a variable where the launch adds a setting.
- The tests assert the whole of what reached each terminal: the board's one line each time and nothing else.

## The checks

| Check | By | On | Verdict |
|---|---|---|---|
| 1 | GPT-6.2 Astra and Claude Opus 5.5, separately | step 4 as built | Fix accept, process ownership and terminal input first |
| 2 | GPT-6.2 Astra | my first three groups of fixes | Not ready: four reproductions |
| 3 | GPT-6.2 Astra; Claude Opus 5.5 | everything since, in two parts | Not ready: four reproductions, two of them made by my fixes; delivery "ready with notes", one blocker |
| 4 | the same two | this commit, fixes only | see the end of this file |

From the third check on I fixed by cause, not finding by finding, and held the step to one bar: **a finding blocks when it loses your work, reports what did not happen, or leaves a seat stuck with no reason shown, and is reached without test barriers and without someone meaning to reach it.**

## Flaky things found on the way

- A pane test waited for an event that a fast program could send before the test listened.
- A second host could refuse to start right after the first stopped (about one run in forty).
- A new test of mine could ask its helper to end before the helper had set itself up (one run in three under load).
- All three are fixed. The suite has passed ten times in a row since the last of them.

## Known limits

Each is outside the bar above. They are in the spec's open list.

- **A process that leaves its group by itself** (a daemon) after whoever started it has ended cannot be found: the system keeps no trace of where it came from.
- **A process number reused within microseconds** of a terminal's program being collected could be signalled in its place.
- **A host stopped between writing a task and giving it** leaves the task in the backlog.
- **A git hook that makes a changing board call** waits on the board's turn that its own parent holds.
- **A draft cleared with Ctrl+C or Ctrl+U** is still taken for a draft until Enter is pressed in that terminal; the reason says so.
- **The doors that type nothing** (Pi's, `codex queue`) are held by a draft like a typed line is; I have not seen a draft survive Pi's own hand-in in a pane.
- **An answer read by a restarted seat** comes without the question it answers.
- **Windows:** ending a process tree and knowing who is calling are Unix code.
