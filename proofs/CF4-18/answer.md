# CF4-18 — Make the board hold

**Two other models checked the board five times, then looked at the fixes alone, three times each, until both said nothing blocks. Every finding that could lose work, report something that did not happen, or leave a seat stuck with no reason shown is fixed, each from a test that failed first. One line in accept, a file's name given as git gives it, has been read by nobody but me. Three things on the list at the end need no setting up; they are named in decision 3.**

Run on 2026-11-28 on macOS 27.0, git 2.56.1. Checked by GPT-6.2 Astra (Codex) and Claude Opus 5.5 (Claude Code); written by Claude Fable 5.2.

Tags: **[test]** a test in the suite that failed before the fix; **[live]** seen in a real pane on the owner's login; **[probe]** a reviewer's reproduction, kept with its output in `proofs/CF4-18/probes/`; **[inf]** my inference.

## Run it

```sh
cargo test                                   # 249 pass, 13 ignored, no model called
scripts/demo-step4.sh codex                  # claude | codex | pi | devin | muse | agy
cargo test -p cf4 --test contract -- --ignored --nocapture live_pi    # one real harness, by name
```

On the last code (`5f2211c`) the suite passed ten times in a row, and once more with only 256 open files allowed.

## What the owner decided

Yes to all three, on 2026-11-28: the step is closed.

1. **Accept makes the merge commit itself.** That is what lets git, and not a check of mine, refuse to write over a file of yours. The cost: a project's own `pre-merge-commit` hook does not run for that commit, and `commit.gpgsign` does not sign it. `post-merge` still runs. With `merge.verifySignatures` on, git refuses the unsigned merge and accept says so in git's words.
2. **Codex's `-c check_for_update_on_startup=false`.** It switches something of Codex's off for the launch, which your rule forbids. Without it, Codex's "Update available" chooser can hold a seat at start: it reports no status, and its default answer updates Codex. ConsensFlow 3 passes the same setting.
3. **Whether this step is closed.** I recommend yes. The fifth check was to be the last; it found two more ways to lose a save and one false "unsent text", so by the step's own rule the same two looked at the fixes alone, three times each. On the copies side each look found less, and the last found a file's name without its leading space. On the delivery side the second look found something worse than what my fix had cured: after an Esc, your next paste could be sent by the board. That is fixed the way its reviewer wrote it, and the third look says "ready: nothing blocks". What you should know before saying yes:
   - **One change not confirmed by a second model:** the file-name fix in accept, one line, made as its reviewer described.
   - **Three things on the list that need no setting up:**
     - a harness other than Claude Code that kept reporting a question after it was answered would let the board send text you typed meanwhile. Claude Code does not (timed); the other five are not timed yet;
     - a lent file you change in the project while a task is out keeps that task's copy, because the board compares with the project as it is now, not with what it lent;
     - a path lent through a link inside the project's own files (`current -> v1`, with `current/input.json` lent) does not reach the copy, and nothing says so.
   - **One thing the window must keep to:** it writes each key's sequence, and each paste with its markers, in one write. The board's count of what you typed rests on that.

## What you will notice

- **A copy is kept more often after accept.** It goes only when nothing in it exists nowhere else and nobody works in it. Each of these keeps it, and the accept says which:
  - a changed file in a folder you lend, a script made runnable, a link pointed elsewhere, a lent folder closed or opened to other people;
  - a lent file you changed in the project meanwhile: the board compares with what the project has now, and says so;
  - a build folder the worker made;
  - a program whose working folder is inside the copy, your own shell included.

  There is no command yet to remove a kept copy; `git worktree remove` does it.
- **When a harness ends, whatever it left running is ended too.** That holds for the Chief's as well, in your project folder: a server the Chief started in the background does not outlive the Chief's harness.
- **A harness that ends twice in a row with nothing read is not started a third time** until you do something on the board. Each start can be a paid turn.
- **Text you typed in a seat's terminal and did not send holds its messages** until you send it, or clear it and press Enter there. The board never sends it for you. A key that answers the harness's own question ("may I run this?") is not taken for such text.
- **A slash command you run in a seat's terminal holds its messages** until its harness reports something or you press Esc there. The board shows why.
- **A file you lend comes back at the next start of the seat's terminal** when the worker deleted it from its copy.
- **The board's words to a worker say that a task is to be done, not reported.** In one live run the small Codex model read its task twice and only told the terminal what it said.
- **A board store from before is upgraded** when the host opens it (layout 3).

## What was found and fixed, by cause

