# CF4-17 — Seats come back

**A project opens paused after the host was stopped or killed; one Resume brings back the Chief and each worker with unfinished work; a team member the person stopped stays stopped. On Claude Code, Pi and Codex a worker comes back to its own conversation: seen live through a host killed in the middle of the worker's command. What a team member's earlier terminal left running is ended as it comes back only if the board wrote it down while that terminal lived; whatever else is running, in the project's folder or anywhere, is named or not spoken of, and left [test] [live: Codex, a Chief and a worker in one folder]. The agent is told, with its first read, what was asked to end and is gone, and looks at what finished and runs again what it still needs, as after a ConsensFlow 3 close [test], also when it comes back on a new conversation because its own could not be taken up [test]. Not built yet: the conversation kept on Devin, Muse Code and `agy`. Resume was pressed in the window's pages against the real host with a real Codex worker that came back; not yet in the built app.**

The third piece of step 6, under way. Run on 2026-11-29 and 30 on macOS 27.0.1. Written by Claude Fable 5.2; the rule since T-79 by Claude Opus 5.5.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** a script of mine, read-only unless it says otherwise; **[inf]** my inference.

## Run it

```sh
cargo test -p cf4 --test contract -- a_project_opens_paused        # the three sentences, on the stand-in
cargo test -p cf4 --test contract -- a_resume_ends_what            # kill, reopen, Resume: the old command is gone, a stranger runs on
CF4_LIVE=1 CF4_LIVE_WITH_CHIEF=1 CF4_LIVE_LEFTOVERS=end cargo test -p cf4 --test contract live_resume_codex -- --ignored --nocapture --exact   # live, on your login
```

The first two kill a host that is a process of its own, open another on the same store, and resume. The third does it with a real Codex Chief and worker in one folder and prints what was found and ended; put `claude` or `pi` for `codex`, or `live_left_devin`, `live_left_muse`, `live_left_agy`. Without `CF4_LIVE_LEFTOVERS=end` the new host only lists.

## What the owner asked, and what is so

His words, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and each worker with unfinished work, in their own conversations. A seat I explicitly stopped stays stopped." And when it is done: "kill the host while a worker command is running, reopen, press Resume, and verify that the worker continues its task in the same conversation, the old command is gone, and an unrelated session stays running", "on all six".

