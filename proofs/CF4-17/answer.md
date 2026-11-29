# CF4-17 — The handoff between the Chief and the workers

**The host owns the handoff. What is written to a seat is held until it is idle and brought one message at a time. When the Chief gives work, the worker gets it, or the Chief hears that it did not. When a worker stops, the Chief can tell what happened even if the worker forgot a `cf4` command: it gets one note naming the worker and the task, with the worker's own words on Claude Code and Pi, and the first line of them on `agy`. Only a worker's own report marks a task done. Seen live on all six harnesses. Another model looked at it six times and found four faults over the bar and thirteen more worth fixing; all are fixed but two, which belong to the next piece. Its last look at the notes, and its last look at one message a turn: ready, nothing blocks.**

This is the first piece of step 6, not the whole step. Run on 2026-11-29 on macOS 27.0. Checked by Claude Opus 5.5 (Claude Code); written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** the reviewer's own test or log; **[inf]** my inference.

## Run it

```sh
cargo test                                             # 408 pass, 44 ignored, no model called
cargo test -p cf4 --test contract -- a_worker_that_forgets_to_report      # the owner's first case
cargo test -p cf4 --test contract live_silent_claude -- --ignored --nocapture --exact   # live, on your login
```

The last one starts a real Claude Code worker in a scratch project, asks it to write a file and report nothing, and prints the note the board wrote. Put `pi`, `agy`, `codex`, `devin` or `muse` for `claude`. A small model sometimes reports although asked not to; the test says so and is run again.

The Rust suite passed eight times in a row at `03ad79c` (359 tests each) and five times at `69ef1c1` (367 each); it was 393 at `384d70e` (three times in a row), and is 408 at `8b0aec8` (three times in a row) with the next piece, `accept.md`.

## What the owner asked for, and what is so

His text of 2026-11-29, and his bar for it the same day: "the integration between chief and workers and workers and chief must be state of the art".