| Cause | What could happen | What it does now |
|---|---|---|
| **Accept trusted git's exit code** | With `--squash` in your branch's merge options git ended well and moved nothing, and accept said "merged". Later, my stricter check said "failed" when a project hook committed right after the merge. With a tag named like your branch the options were not set aside at all [probe] | Your branch's merge options are set aside for the one step, by the branch's full name. The step counts when the project holds the merge, at it or past it. "Merged" is said in one place that checks the work is there [test] |
| **Ignore rules were read as "may be thrown away"** | A note changed in a lent, ignored folder was deleted with the copy. So was a lent script the worker made runnable, and a folder put where a lent file was [probe] | Every lent file and folder is compared with yours before a copy goes: its kind, who may use it (the nine mode bits and "only the owner removes"), its content; a link by where it points. Lending hands each over exactly as it is, so that nothing looks changed that was not. A lent folder nobody may write to still goes with its copy [test] |
| **Lending was guessed from file names** | A file the worker made was taken for a lent one and deleted. A file lent later made the worker's earlier commits look as if they held something private [probe] | What is lent is written down before it is copied. A file the copy holds, or a name used by any commit the copy has had checked out, is never a lent one [test] |
| **A program was known only through whoever started it** | A save started as a terminal closed was still writing after the wait. A background job that a shell had put in its own group ran on after its harness ended: its save was lost when the copy went, and with no pass it counted as you [probe] | A terminal's program leads a session, and the system keeps everything it starts in that session after the program has ended. The board goes by it, for ending and for who is calling [test] |
| **The copy was judged before it was known to be at rest** | A program working in the copy saved a lent note and ended while the copy was being removed: the save was reported written and was gone (3 of 30 tries) [probe] | Who works in the copy is looked at first. Only with nobody there is anything in it compared [test] |
| **The look at who works in a folder went by the folder's name** | The system's lister writes a backslash doubled and, with no language set, as for a host started from the desktop, an accented letter as `\xc3\xa9`. A copy under such a name looked empty and was removed with a program in it [probe, test] | The lister is started in the folder and its own line says how it writes the name. If that line is missing, the copy is kept [test] |
| **The board cleaned up what it had not made** | Cleanup after a failed copy deleted a branch that was there before, and the staged work of somebody's own checkout, three times over: found by the folder's name, by a name that differs only in upper and lower case, and by the branch's name [probe] | Before the copy is made, the board writes down which checkouts git has. After a failure it takes away only a checkout that is new since then, at the copy's folder, and on the copy's branch: all three, since each alone had been somebody else's [test] |
| **Starting a terminal was not a board change** | A terminal being started for a seat could come up in a copy that accept had just removed [probe] | A start takes the board's turn, like accept: one waits for the other [test] |
| **"Told" was kept in two places** | A message could be never told when a harness ended while its line was typed [inf] | What a terminal was told is kept by its own delivery state and ends with it [test] |
| **Keys were counted without asking where they went** | Text you had typed behind the board's line could be sent with it. After that was fixed, the key that answers "may I run this?" was taken for unsent text, and the seat was held over an empty prompt [probe] | Only Enter sends, and your text stays a draft. Keys typed while the harness reports a question of its own go to the question: they are no draft, and an Enter there is not the Enter for the board's line. Where a paste begins and ends is still followed [test] |
| **An Esc was taken for the beginning of a key's sequence** | Esc pressed by itself, to say no to a question or to stop a turn, left the board waiting for the rest. It then swallowed the beginning of your next paste, took the paste's line ends for Enter, and would have sent the paste with its own line. A short reply lost its first key the same way [probe] | Esc that comes by itself is the Esc key, and nothing is waited for after it [test] |
| **A note that sends a task back was taken for the task** | A worker restarted after its task was sent back read only "needs more work" [probe] | A restarted seat is told the task as given, each earlier note, and what it reported [test] |
| **Accept gave its own reason for git's refusal** | Git refused an unsigned merge, and accept said a file of yours was in the way. My first fix then named every changed file the merge touches, one of them not in the way at all [probe] | Accept names the files git itself names, which git writes one to a line in any language, and no others. When git names none, its refusal is passed on as git said it. Nothing is set for that command: your hooks run under it [test] |
| **A path was followed wherever it led** | A project with a link in its commits to a folder elsewhere, lending something that lies beyond the link: from a copy the board wrote through the link, and took away again what it found there [probe] | In a copy, nothing is lent, compared or taken away through a link. What you yourself reach through a link in the project is still lent, into a folder of the copy's own [test] |
| **Accept said more than it knew** | A file lent later under a name the worker had already used: accept said the worker's commits "hold private files" [probe] | It says the commits hold files under names that are only lent. Whether the content is yours or the worker's own it does not know, and does not say [test] |