| He asked | What is so |
|---|---|
| Projects reopen paused | Every project the store holds when a host opens it is paused for that run: no seat is started for what is unread, nobody is told that a seat was not reached, and the board and each seat's line say so [test] |
| One Resume brings back the Chief and each worker with unfinished work | `cf4 project resume`: the person's Start for each seat that has somewhere to work and that they did not stop. A worker in the middle of its task is written one line and reads its task with it [test] |
| In their own conversations | On Claude Code, Pi and Codex [test] [live]. On the other three each start is still a new conversation |
| A seat I stopped stays stopped | So [test] |
| The old command is gone | Ended just before the worker's terminal is started again, because it was written down while the worker's terminal lived; the line says it was asked to end and is gone, by its number, and the worker is told so with its first read, and to look at what finished and run again what it still needs [test] [live: Codex, the worker's `sleep` ended, at the commit after `af2e76a`, when the line still said "it was ended"]. Whether the asking ended it or it finished by itself just then is not known, and not said (T-80) [test]. On Claude Code, Pi, Muse Code and `agy` it goes with the host (0 left) [live, of 2026-11-29] |
| An unrelated session stays running | What was not written down for a team member's own terminal while it lived is never ended at its start, wherever it works [test: the Chief, two workers and the person in one folder, a host killed; a harness that crashed with its neighbours at work; a job a dispatcher started for the person after the host was killed]. What such a process was started by is named on the line where it was something written down that runs no more |
| Press Resume | `cf4 project resume` and `cf4 project close`; and in the window, Resume on the board's Paused line and Close in the bar [test] [seen against a real host through the dev page, with no seats]; not yet tried in the built app |

## How it is built

- **Paused** is kept for one run of the host and nowhere else: a host that is started again opens every project paused; a project added in the run is open [test].
- **Close** ends the project's terminals and pauses it. No seat is marked as stopped, and nobody is told that a terminal ended in the middle of a task [test].
- **The conversation** a launch is to be in is given to its harness's adapter: a new one under a name the host made, or an earlier one to take up. Its name is written down (store layout 12) once the harness has reported idle: the seat's own for the Chief, the task's for a worker; forgotten when the task is accepted and when the seat is changed [test].
- **A seat whose own arguments already say which conversation** (Claude Code's `--resume`, `--continue`, `--session-id` …; Pi's `--no-session`, `--session` …, each list from the harness's own `--help`) gets none added [test].
- **Claude Code:** `--session-id <uuid>` as it starts, `--resume <uuid>` to come back. **Pi:** `--session-id <id>` both times. **Codex** names its own session; the board hears the name with the agent's first call and writes it down then; it is taken up with Codex's own `resume <thread>` [test] [live].
- **What a team member's terminal runs is written down while that terminal lives, and only then** (store layouts 14 to 16): each process by a unique id that is never given to another while the machine stays up, and a version. The terminal's program as it starts; then, at each report of the harness and four times a second through a turn, whatever is in that program's session and whatever a process written down for that terminal started or forked, wherever it works, as ConsensFlow 3's close ends what a window started [test]. **Nothing is written down for a terminal whose program is gone**, so what a terminal left starts after it is gone is written down for nobody [test]. One reading of every process takes about half a millisecond [probe].
- **At a start** (`see_to_what_was_left`, just before a team member's terminal starts, and only while none of its terminals runs) **nothing is inferred and nothing is written down.**
  - **Ended, where the host ends:** what was written down for a terminal that no host itself ended (the host was killed, or the harness ended by itself) and still runs. Each is asked by number **and** version together, which the system delivers to that very process or to nobody [probe: a wrong version reaches nobody]; after two seconds what is still there is ended without asking; what is there after that is said. Of whichever team member, the Chief too [test].
  - **Said, and left alone:** what was written down for a terminal a host itself ended while it lived (a stop, an accept, a close, the host's own orderly end) [test]; and what something written down that runs no more had started, if it was never written down itself: nobody saw it start, and whose it is is not known [test].
  - **Not spoken of:** everything else, the person's and the other team members' included [test].
  - **Where the host only lists**, everything written down that still runs is said, and nothing is asked [test].
- **What is said claims only what is known**: the program's name, from its executable's path, and its number, and nothing of its command line [test: a program under a folder with a space in its name]. "Asked to end, and it is gone" is said only of what the board asked to end and is gone, and never "it was ended": a job that does not end when asked may finish its work a moment later [test]; one process is in one sentence or none [test].
- **No folder is in the rule.** Where a process works says nothing of whose it is: the person and every team member work in the project's folder [test: a leftover that changes its folder when asked to end is ended all the same].
- **Where the reading of processes cannot be trusted** (another system, or a reading that fails its own check on the host itself as it opens), nothing is written down, nothing is ended, and nothing is said of what was left. **Where only the sending cannot** (it fails its own check on a child of the host's own), what was left is said and nothing is asked.
- **A conversation that cannot be taken up:** Claude Code ends at once when asked to resume a name it has no conversation for [probe: one that never had a turn: "No conversation found with session ID"]. A terminal that was started to take a conversation up and ended before it got as far as idle is started once more on a new conversation, and its line says so; it is not counted as a start that failed [test]. Pi takes up a conversation that never had a turn [probe].

## Live: a real worker through a killed host

`live_resume_<harness>` and `live_left_<harness>`, at the commit after `a00c99e`, each on the first run, small models, never-ask only in the scratch folder. The worker is told a word that is written nowhere and asked to run a long command; the host (a process of its own) is killed while it runs; a new host opens the store; one Resume; the worker is asked to write the word. Each run first printed everything the rule named, with how, and everything working in the copy that nothing named. **These runs are of 2026-11-29 and the morning of the 30th, when each worker worked in a copy of its own task:** "its copy" below is that. They are not run again with the worker in the project's folder, but for the one below.

**One folder, a real Chief and a real worker (2026-11-30, Codex on both, `gpt-5.6-luna`, a scratch folder with no git in it)** [live], first at `3b1082c` (the rule before T-79), then again with the rule as it now is: `CF4_LIVE=1 CF4_LIVE_WITH_CHIEF=1 cargo test -p cf4 --test contract live_resume_codex -- --ignored --nocapture --exact`, once with the new host only listing and once with `CF4_LIVE_LEFTOVERS=end`. The Chief had had a turn when the host was killed.

| | Only listing | Ending |
|---|---|---|
| Named as the worker's after the kill | 1: its own `sleep`, written down itself, working in the project's folder | the same |
| Named as the Chief's after the kill | 0 (of 10 rows written down for it) | 0 (of 9) |
| Working in the folder and not the Chief's | 1: the worker's `sleep` | the same |
| The worker's line after Resume | at `3b1082c`: "left running in the project's folder by an earlier terminal of its, or by something that terminal had started, and nothing is ended here, only listed: sleep (pid 2880)"; now: "left running by an earlier terminal of its, or by something that terminal had started, and nothing is ended here, only listed: sleep (pid 2475)" | at `3b1082c`: "… and it was ended: sleep (pid 67223)"; now: "left running by an earlier terminal of its, or by something that terminal had started, and it was ended: sleep (pid 47142)" |
| The Chief's line after Resume | nothing; it runs again | nothing; it runs again |
| The worker's command at the end | 1 (the test ended it) | 0 |
| The word the worker wrote after it came back | mango | mango |

What this run is not: one harness, one command, a Chief that ran no command of its own. Whether the Chief came back to its own conversation was not asked. Devin and Muse Code find a conversation by its folder, and two seats of one of them in one folder is not tried.

**First with a host that only lists** (nothing ended), to see what the rule names with each harness:

| Harness | Named as the seat's after the kill | Anything else named, or unnamed in its copy | The word after it came back |
|---|---|---|---|
| Codex | 1: the worker's own `sleep`, written down itself, working in its copy | nothing | mango, taken up |
| Devin | 1: the worker's own `sleep`, written down itself, working in its copy | nothing | mango, on a new conversation (told again) |
| Claude Code | 0 | nothing | mango, taken up |
| Pi | 0 | nothing | mango, taken up |
| Muse Code | 0 | nothing | mango, on a new conversation (told again) |
| `agy` | 0 | nothing | mango, on a new conversation (told again) |

**Then with a host that ends**, on the two that leave something:

| Harness | Left after the kill | At the end | The seat's line |
|---|---|---|---|
| Codex | 1 | 0 | "its terminal before this one left running in a task's copy, and it was ended: sleep 300.7328 (pid 55040)" |
| Devin | 1 | 0 | "its terminal before this one left running in a task's copy, and it was ended: sleep 300.7564 (pid 36567)" |

These two runs were at `5f2c71c`, before the rework below; Codex and Devin were run again with ending on after each rework, last at `a2a5550`: on each, 1 left after the kill, written down itself, working in its copy; 0 at the end; the worker's line: "left running in its copy by an earlier terminal of its, or by something that terminal had started, and it was ended: sleep (pid 69758)" (Codex, the word taken up), "…sleep (pid 54238)" (Devin); nothing else named [live].

**Devin, stopped and started once before its command** (`CF4_LIVE_STOP_FIRST=1`, at `a2a5550`; T-63 asked whether a helper of Devin's outlives its terminal, so that the next terminal's command would come from a process written down for the terminal the host had ended, and be left alone): the command of the seat's **second** terminal was written down itself, was the one thing named after the kill, and was ended; the line as above [live]. One run, one command.

**The host program ends what was left** (the owner's yes of 2026-11-30, after T-79). It listed only between T-79 and that yes.

## Looked at by another member

| Task | By | Verdict |
|---|---|---|
| T-57 | Claude Opus 5.5 | the ending at `28fb398`: "Not ready: 2 findings block." A build server one seat started (Gradle's daemon, sccache's server) had another seat's job ended as the first seat's, at any start of the first seat, with default settings; and a process that ended by itself while it was looked for was said to be left running. **Both fixed from failing tests** (`9d4f33a`): who vouches, and where things are ended, as above; four outcomes for where a process works. What held in that look: unique ids and starters cannot name a stranger; a signal goes by number and version to the very process that was judged; it never runs while a terminal of the seat's is alive; the host is never named |
| T-59 | Claude Opus 5.5 | the reworked ending at `9d4f33a`: "Not ready: 1 finding blocks", the one case named as left (a server inside the seat's own copy). Both findings of T-57 are fixed. Its owner's list, taken as findings and **fixed from its own probes** (`14978c6`): an ordinary start ended what an accept had kept a copy for (the ending now runs only after a killed host); a job a server ran for someone else in the project was said to be what the seat's terminal left (said now as "started by something its terminal left running"); a path longer than the system returns came back as another path; the forgetting of rows could drop one just written. Its probes are in the suite |
| T-61 | Claude Opus 5.5 | the ending at `14978c6`: "Not ready: 1 finding blocks." Jobs the host had written down through a server in the seat's own copy were said, after a killed host, to be what the seat's terminal left, with their command lines. And from its owner's list, two it advised fixing before the ending is turned on: after a harness that ended by itself, and after an orderly stop, a command that ran on was neither ended nor said. **All three fixed from its own probes** (`a8ab253`): what is said claims only what is known; and how a terminal ended decides whether what it left is ended or only said, as above. Its probes are in the suite |
| T-63 | Claude Opus 5.5 | the ending at `a8ab253`: "Not ready: 1 finding blocks." Everything else it tried held, the named exception too. A stop, an accept, a close or a quit that came **after a harness had ended by itself** marked every row of the seat as of a terminal the board ended: the command was left running at the seat's next start and said to be the board's doing, with default settings and ordinary actions. **Fixed from its three probes** (`a2a5550`): each row is of one terminal, and a host marks only the terminal it ended while that terminal lived; what an accept kept the copy with is said as that. From its owner's list: "by its terminal before this one" was said of any earlier terminal (now "by an earlier terminal of its"); and its question about Devin is answered live, below. Its probes are in the suite |
| T-65 | Claude Opus 5.5 | the ending at `f33219a`: **"Ready: nothing blocks."** "I found no case where a process other than the seat's is ended, apart from the exception you named. I also found nothing on the line that is untrue." Its three probes of T-63 pass and none on timing; its new probe (what a host-ended terminal left starts a job while the next terminal runs: not written down, left alone, said truly) passes and is in the suite. **Its owner's list, none of it over the bar:** two windows of a few milliseconds (a harness that ends by itself in the same moment as the person's stop, accept or quit is marked as the host's doing, and its command is left alone and said so); a program still listed from an earlier terminal is ended by a later ending and not marked; short-lived children of a leftover are listed by a number that is gone a moment later; a preview that is meant to stay is said at every start. And one test outside the ending failed once for it under load, on timing: fixed |

| T-79 | GPT-6.2 Astra | the rule with the project's folder in place of a seat's own copy, at `bc6ce23`: **"Not ready: 4 findings block."** A job a dispatcher outside the project started for the person after the host was killed was ended, because its starter had been written down; a job the person asked of a dispatcher in a team member's terminal session was ended, the dispatcher spared; a process that changed its folder during the grace got the other's outcome and was said to be where it was not; and a program under `Build Tools/` was said to be "Build". Its probes are in the suite as tests of what is so now |

**The five looks T-57 to T-65 were at the rule that ended only in a team member's own copy of its task.** T-79 showed that, in one folder, the part that inferred at a start whose a process was is what fails. Since T-79: nothing is inferred at a start, nothing is written down for a terminal that is gone, and no folder is in the rule. Of T-79's four: the first and the third are closed [test]; the fourth is fixed [test]; the second is how far the ending goes, and is the owner's (below). The owner said yes to that width on 2026-11-30. Not yet looked at again.

What these runs are, and are not: one command (`sleep`), one worker, small models, a scratch project. No harness started anything of its own that outlived its terminal here. Codex's own background server, which it shares between sessions, is never started or joined by a seat: the adapter always starts Codex with `--no-daemon` [test]. A harness that starts something of its own in other use would be written down as that team member's if its harness started it while its terminal lived, and ended at its next start where the host ends.

Settings files, by their times (names and times only; nothing read): `~/.claude.json` changed during the runs, as it does whenever this session, which is itself Claude Code, writes it. No other settings file of the six harnesses changed.

## What a killed host leaves, and what proves whose it is

Checked before any of the ending is built [probe: `leftover.sh`, `leftover2.sh`; Codex and Devin; each with the same harness started by hand in the same folder beside it].

- **On Codex and Devin the agent's running command outlives the host and the harness.** It is in a session and a process group of its own, has no terminal, and gets launchd for a parent. Nothing was left in the session the terminal's own program began.
- **Nothing on such a leftover says whose it is** to a host that comes later: not its session, its group, its folder (the seat's folder; for the Chief that is the person's own project), its name or its start time. A mark in its environment cannot be read either: macOS gives another process the arguments of a program of its own (`/bin/sleep`, `/bin/sh`, `/bin/bash`, `/usr/bin/tail`) and not its variables.
- **What the system itself keeps does:** each process has a unique id that is never reused in a boot, and keeps the unique id of whoever started it and the version of whoever forked it after that one is dead. On Codex the leftover names the terminal's own program; on Devin a helper of Devin's that is there from the start, before any turn. Neither program's version changed after launch.
- **Where this comes from:** ConsensFlow 3's close ends what a window started, by the process that started each and by the session its program leads. Its design for what is a window's after a restart (D5, `owned-process-identity.md`) is built on branches and is not landed; it says that where it cannot say all of it, it says which part it cannot, and nothing is taken as stopped. Here: written down with the boot's id while the terminal lives; signalled only by number and version together; nothing ended on a name, a folder, a session read at a start, or a start time. **Where a process is left alone, the team member is started all the same,** and its line says why: the owner's yes of 2026-11-30 ("q2 yes"), as ConsensFlow 3, which never keeps a team member paused for something left running. On 2026-11-29 he had asked for it to be kept paused.
- **Checked on this Mac before building on it** [probe]: of 858 processes no two shared a unique id or a version; versions are used up at about forty million a day here, so they begin again after about a hundred days, and a version is believed only from a process that came before and near in unique ids.

## Not done

- **Devin, Muse Code, `agy`:** each start is a new conversation. Their names are learnt after the launch, each its own way (probed on 2026-11-29; in the spec).
- **macOS only.** On any other system nothing is written down and nothing is ended; Windows needs its own way (a Job Object).
- **The Chief's leftovers** are ended at its next start where the host ends, as any team member's [test]. With a real Codex Chief that had had a turn, nothing was written down for it that outlived the host [live].
- **A command whose shell lived under a quarter of a second and was gone before any look**, and that left the terminal's session, names nobody the board wrote down: it is not seen at all, and runs on.
- **What is written down** is forgotten at the seat's next start when nothing of theirs runs, and, once there are more than 256 rows, whatever names nothing any more [test]. Measured on the stand-in [test, run by name]: a turn of 16 s that started about 1200 processes wrote 637 rows; reading them back took 0.6 ms and one look at every process with the rule 1.7 ms. Not pruned, and not measured over a day of real builds.
- **The window** has the Paused line with Resume on the board and Close in the bar [test: `paused.test.tsx`]. **Tried with a seat that comes back** (2026-11-30, the window's pages in a browser, through the dev page, against the real host program on a scratch home; a real Codex worker in a scratch project) [live]: the worker's `sleep` was running; the host was killed; a new host opened the store; the page showed "Paused. No seat is started until you resume this project." and the worker as "Terminal closed"; **Resume was pressed in the page**; the line went, the worker showed "Working", its old command (pid 94104) was gone, and the board said so. **Found by trying it: the window showed no seat's note**, so what was ended was said on the command line only. Fixed from a failing test (`screens.test.tsx`), and seen in the page (with the rule of that day): the worker's row read "left running in its copy by an earlier terminal of its, or by something that terminal had started, and it was ended: sleep (pid 94104)". The worker then ran its command again to the end and finished its task, naming the word it had been given. (The word was in the task's own note this time, so this run does not show the same conversation; `live_resume_codex` does.) **Not yet tried in the built app** (the pages are the same; the shell around them is not). A paused seat's row still names the command-line way to resume, beside the button.
- **An old terminal's request after its replacement started** is not refused yet.
- **A read whose answer was lost, across a terminal or host that died.**
- **Seen on the stand-in only:** the Chief coming back to its conversation (the live runs bring back a worker).
- **From T-65's list, still so:** a harness that ends by itself in the same few milliseconds as the person's stop, accept or quit is taken for the host's doing, and its command is left alone and said so. **From T-79's list:** a host killed while it is ending what was left loses what it had said; the next start asks again what still runs and says only that [probe].
- **A preview that is meant to stay is said again at every start of the seat** for as long as it runs (T-63's owner's list): true each time, and more than is needed.
- **How far the ending goes, as the owner said yes to it** (2026-11-30, "do as you recommend", after ConsensFlow 3's close was set out to him): what a team member's terminal started while it lived, and what those started while it lived, is that terminal's wherever it works, as ConsensFlow 3's close takes it. So a job a server it started was running at that moment, for the person or another team member, is ended with the server at the team member's next start after a crash [test: a server in a folder of its own, a server in the project's folder, a server in the terminal's session]. What such a server starts after the terminal is gone is never ended [test].