| He asked | What is so |
|---|---|
| Chief to worker: track the assignment until the worker reads it; if delivery stalls after the retries, one actionable notice in the Chief's inbox | One note when the board has stopped trying: the worker was told twice and has not read, was told and no turn began, could not be started, or was stopped by the person. It says which task did not reach which worker, why, and what would help in that case [test] |
| Worker to Chief: a result or a question the worker reported is the message, and nothing is added | So [test] [live: an ordinary task on all six, two results and no note of the board's] |
| If it reported neither: its final response where the harness exposes it reliably, else a factual notice | The worker is reminded once, as before. Silent again, the Chief gets one note. On Claude Code and Pi it carries what the worker said, on `agy` the first line of it; on Codex, Devin and Muse Code it is the plain note [test] [live] |
| Keep the task open; only an explicit completion report marks it done | So. Nothing but `cf4 task finish` moves a task to done [test] [probe: both looks searched for another way and found none] |
| Structured harness events and board records; no terminal text read, no draft interrupted | The words come from Pi's extension event, Claude Code's hook payload and `agy`'s own status report. Nothing is read off a screen. A note is a message like any other and is held while the person types [test] |
| Exactly one update identifying the task | One for each round: until the worker reports or asks, the task is sent back or answered, or the Chief or the person writes to the worker [test] |

When the project has no Chief, the person is who is told.

## Who is told what

| What happened | Who is told, once | What the note offers |
|---|---|---|
| A worker's turn ended twice with nothing reported (once before its reminder, once after) | the Chief | what it said, where its harness hands that over; `cf4 task diff`; `cf4 say <worker>` |
| The board stopped trying to get something to a worker with work under way | the Chief | told and not read: a new line is told to it once more. No turn began, or its harness did not take the message: nothing more is told until the person has had a hand in its terminal. Could not be started, or stopped by the person: only the person can start it |
| A worker's terminal ended by itself in the middle of its task, with nothing waiting that would start it | the Chief | a line to it starts it again |
| What a worker reported did not get to the Chief | the person | the same three remedies, as the person can do them |
| A seat that was said not to be reached reads after all | whoever was told | that it has read, and that what was said before is over |

Not told: a worker the person stopped while it had nothing to read; a task that was accepted; the host's own end.

A note names only what its reader may run. The Chief is never offered `cf4 screen` or `cf4 seat start`, and what the Chief reads of another seat on the board says "the person", not "you" [test].

## The six harnesses

"Words" means the note carries what the worker said as its turn ended; "plain" means the note without them. Every row was seen live at `b8cc397` unless it says otherwise. The rows after Claude Code's ran with the next commit's one change already on disk (a switch written with a value is refused); `agy` was run once more at `b75c1c2`, the last commit that changed anything a harness runs.

| Harness | The Chief gets | How the words come | Seen live |
|---|---|---|---|
| Claude Code | words | one hook for the launch (`--settings`), which Claude Code hands the agent's last reply | yes, first run. Also with a real Chief, who read the note; and in a project that has an end-of-turn hook of its own, which ran both times beside ConsensFlow's |
| Pi | words | the extension ConsensFlow already loads; Pi hands it the run's messages as the run ends | yes, first run. Its small model often reports the task although asked not to, and the case is then not reached: at `e64bd2c` it took seven runs |
| `agy` | the first line | its own report that the turn ended carries the first line of the agent's last reply: asked for five lines, it replied with five and reported the first. The note says "the first line" | yes, first run, at `b8cc397` and again at `b75c1c2` with that wording; five runs in all |
| Codex | plain | none: its report carries no line | at `55de515`, first run; also at `e64bd2c` and `d8a0b00`. At `b8cc397` its model reported the task in each of six runs, so the case was not reached there |
| Devin | plain | none: its report says "Devin finished" | yes, first run |
| Muse Code | plain | none: its report carries no line | yes, first run |

An ordinary task (done, sent back, done again, merged) ran on all six at `b8cc397`, each on the first run, with two results and no note of the board's in the person's inbox [live]. The same at `e64bd2c`.

What the note looked like, from a Claude Code run at `e64bd2c`:

```
Worker w1 ended its turn on T-1 without reporting a result or asking a question, after one reminder.
What it said as its turn ended, in its own words as its harness gave them (not a report, and not the board's words):
> I created `hello.txt` in this folder containing the single word `hi`.
After its reminder it said:
> The file is already done: `hello.txt` contains `hi`. I'm leaving the board unreported, as the task asked.
T-1 is still open: only its worker's own report marks it done. What it changed so far: cf4 task diff T-1. Write to it with: cf4 say w1 "<what to do>".
```

What was looked at for the other three and not used:

- **`agy`'s own hook** runs for one launch with no question (`--add-dir` with `.agents/hooks.json`) and is handed a transcript's path and no reply [live]. A transcript is not parsed.
- **Codex** runs a hook of its own only once the person has said they trust it, or with that check switched off for the launch. Its `notify` setting would be replaced for the launch. Neither is ConsensFlow's to do without the owner's word.
- **Devin's** `--config` replaces the person's config file; **Muse Code's** `-c hooks…` is not known to add to the person's. Both would need their settings read. Not tried.

## What makes the words safe to pass on

- **A line is not passed off as the whole.** Where a harness hands over only the first line of what was said (`agy`), the note says so [test] [live].
- **They are that turn's.** A reply in a file counts only if it was left since the turn began; what an earlier turn left is never passed off as a later one's. One that is not there yet is looked for up to 1.5 seconds, outside everything the host holds; without it the note is the plain one. On Claude Code the reply was there 23 to 79 ms before the turn's end was seen, in four runs; on Pi 49 ms, in one (a second Pi run could not be timed: the test saw one of its two turns end) [live]. `agy`'s comes with the report itself [test].
- **They cannot pass for the board's.** Each line is marked `> `, every character that ends a line ends it, and the note says they are the worker's words and no report [test].
- **They do nothing to a terminal.** Colours, titles and every control character are taken out; they are cut at a thousand characters and said to be cut, with how long they were when that is known [test].
- **The hook cannot hold a turn up.** `cf4 turn-said` asks no host, prints nothing and is never an error, whatever it is handed. Pi's handler leaves nothing for a run that was stopped or failed, and swallows its own errors [test].
- **Nothing of the person's is read or changed.** Claude Code's hook is left out when the seat's own arguments carry `--settings`: theirs is kept [test].
- **They are forgotten with their round:** a report, a question, or a line from the Chief or the person [test].
- **What is kept is what it said as it did the work:** the first words of a round, whatever still waited for it then. A worker that did the work and said so, with a line of the Chief's waiting behind its task, is brought that line next; what it says to it is not passed off as what it said as it did the work [test].

## The owner's four cases, and the rest

| Case | Test |
|---|---|
| A worker reads its assignment, edits a file, ends its turn without `cf4 task finish`: exactly one update naming the task, the edit there to review, the task open | `a_worker_that_forgets_to_report_is_told_of_to_the_chief_once_and_its_work_can_be_looked_at` |
| An assignment never read | `an_assignment_its_worker_never_reads_is_told_of_to_the_chief_once` |
| An explicit result, and a question | `a_result_or_a_question_reaches_the_chief_with_nothing_added` |
| The Chief runs each command its note names | `the_chief_can_run_what_its_notice_names` |
| The worker never reads its reminder | `a_worker_that_never_reads_its_reminder_is_told_of_once_and_not_as_unreached` |
| Stop, then Start, in the middle of a task: nobody is told | `a_worker_stopped_and_started_by_the_person_is_told_of_to_nobody` |
| The words, a late reply, a stale one, `agy`'s way | `what_a_silent_worker_said_reaches_the_chief_in_its_own_words`, `a_reply_handed_over_a_moment_after_the_turn_ended_is_still_the_turns`, `what_was_said_in_an_earlier_turn_is_never_passed_off_as_a_later_turns`, `what_a_harness_sends_with_its_report_of_the_turns_end_is_what_the_worker_said` |
| A Chief that does not read, and one that reads after all | `a_chief_that_does_not_read_what_its_worker_reported_is_told_of_to_the_person_once`, `a_chief_that_reads_after_all_is_said_to_have_read` |

The first two, the Chief running what its note names, the late reader and the stale reply were each seen to fail with the rule they test taken out.

## How it is kept

- **The mark is on the task, in the store** (layout 7): whether whoever decides was told of it in this round. A terminal or a host started again finds it there. Which message did not arrive is kept with that message (layout 9).
- **What the worker said is kept with the task** (layout 8) from its first silent turn until it is told of.
- **A seat with no work under way** (the Chief; a worker whose task is reported) is told of once for each stuck spell, kept by the host: until it reads, is being told again, or is started.
- **A worker that holds no task** has no terminal. A line or an answer to it is refused at once with where it belongs (its next task), and what was written to it before its task was accepted is read with its next one [test].
- **A seat's call comes from its terminal.** One that changes something and waited for the board while its terminal was ended is not carried out: nothing is marked read that nobody read [test].
- **A harness's report is read whatever its length.** Its state stands; its line of text is taken as far as it goes and ends in "…" when it was cut [test].

## The checks

| Look | By | Of | Verdict |
|---|---|---|---|
| T-37 | Claude Opus 5.5 | the notes at `9e2c5e8` | Not ready: one finding blocks. The note of a terminal that ended told the Chief "only the person can start it"; the Chief's own line starts it. Fixed. Five more for the owner's list: four fixed (a line that could not help brought the same note back; work given to a stopped worker was told of to nobody; the Chief's view of the board named commands it may not run; a task sent back was said never to have arrived; no word when a seat reads after all), one left: a host started again tells nobody of a worker in the middle of its task [probe] |
| T-39 | the same | the fixes, the worker's words, and the Chief that does not read, at `69ef1c1` | Not ready: one finding blocks. A line to a worker whose task was accepted: a start was offered that starts nothing, and the note came back after everything the person did. Fixed. Its T-37 findings are confirmed fixed. Two more: the worker's words could step out of their marks at a line separator (fixed); a Chief that does not read is told of once for each new message (left: bringing the Chief one message at a time settles it). Nothing found that moves a task but its worker's report, that passes an earlier turn's words, or that lets the hook hold a turn up [probe] |
| T-41 | the same | the fixes of T-39 and `agy`'s way, at `55190b7` | Not ready: one finding blocks. A line written to a worker just before its task was accepted was marked read and never seen: the worker's read waited for the board while the accept ended its terminal, and was carried out after. Fixed: a seat's call from a terminal that is gone is not carried out, and the line is read with the worker's next task (the test fails three runs in three without it). Its T-39 probes all hold. Two more, both fixed: a status report longer than 8192 bytes was dropped whole and the seat shown at work for good; an answer to a worker whose task is finished was kept for its next task. The words `agy` sends cannot be another turn's [probe] |
| T-43 | the same | its T-41 probes again, at `b8cc397` | **Ready: nothing blocks.** Every T-41 reproduction is fixed, and T-39's still are. Refusing a seat's call from a terminal that is gone gets in the way of nothing a seat ordinarily does: its last `cf4 task finish` and a call through the board's MCP server come from a live terminal. Two for the owner's list, neither seen to happen: the check is by seat, not by terminal (a terminal that ends while its call waits, and a new one started before that call gets the board's turn); a line written just before an accept waits for the worker's next task and its writer hears nothing [probe] |
| T-45 | the same | one message a turn, at `7583d6c` | Not ready: one finding blocks. "It has read now" was said when the worker had read another message: the person's line goes ahead, and the one that had not arrived still waits. Fixed: which message did not arrive is kept with it, and the word is said when that one is read. Nothing else found: no message is lost, none is brought twice or two in a turn, none out of order, nothing typed into a terminal at work, and the one-read-a-turn mark cannot stay set. Three for the owner's list, all fixed: the same fault for the Chief; a seat that does not read was typed to twice more for every new message, whoever wrote it; a terminal stuck again after the person had a hand in it was not said again [probe] |
| T-46 | the same | its T-45 probe again, at `55de515` | **Ready: nothing blocks.** The T-45 finding is fixed. Keeping the mark with the message leaves no case where "read after all" is said wrongly or never: a read is carried out only while its terminal lives, a task sent back is the message marked, and the mark is in the store across a restart. One for the owner's list, fixed: a line that waited through an accept and was read under the next task was said with that task's name [probe] |

## One message a turn

The owner, 2026-11-29: "we need to hold results from the board to the chief until the chief is free, idle; and queue them up and also bring them to the chief one by one, same as cf3". ConsensFlow 3's own rule: everything for a participant lands in its inbox, a queue in the ledger, and the oldest is brought only when the recipient is idle again, one per turn, "so ten finished workers become ten focused turns, not one flood or a lost message".

| He asked | What is so |
|---|---|
| Hold until the Chief is free | So before, and still: nothing is brought to a seat that is at work, that waits for an answer in its terminal, or that the person is typing in [test] |
| Queue them up | So before, and still: what is written waits in the store, in order, and is there after a restart [test] |
| Bring them one by one | New. A read gives a seat the one message at the head of what waits for it and says how many more wait ("2 more wait for you: end your turn, and you are brought the next"). It is brought the next when its turn has ended. A second read in the same turn brings that same message again, said to be the same, and no other: an answer lost on its way is not a message lost (`accept.md`) [test] [live] |

- **For every seat,** as in ConsensFlow 3, not the Chief alone. The person still reads everything written to them at once.
- **The order:** a worker's task first (given or sent back), which is the work itself; then what the person wrote; then the rest. Each as it came. The person's line going ahead is my choice, and the owner's to change.
- **The telling follows the message being brought,** whatever its number: the pane is told of the head, and of the next when that one was read and the turn ended [test].
- **One read a turn cannot hold a seat back for good:** the mark is taken back when a turn begins, when one ends, and whenever the board tells the pane [test] [probe: the reviewer looked for a way it stays set and found none].
- **A seat that does not read** is typed to again only for a line from whoever leads it (the person; the Chief to a worker), and whoever decides is told once for each spell. Three results behind a Chief that does not read: no line typed for them, and no note for each [test].
- **"It has read now" is said of the message that had not arrived,** and of no other: which message that was is kept with the message (store layout 9) [test].

Seen live at `7583d6c`, each on the first run: a real Chief written three lines back to back answered them in order, a turn each, on all six harnesses (`live_queue_<harness>`); an ordinary task ran on all six. At `55de515`, with the review's fix, each on the first run: the forgotten report on all six (Codex and Pi too, whose small models had often reported anyway), one message a turn on Claude Code and Codex, an ordinary task on Claude Code, Codex and Pi. The rows after `agy`'s there ran with the next commit's one change on disk (which task "it has read now" names).

Tests: `a_seat_is_brought_one_message_at_a_time_oldest_first_and_the_rest_wait`, `what_the_person_wrote_goes_ahead_of_what_waited_and_a_task_ahead_of_everything`, `a_worker_with_more_waiting_is_not_reminded_until_it_has_read_it_all` (engine); `a_seat_is_told_of_each_message_as_it_comes_to_the_head_whatever_its_number` (telling); `what_waits_for_a_busy_chief_is_brought_one_message_a_turn_in_order`, `a_seat_that_reads_twice_in_one_turn_is_brought_the_same_message_and_no_other`, `what_the_person_writes_to_the_chief_is_brought_ahead_of_what_waited`, `a_chief_that_does_not_read_is_told_of_once_however_many_results_wait` (contract). The first and the second-read test were seen to fail with their rule taken out.

## Three things that changed and that the owner will meet

- **Every seat reads one message a turn.** Three results for the Chief are three turns, not one.
- **A line to a worker that holds no task is refused,** with where it belongs (its next task). In ConsensFlow 3 a member can be written to between tasks; here a worker has a terminal only while it holds a task.
- **A report that holds a bare `--word` outside quotes is refused,** with the fix in the message (`cf4 task finish -- <text>`). It used to go through, sometimes without the word.

## In the window

The note was looked at in the window against a real host (`agy`): "For you" counts it, and the inbox shows it with each line on its own. That look found the inbox could mark messages read without showing them; it is fixed (`proofs/CF4-16/answer.md`). The app itself was built and the demo script run at `e9204ba`.

## Not done

- **The worker's own words on Codex, Devin and Muse Code.** Each way in needs the owner's word, and none is verified to work.
- **A host started again** tells nobody of a worker in the middle of its task. It goes with "seats come back as in ConsensFlow 3".
- **Seen with one harness only:** a real Chief reading its note, and a hook beside another, both on Claude Code. The other hook was a project's own, not the person's own settings.
- **From the last look, not seen to happen:** a seat's call is checked against the seat having a terminal, not against the terminal it came from; and a line written to a worker just before its task is accepted waits for its next task without its writer being told.
- **Settings files, by their times** (names and times only; nothing was read). `~/.claude.json` changed its time through the day: this session is itself Claude Code and writes that file, and it also moved during runs that started only Codex. `~/.codex/config.toml` changed its time once, at 15:17:02: none of these runs started Codex between 15:08 and 15:38, and the Codex reviewer on the owner's ConsensFlow 3 board was at work on T-36 then. No other settings file of the six harnesses changed its time between 14:58 and the end.
- **Seen with the stand-in only, not with a real harness:** the person's line going ahead of what waited, and a second read in one turn bringing the same message again.
