# One Lead builds a feature while the Chief is away (2026-12-01)

> Later the same day the board changed (`finish-and-check.md`): a Lead's finish shows "Finished by Lead" and frees it; the Chief records what it verified with `cf4 task check`, not `cf4 task accept`; a defect goes back beside the feature in hand. `scripts/demo-lead.sh` now runs that two-feature demo. What follows is the earlier run, as it was.

The owner, 2026-12-01: "I brief a Lead in a plain folder. It delegates to a worker, checks the work, and finishes the feature while the Chief is offline. When the Chief returns, it receives exactly one result, can tell me what it independently checked, and can send a defect back to the Lead. With approvals off, I should never have to relay a message or click Accept."

## To run it

```sh
scripts/demo-lead.sh codex
```

**The window opens:**

- The Chief is stopped.
- lead1's terminal is running. The eye on its row shows it.
- The script prints the brief to type into lead1's terminal:

> Please get a file named hello.txt added to this project, holding the single word hi. Put the feature on the board, give the writing of the file to w1, and when w1 reports, read hello.txt yourself and check that it holds exactly the word hi before you accept it. Then finish the feature. The Chief is away and will check your result when it is back.

**Then:**

1. Nothing needs a click.
2. When the lead has finished, the script checks that exactly one message waits for the Chief, and starts the Chief.
3. Ask the Chief, in its terminal, what it checked itself.
4. Ask it to send lead1 a defect.
5. The terminal prints the verdict. Closing the window ends everything.

**Without the window**, the script writes the brief to lead1 itself: `WINDOW=0 scripts/demo-lead.sh codex`. With `DEFECT=1` it then asks the Chief to send lead1 a defect, and checks the fix too.

## What ran, and on what

| What | Stand-in tests | Live, Codex (gpt-5.6-luna, low) |
|---|---|---|
| The lead opens its feature on the board, gives a task to a worker, reads the worker's file itself, accepts, finishes | `a_lead_finishes_its_feature_while_the_chief_is_stopped_and_the_chief_is_brought_one_result` | 4 runs: 3 without the window, 1 with the brief typed into lead1's terminal in the app. One window attempt before that was ended by me: the window kept the lead's terminal read only, and the lead was not started. Both are fixed |
| While the Chief is stopped, exactly one message waits for it: the feature's result | the same test, from the store | every run (`cf4-demo-verdict --lead-finished`); the store of the defect run shows one result for each finish |
| The Chief, started, checks on its own, accepts, and writes to the person | the same test | 3 of 4 runs. The first did not write to the person; the result now says to, and every run after it did |
| The Chief sends a concrete defect straight to the lead; the lead fixes it and finishes again; the Chief is brought one new result | `the_chief_sends_a_defect_back_to_the_lead_after_accepting_and_gets_one_new_result` | 1 run (`DEFECT=1`), with the Chief asked once by the person |
| The lead's finish and its result are one change; a second finish queues no second result | `a_leads_finish_and_its_result_are_kept_whole_or_not_at_all` (a host stopped between the two) | not tried live |
| Who decides what: the lead its workers' tasks, the Chief the lead's feature, nobody another's | `a_lead_and_the_chief_each_decide_only_on_what_they_own` | not tried live |

**What the Chief wrote to the person**, in its own words:

- The defect run: "I independently checked hello.txt after the fix: wc -c reported 7 bytes; od showed 68 69 0a 62 79 65 0a; and the two lines read hi and bye. I accepted T-1."
- The window run: "I checked hello.txt in the project root: it exists, is exactly 2 bytes, and xxd reports 6869 (hi) with no newline. I accepted T-1."

**The store of the defect run** shows everything the Chief and the lead were brought:

| Brought to | What |
|---|---|
| lead1 | the person's brief (m-1), w1's result for T-2 (m-3), the Chief's defect for T-1 (m-9) |
| chief | lead1's result for T-1 (m-4), the person's request to send the defect (m-8), lead1's new result for T-1 (m-11) |

Nothing was relayed by the person, and no Accept was clicked. No harness settings file changed, apart from `~/.claude.json`, which the session that ran the checks writes itself.

## Not tried, or known

- **Only Codex has run it live.** The other five harnesses run the same board; Claude Code's run would be on a worktree of this repository, since it cannot trust a folder for one launch.
- **What the person reads:** the board's own notes say the Chief was stopped and then read what waited. They are the board's, not the Chief's, and the verdict does not count them.
- **One lead only.** A feature is the task the lead holds; several leads, a feature record of its own and a review record are phase 3 of the `leads` spec.
- **The window** shows a lead among the team's rows, and its terminal takes the person's keys. There is no place of its own for coordinators yet.
