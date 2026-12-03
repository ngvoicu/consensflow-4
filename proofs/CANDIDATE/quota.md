# Quota and credit move work to the backup

Your words, 2026-12-03:

> if I answer a task question and the primary reads it before failing, the backup loses that decision. Please carry the task's questions and answers into the handoff whether the primary read them or not. Use that case to test quota failover.

The handoff part is in [backup.md](backup.md) (CAND-14). This page is the quota and credit part (CAND-15, CAND-16).

## What the board does now

A worker's provider may refuse its turn because the quota ran out (a usage or rate limit) or the account is out of credit. The board reads that from the record the harness already writes. It does not read the screen.

- **Where it reads.** At an error the harness reports that still stands after 2 s. And at the end of every turn of a worker whose task is under way.
- **Holding.** Nothing is typed to that terminal until the record is read. So a message is never typed again into turns its provider refuses.
- **Retries.** A refusal must also stand for 2 s, as an error does. A harness that tries again by itself a moment later (Pi retries) keeps its task.
- **How it is classified:**
  - by the status (402 is credit, 429 is quota), then the provider's code, then its words;
  - credit is checked before quota;
  - a later answer from the agent undoes the refusal.
- **What happens:**
  - The task moves to the member's backup. The backup gets the task, the notes that sent it back, and every question about it with its answer, read or not.
  - You are told once, with why, for example: "w1 could not run it (its quota ran out: 429 Rate limit reached for requests)".
  - With Codex, why also says when its fuller rate-limit window resets.
  - With no backup, whoever decides on the task is told once: "Worker w1's provider refused its turn while it held T-1: its quota ran out …". The note quotes what the harness said, and the member is not reminded into a refused turn.
- **Sessions the harness names itself.** Muse Code names its own session. The board's tool server now tells the board that session as Muse Code starts it, before any turn. So a first turn refused before the agent has called the board is still read.

ConsensFlow 3's handling of paid stops was not the model (your words: "cf3 is old and poorly designed").

## How each harness's refusal is read

| Harness | What is read | Seen in a real record? |
|---|---|---|
| Muse Code | a run event `model_failure_terminal_intent`, its `reason` | yes: a 402 "billing_error" (`muse-billing-spark.jsonl`), and a 429 "Subscription quota exhausted" (the live run below) |
| Codex | `task_complete`'s `error` (`message`, `codex_error_info`); the reset from `token_count`'s rate limits | the shape yes (ConsensFlow 3's recorded `errored-task-complete.jsonl`, "server_overloaded"); a usage limit's code never seen |
| Claude Code | an assistant line marked `isApiErrorMessage`, with `apiErrorStatus` and `error` | the shape as ConsensFlow 3 reads it; a 429 or 402 never seen |
| Pi | an assistant message with `stopReason: "error"` and `errorMessage` | the shape yes (`pi-refused.jsonl`, a connection error, rightly not a refusal); a 429 never seen |
| agy, Devin | not read | their refusal moves the task as any error that stands, without why |

## Tests (each written first and seen to fail)

- `crates/cf-harness`:
  - each reader's refusal on its own record lines: Claude Code, Codex, Pi, and Muse Code on its real 402 record;
  - the shared classification by status, code and words, and where a status may be read.
- `crates/cf-engine`: `a_refusal_for_quota_or_credit_is_told_of_once_with_why_and_what_its_harness_said`.
- `crates/cf4/tests/contract.rs`, with a stand-in harness that writes its own record:
  - `a_worker_out_of_quota_after_reading_your_answer_hands_the_task_and_the_answer_to_its_backup`. Your case: w1 asks you, you answer, w1 reads the answer, and its next turn is refused for quota. The backup, on another harness, is given "@w1 asked m-2: "Which word?"; it was answered: hi". You are told once, and w1 is not reminded.
  - `a_worker_refused_before_it_reads_your_answer_hands_the_task_and_the_answer_to_its_backup`: the same, refused before w1 reads the answer. Nothing is typed to w1 again.
  - `a_worker_out_of_credit_goes_to_its_backup_and_a_backup_out_of_quota_is_told_of_once`: credit at an error, then the backup's own quota, which has no backup of its own.
  - `a_refusal_its_harness_gets_over_by_itself_moves_nothing`.
  - `a_first_turn_refused_before_any_call_is_read_where_the_harness_started_the_boards_server`.

## Live (Mac, 2026-12-03)

`scripts/live-refusal.sh`, run from a copy ([records](runs/refusal-muse/)). No window was opened: a host and `cf4` ran on a scratch home and a scratch project folder. Your board was not touched.

Your Muse Code account was at its real usage limit (its screen said "wait for usage to reset at 6:00 PM").

1. w1, a standard worker on Pi's own model, with its backup w1-backup on Pi too, was given T-1: "ask the person which word, then write answer.txt holding it".
2. w1 asked you m-2 ("Which word should answer.txt hold?").
3. w1 was stopped and changed to Muse Code on its own model. You answered "lantern", and w1 was started again.
4. **Your case, live.** On Muse Code, w1's first model call ran: it called the board's `inbox_read` and read your answer. The board's note says "Worker w1 has now read what had not got to it". Muse Code's next call was refused, and its record says why. You were told once:

   > T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its quota ran out: API error 429 [request_id=[masked]]: Subscription quota exhausted. Your usage window resets at 2026-12-03T16:00:03Z. (rate_limit_error)). It finishes there.

5. The backup was given the task with your answer:

   > @w1 asked m-2: "Which word should answer.txt hold?"; it was answered: lantern

6. w1-backup wrote answer.txt holding "lantern", and reported T-1.
7. **Checks.** w1's last screen shows the board's line once, so it was not typed to again. No harness settings file changed time. The run's folder, your home and your user name are masked in what was kept.

The first two tries found two things, both fixed here:

- The host build they used was older than this work.
- With Muse Code at its limit from its very first turn, the board had not yet heard the session, so the refusal could not be read. The board's tool server now names it when Muse Code starts the server.

## Not done

- **Codex's first turn.** Codex names its session to the board only with the agent's first call. A refusal on a new conversation's first turn is moved as an error, without why.
- **A Chief or a lead out of quota.** It has no backup, and nobody is told of it. Its card shows the error.