Smaller ones, each with a test:
- A harness that keeps ending without reading is not started for ever.
- A door whose file is never taken shows a reason.
- Your hand in a terminal ends "told and has not started".
- Each new message is told once more when it is not read.
- A file name that begins with a new line is not taken for a lent file's name.
- A harness's own command that hangs is waited for once, and not run again for every message. A read ends that doubt.
- What you no longer lend is not lent again; a folder lent half way gets the rest.
- A program that ends the moment it starts (a launcher) is still known, with what it started.
- Two who close a terminal at once are told the same of its end.
- The host raises its limit on open files; a program started from the desktop is given 256.
- The adapters' flag lists are compared with what a launch adds by value. That found one wrong entry in Codex's list.
- The tests assert the whole of what reached each terminal: the board's one line each time and nothing else.
- Where the system's own copy cannot be used, a lent link is copied as a link; it used to be left out without a word.

## The checks

| Check | By | On | Verdict |
|---|---|---|---|
| 1 | GPT-6.2 Astra and Claude Opus 5.5, separately | step 4 as built | Fix accept, process ownership and terminal input first |
| 2 | GPT-6.2 Astra | my first three groups of fixes | Not ready: four reproductions |
| 3 | GPT-6.2 Astra; Claude Opus 5.5 | everything since, in two parts | Not ready: four reproductions, two made by my fixes; delivery "ready with notes", one blocker |
| 4 | the same two | the fixes for check 3 | Not ready: four reproductions and one blocker in delivery, three of them made by my fixes |
| 5 | the same two | the fixes for check 4 | Not ready: two losses on ordinary paths and one false "unsent text", the last made by my fix; five smaller ones |
| 5, looked at again | the same two | the fixes for check 5 only | Delivery: ready with notes, nothing blocks (at `5e30474`; one change since, T-14). Accept and copies: not ready, three constructed cases in my newest fixes; the save lost during removal now survives in 30 of 30 tries |
| The last three | GPT-6.2 Astra | the fixes for those three only | The three are fixed. One more over the bar: accept named a file that was not in the way. The rest "belong on the owner's list" |
| The last two | GPT-6.2 Astra | that fix, and nothing through a link | Both hold for the cases found. One more: accept dropped a space at the start of a file's name. The rest "belong on the owner's list" |
| The paste fix | Claude Opus 5.5 | one change in delivery, made after its "ready" | Not ready: after Esc, your next paste could be sent by the board; the same was there before, through Esc that stops a turn |
| The Esc fix | Claude Opus 5.5 | the fix for that | Ready: nothing blocks. One note for the list: a paste whose opening Esc arrived in a write of its own |

From the third check on I fixed by cause and held the step to one bar: **a finding blocks when it loses your work, reports what did not happen, or leaves a seat stuck with no reason shown, and is reached without test barriers and without someone meaning to reach it.** One reviewer added, and I took: giving what is yours alone to a helper a seat left behind blocks by itself.

## Flaky things found on the way

- A pane test waited for an event that a fast program could send before the test listened.
- A second host could refuse to start right after the first stopped (about one run in forty).
- A test of mine asked its helper to end before the helper had set itself up (one run in three under load).
- A program that ended within milliseconds could be gone before the host wrote down what it was (one run in ten of a new test; a real gap, fixed in the host).
- With 256 open files allowed, the suite failed in two runs out of two for one reviewer: the host could not read the list of processes. The host now raises its limit.
- A save that landed while a copy was being removed was lost in 3 of 30 tries; see the table.
- The two live tests on Claude Code, started by one filter, ran at once and collided over the repository they both borrow. The second has a name the usual filter does not match.
- The demo on Claude Code waited five minutes when its small model chose a step Claude Code asks before. It is written to stop after ten seconds and show the question; that has not been seen to fire yet.

All are fixed.

## Known limits

Each is outside the bar above. They are in the spec's open list.

