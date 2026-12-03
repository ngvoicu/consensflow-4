# A task moved to the backup carries your correction and your answer

Your words, 2026-12-03: "carry my latest send-back correction to the backup, and make an outstanding question answerable after takeover or explicitly close it."

## What the board does

When a task moves to the member's backup, the backup is given the task with three more things:

- **Each note that sent it back**, the latest last.
- **Each question the member asked of it, with its answer**, in the order asked, whether the member read the answer or not (since `2eefd25`; before it, only an answer never read was carried, and one the member had read was lost: your words of 2026-12-03). In the run below the move happens as the member's harness is started to read your answer and cannot be.
- **Each question that still waits**, by its number. Answered, the answer goes to the backup, worded as the answer to the member's question. `cf4 answer` says where it went: "m-7 is sent to w1-backup."

An answer to a task the member no longer holds, and no backup holds, is refused. The refusal says why: the task is finished, or someone else holds it.

Tests (engine, `crates/cf-engine/src/board.rs`), each written first and seen to fail:

- `a_task_sent_back_and_then_moved_carries_what_sent_it_back_to_the_backup`
- `an_answer_its_member_never_read_goes_to_the_backup_with_the_task`
- `every_question_of_the_task_goes_to_the_backup_with_its_answer_read_or_not` (`2eefd25`)
- `a_question_waiting_when_its_task_moves_is_answered_to_the_backup`
- `an_answer_to_a_task_no_longer_held_is_refused_saying_why`

## Live, on the app ([run](runs/backup-pi/), Mac, 2026-12-03)

`SCENARIO=backup scripts/app-run.sh pi`. Verdict: [verdict.txt](runs/backup-pi/verdict.txt). A lead and w1 on Pi (openai/gpt-5.6-luna), w1's backup on the same.

1. **B1–B3.** A task was given to w1's slot from New task. w1 wrote `moved.txt` holding `draft` and reported it done.
2. **B4.** You sent it back from its card: "Not draft: moved.txt must hold the word moved. Before you change it, ask me with cf4 ask whether the word should be in capitals…". w1 asked you m-4, "Should the word in moved.txt be written in capitals?", and waited.
3. **B5.** w1 was stopped, given an argument Pi does not know (`--no-such-flag-cf4`), and started. Its harness ended as it started. The task stayed w1's, waiting: with nothing to read, w1 is not started again.
4. **B6.** You answered m-4 ("No capitals…"), and it was sent to w1. w1's terminal was started to read it and could not be, twice, so the task moved to w1-backup. The backup was given ([messages](runs/backup-pi/messages-moved.txt), m-6):
   - the task;
   - "Since it was given to @w1, it was sent back:" and your note;
   - "@w1 asked m-4: … it was answered, and @w1 never read the answer: No capitals: the word moved, in small letters."

   You were told once (m-7). The backup did not ask again. It wrote `moved` and reported "moved.txt holds moved" (m-8). w1 holds nothing.

The other order, where a question still waits as the task moves, comes from a harness error that stands or one that waits to be signed in. It is covered by the engine's tests, not by this run.

## A settings file

Pi's own `~/.pi/agent/settings.json` changed time during this run, at 11:35:32. That is one second after a Pi session began, as the lead started. Pi was not updated: its release is unchanged since Nov 28. The file holds Pi's own bookkeeping (notices, changelog versions, cache-keeper, a device id). ConsensFlow 4 passes Pi no preference flag. Two runs of the same steps earlier today left it untouched. Which key changed is not known: the run kept the file's time, not what was in it.