- **Who is calling is a guard against accident, not against an agent that sets out to pass for you.** A seat's agent runs as you. A helper it starts in a session of its own (a daemon), once whoever started it has ended, is not found: the system keeps no trace of where it came from. A board call from it counts as yours. Closing a terminal finds such helpers only from the moment the closing begins.
- **A session's or a group's number reused** after it emptied, in the moment before the board next looks, would be taken for the old one.
- **A terminal whose program the system could not name** at its start is not followed after it ends.
- **A program that enters a copy after the look at who works there** is not seen.
- **A project hook that makes a changing board call** waits on the board's turn that its own parent holds. **A start has no place in a queue:** on a board that changes without pause it waits.
- **A host stopped between writing a task and giving it** leaves the task in the backlog.
- **A slash command that opens no screen** (`/clear`) holds the seat until Esc or a turn; the reason and the way out are shown.
- **Text typed into a screen a command opened** (a filter in a list of sessions) is taken for unsent text after the screen is closed, until Enter is pressed there. Nothing says whether such a screen was really open, and taking a real draft for none would send it.
- **A harness that went on reporting its question after the question had closed** would have keys typed into the prompt meanwhile not counted, and the board could then send them with its line. Claude Code does not: timed in a pane, its report changed 25 to 37 ms after the answering key in three runs, while the approved command ran for 12 s [live]. The other five were not timed. Of all the limits here this is the one ordinary use could reach, so it is the first thing to time in the window, for each harness.
- **A harness that asks without reporting it** still has its answering key taken for unsent text, with the reason and the way out shown. Claude Code, Devin, Muse Code and agy were seen to report their questions in a pane; for Codex and Pi it rests on the protocol they implement.
- **"It was told and has not started" has no way out from the command line.** A key of yours in that terminal ends it, and only the window can press one. If the line was still in the prompt then, it is typed a second time on top.
- **A new session in the same terminal** (`/clear`, a new Codex thread) is not told the task again.
- **A draft cleared with Ctrl+C or Ctrl+U** is taken for a draft until Enter is pressed there; the reason says so.
- **A key's sequence cut in two right after its Esc** is read as text, and holds the seat as unsent text until Enter is pressed there. For one sequence this errs the other way: a paste whose opening Esc arrived in a write of its own is not seen as a paste, its line ends count as Enter, and the board could send it. It needs a client that writes a paste's first byte by itself. None exists; the window must not be one.
- **The doors that type nothing** (Pi's, `codex queue`) are held by a draft like a typed line is.
- **An answer read by a restarted seat** comes without the question it answers.
- **A changing call of yours gives every seat two more starts,** a broken harness included.
- **What a lent file holds beside its content and who may use it** (extended attributes, a resource fork, the two "run as" mode bits) is not compared. An empty folder a worker made in a lent folder goes with the copy.
- **A lent folder is skipped whole** when the work's commits used one name inside it. The work's commits are found from what the copy has checked out, its task's branch and git's own log of the copy's checkouts; work on another branch, with that log switched off or its entries older than git keeps them, is not found, and accept then refuses that work for the name alone.
- **A file you changed in the project after lending it** keeps the copy, since the board does not remember what it lent, only what the project has now.
- **Two hosts looking at one folder at once** take each other's look for somebody working there, and keep the copy. **Two makers of one copy at once**, outside one host's turn, can end with one taking the other's away.
- **A branch of a copy's name with no commit yet,** on a checkout of somebody's own, makes the copy fail; the next try then says the branch is there.
- **A lent path that lies beyond a link inside the copy** (a version alias such as `current -> v1`, with `current/input.json` lent) is not lent, and nothing says so. The look for a link and the write that follows it are two moments.
- **When git refuses the merge step,** a file name with a line break in it is named as two, and an indented line that a hook of yours prints then is taken for a file's name.
- **Three claims of step 4 are still not run:** Pi's `--append-system-prompt` beside your own `APPEND_SYSTEM.md`, Claude Code's `--allowedTools` beside your own allow list, and the board's MCP server beside servers of your own.
- **Linux** is read, not run: its look at who works in a folder skips a process it may not read. **Windows:** ending a process tree, who works in a folder, and who is calling are Unix code.

## Live runs

Each live test is one small real task on your login, in a scratch folder: a worker takes it, reports, is sent back once, reports again, and the task is accepted.

| | `fd94abf` (after check 4) | `5e30474` (after check 5) | `a13e28a` | `73fd9e7` | `5f2211c` (as it stands) |
|---|---|---|---|---|---|
| Pi | passed, 28 s | passed, 22 s | passed, 19 s | passed, 22 s | passed, 19 s |
| Claude Code | **failed** | passed, 13 s | passed, 14 s | passed, 13 s | passed, 12 s |
| Devin | passed, 62 s | passed, 14 s | passed, 21 s | passed, 38 s | passed, 32 s |
| Muse Code | passed, 62 s | passed, 43 s | passed, 46 s | passed, 37 s | passed, 44 s |
| agy | passed, 46 s | passed, 23 s | passed, 27 s | passed, 22 s | passed, 24 s |
| Codex | passed, 32 s | passed, 30 s | passed, 30 s | passed, 31 s | passed, 31 s |
| Demo on Codex | to the end | to the end | to the end | to the end | to the end |
| Demo on Claude Code | to the end | **failed** | to the end | to the end | to the end |

- **The two failures are one thing, and not the board's.** The small model chose a shell command (to look at its file; to write it), Claude Code asks before one in the mode these runs use, and nobody is at that terminal. The board showed the seat as `blocked: approve Bash: …` both times, and nothing was left behind in the repository. The test's task and the demo's request now say to do without a shell command. The demo is also written to stop after ten seconds of a waiting seat and show its question, where it used to wait five minutes; no run since has had a waiting seat, so that part has not been seen to fire.
- **How long Claude Code reports a question after its answer:** 25, 37 and 25 ms in three runs, with the approved command running for 12 s (`live_timing_claude`). Afterwards a message for the seat was not held for unsent text. In the mode used here Claude Code runs `sleep 12` unasked and asks before `python3 -c …`.
- **Settings files:** none of the six harnesses' settings files changed during any of these runs. `~/.claude.json` did each time; Claude Code rewrites it in every session, this one included, and I did not open it.
- The last column is the code as it stands.

## The fifth check

Both said "not ready". Their reproductions and output are in `proofs/CF4-18/probes/check5-*`.

**Delivery (Claude Opus 5.5).** The fix for "your text was sent with the board's line" is right, and it made a new fault: the one key that answers a harness's question was now counted as unsent text for good. Fixed as the table says. The reviewer proposed the same rule for a screen a command opened; I did not take it. A question takes its keys with it when it closes, and the harness reports the question. A screen reports nothing, and after `/clear` there is none: text typed then is in the prompt, and counting it as "not a draft" would have the board send it.

**Accept, copies and processes (GPT-6.2 Astra).** Two losses on ordinary paths: the save that landed during removal, and the staged work of a moved checkout registered under another spelling. Both are fixed, with the five smaller ones in the table. While reproducing its note about a backslash in a folder's name I found the wider fault myself: with no language set, any letter outside plain ASCII made a copy look empty.

**Looked at again.** Each of the two then looked at the fixes for their own findings only (`check5b-*`). Delivery: "ready with notes: nothing blocks"; the one narrow fault found, a paste cut in two by a question, is fixed as the reviewer wrote it. Accept and copies: the lost save is gone in 30 of 30 tries, and three cases in my newest fixes were over the reviewer's bar. All three have to be set up by hand, and all three are fixed or said truthfully now: cleanup takes only a checkout that is new, at the copy's folder and on its branch; the mode bit the reviewer changed is compared; and accept no longer says a commit holds your private file when it only knows the name. That third one is a truer sentence, not a cure: such work is still refused, and it is on the list.

**The last look.** The same reviewer then looked at those three fixes only (`check5c-*`): all three hold. It found one more thing that ordinary use reaches: when git refused the merge step, accept named every changed file the merge touches, and one of them was not in the way. Accept now names what git names. From the cases the reviewer put on the list I took one further, since it ends in the board writing outside a copy: a lent path that lies beyond a link. In a copy, nothing is lent or removed through a link now.

**And once more** (`check5d-*`), for those two changes: both hold for the cases found, and accept had dropped the space at the start of a file's name (`date` pads a day of the month that way). It gives the name as git gives it now. That one-line change has had no second look.

**The paste fix, looked at** (`check5e-*`). The delivery reviewer read the one change made after its "ready". The fix does what it set out to do, and it opened something worse: an Esc that answers a question was now followed as the beginning of a key's sequence, so it swallowed the beginning of the next paste, the paste's line ends counted as Enter, and the board would have sent the paste. The same was already there through Esc that stops a turn. Both are closed by one rule, the reviewer's own: Esc that comes by itself is the Esc key. The reviewer then read that fix (`check5f-*`): "ready: nothing blocks", with the one note that is now among the limits.

**Not fixed, and why.** The reviewer holds that a helper in a session of its own, once seen by a closing terminal, should also be refused as a caller. It is the first known limit above: nothing ties such a process to its seat before the closing begins, and an agent that wants to pass for you has simpler ways, since it runs as you. A lent file the worker deleted coming back at the next start is how lending works now; it is under "What you will notice".
