# CF4-17 — Seats come back

**A project opens paused after the host was stopped or killed; one Resume brings back the Chief and each worker with unfinished work; a seat the person stopped stays stopped. On Claude Code, Pi and Codex a worker comes back to its own conversation: seen live through a host killed in the middle of the worker's command. What a seat's earlier terminal left running in the seat's own copy is ended as the seat comes back, and a stranger in the same folder runs on: looked at five times by a member who did not write it, passed at the fifth, and seen live on Codex and Devin. Not built yet: the conversation kept on Devin, Muse Code and `agy`. Not yet tried: Resume and Close in the built app with seats that come back.**

The third piece of step 6, under way. Run on 2026-11-29 and 30 on macOS 27.0.1; the ending as of `a2a5550`, turned on in the commit after `07f455b`. Written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** a script of mine, read-only unless it says otherwise; **[inf]** my inference.

## Run it

```sh
cargo test -p cf4 --test contract -- a_project_opens_paused        # the three sentences, on the stand-in
cargo test -p cf4 --test contract -- a_resume_ends_what            # kill, reopen, Resume: the old command is gone, a stranger runs on
CF4_LIVE=1 CF4_LIVE_LEFTOVERS=end cargo test -p cf4 --test contract live_resume_codex -- --ignored --nocapture --exact   # live, on your login
```

The first two kill a host that is a process of its own, open another on the same store, and resume. The third does it with a real Codex worker and prints what was found and ended; put `claude` or `pi` for `codex`, or `live_left_devin`, `live_left_muse`, `live_left_agy`. Without `CF4_LIVE_LEFTOVERS=end` the new host only lists.

## What the owner asked, and what is so

His words, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and each worker with unfinished work, in their own conversations. A seat I explicitly stopped stays stopped." And when it is done: "kill the host while a worker command is running, reopen, press Resume, and verify that the worker continues its task in the same conversation, the old command is gone, and an unrelated session stays running", "on all six".

| He asked | What is so |
|---|---|
| Projects reopen paused | Every project the store holds when a host opens it is paused for that run: no seat is started for what is unread, nobody is told that a seat was not reached, and the board and each seat's line say so [test] |
| One Resume brings back the Chief and each worker with unfinished work | `cf4 project resume`: the person's Start for each seat that has somewhere to work and that they did not stop. A worker in the middle of its task is written one line and reads its task with it [test] |
| In their own conversations | On Claude Code, Pi and Codex [test] [live]. On the other three each start is still a new conversation |
| A seat I stopped stays stopped | So [test] |
| The old command is gone | Ended just before the worker's terminal is started again, **when the host is set to end** (the host program only lists for now: see "Looked at by another member"), and it is the seat's by what was written down while its terminal lived **and** works in a copy of a task that seat holds or held; the seat's line says what was ended, by its number [test] [live: Codex and Devin, 1 left after the kill and 0 once the worker was back]. On Claude Code, Pi, Muse Code and `agy` it goes with the host (0 left) [live] |
| An unrelated session stays running | A process of someone else's working in the same copy runs on, and the seat's line names it as "not known to be its own, left alone" (its program's name and number; nothing more of its command line) [test]. With each of the six real harnesses nothing but the worker's own command was named, and nothing unnamed worked in its copy [live] |
| Press Resume | `cf4 project resume` and `cf4 project close`; and in the window, Resume on the board's Paused line and Close in the bar [test] [seen against a real host through the dev page, with no seats]; not yet tried in the built app |

## How it is built

- **Paused** is kept for one run of the host and nowhere else: a host that is started again opens every project paused; a project added in the run is open [test].
- **Close** ends the project's terminals and pauses it. No seat is marked as stopped, and nobody is told that a terminal ended in the middle of a task [test].
- **The conversation** a launch is to be in is given to its harness's adapter: a new one under a name the host made, or an earlier one to take up. Its name is written down (store layout 12) once the harness has reported idle: the seat's own for the Chief, the task's for a worker; forgotten when the task is accepted and when the seat is changed [test].
- **A seat whose own arguments already say which conversation** (Claude Code's `--resume`, `--continue`, `--session-id` …; Pi's `--no-session`, `--session` …, each list from the harness's own `--help`) gets none added [test].
- **Claude Code:** `--session-id <uuid>` as it starts, `--resume <uuid>` to come back. **Pi:** `--session-id <id>` both times. **Codex** names its own session; the board hears the name with the agent's first call and writes it down then; it is taken up with Codex's own `resume <thread>` [test] [live].
- **What a seat's terminal runs is written down as the system tells it apart** (store layouts 14 to 16): a unique id that is never given to another process while the machine stays up, and a version. The terminal's program as it starts (taken only if it names this host as its starter); then whatever is the seat's by the rule, and whatever is in the session of a program that still runs, at each report of the harness and four times a second through a turn [test]. One reading of every process takes about half a millisecond [probe].
- **One rule says whose a running process is** (`cf_process::identity::theirs`): it is one that was written down, or whoever started or forked it is, however far down. Not a name, a folder, a command line, a terminal or a number. Whoever asks is never named [test].
- **Ended, or only said, by how that terminal ended.** Each row is written down for **one terminal** (the unique id of the terminal's own program), and what a host does to a seat's terminal says nothing of an earlier one. What is written down for a terminal **a host itself ended while it lived** (a stop, an accept, a close, the host's own orderly end) is marked so: the host ended then what it ends, and what still runs of that terminal was left on purpose or was out of its reach (a command that had already lost its starter). At the seat's next start it is **said and left alone** [test]. What is written down for a terminal that **no host saw end** (the host was killed) or that **ended by itself** (the harness crashed with its command running) is not marked, whatever stop, close or quit came afterwards and found no terminal there: what it left in the seat's copies is **ended** at the seat's next start [test]. One thing more is marked: what **an accept kept the seat's copy with** (it looked, found a program working there, kept the copy and said so) is said as that at the seat's next start, and left alone [test]. A terminal that runs is known by what was written down for it, not by what an earlier one left.
- **Ending** (`see_to_what_was_left`, just before a seat's terminal starts, and only while none of its terminals runs): what is the seat's by the rule and works in a copy of a task this seat holds or held (not anywhere under the task copies: another seat's copy is another seat's) is asked to end by number **and** version together, which the system delivers to that very process or to nobody [test] [probe: a wrong version reaches nobody; a process that has started another program since is not reached by what was read]; everything named is written down first, so what was the seat's through a shell stays the seat's once the shell has gone [test]; after two seconds what is still there is ended without asking; what is there after that is said. **The seat is started whatever comes of it**, and its line says what was done.
- **Who vouches:** one of the seat's that still **runs** vouches for what it starts only while it works in a folder of the seat's own (its copies; the project, for a Chief). A build server a seat's command started lives on in a folder of its own and runs other seats' jobs in their folders: the server is the seat's, the jobs are not [test].
- **Where a process works** is read from the system for that very process (about twenty microseconds [probe]). One that ended by itself while it was looked for is not spoken of; one whose folder the system will not tell is said as that [test].
- **Left alone and said:** the seat's that works outside its copies (the Chief's, in the project itself; a server in a folder of its own); what a terminal the host itself ended left; and whatever works in the seat's copy and is not the seat's by the rule.
- **What is said claims only what is known.** Of each, the program's name and its number, never more of its command line. Of whose it was: left "by an earlier terminal of its, or by something that terminal had started". A server a terminal started in the seat's own copy runs the jobs of whoever calls it, and nothing tells one of those from the seat's own [test].
- **Where none of it can be trusted** (another system; a reading or a sending that fails its own check on a child of the host's own, as it opens), nothing is written down or ended, and it is listed.
- **A conversation that cannot be taken up:** Claude Code ends at once when asked to resume a name it has no conversation for [probe: one that never had a turn: "No conversation found with session ID"]. A terminal that was started to take a conversation up and ended before it got as far as idle is started once more on a new conversation, and its line says so; it is not counted as a start that failed [test]. Pi takes up a conversation that never had a turn [probe].

## Live: a real worker through a killed host

`live_resume_<harness>` and `live_left_<harness>`, at the commit after `a00c99e`, each on the first run, small models, never-ask only in the scratch folder. The worker is told a word that is written nowhere and asked to run a long command; the host (a process of its own) is killed while it runs; a new host opens the store; one Resume; the worker is asked to write the word. Each run first printed everything the rule named, with how, and everything working in the copy that nothing named.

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

**The host program ends what was left** since the ending passed its fifth look (T-65: "Ready: nothing blocks"). It had only listed it from the first look on (`5bdd5f6`).

## Looked at by another member

| Task | By | Verdict |
|---|---|---|
| T-57 | Claude Opus 5.5 | the ending at `28fb398`: "Not ready: 2 findings block." A build server one seat started (Gradle's daemon, sccache's server) had another seat's job ended as the first seat's, at any start of the first seat, with default settings; and a process that ended by itself while it was looked for was said to be left running. **Both fixed from failing tests** (`9d4f33a`): who vouches, and where things are ended, as above; four outcomes for where a process works. What held in that look: unique ids and starters cannot name a stranger; a signal goes by number and version to the very process that was judged; it never runs while a terminal of the seat's is alive; the host is never named |
| T-59 | Claude Opus 5.5 | the reworked ending at `9d4f33a`: "Not ready: 1 finding blocks", the one case named as left (a server inside the seat's own copy). Both findings of T-57 are fixed. Its owner's list, taken as findings and **fixed from its own probes** (`14978c6`): an ordinary start ended what an accept had kept a copy for (the ending now runs only after a killed host); a job a server ran for someone else in the project was said to be what the seat's terminal left (said now as "started by something its terminal left running"); a path longer than the system returns came back as another path; the forgetting of rows could drop one just written. Its probes are in the suite |
| T-61 | Claude Opus 5.5 | the ending at `14978c6`: "Not ready: 1 finding blocks." Jobs the host had written down through a server in the seat's own copy were said, after a killed host, to be what the seat's terminal left, with their command lines. And from its owner's list, two it advised fixing before the ending is turned on: after a harness that ended by itself, and after an orderly stop, a command that ran on was neither ended nor said. **All three fixed from its own probes** (`a8ab253`): what is said claims only what is known; and how a terminal ended decides whether what it left is ended or only said, as above. Its probes are in the suite |
| T-63 | Claude Opus 5.5 | the ending at `a8ab253`: "Not ready: 1 finding blocks." Everything else it tried held, the named exception too. A stop, an accept, a close or a quit that came **after a harness had ended by itself** marked every row of the seat as of a terminal the board ended: the command was left running at the seat's next start and said to be the board's doing, with default settings and ordinary actions. **Fixed from its three probes** (`a2a5550`): each row is of one terminal, and a host marks only the terminal it ended while that terminal lived; what an accept kept the copy with is said as that. From its owner's list: "by its terminal before this one" was said of any earlier terminal (now "by an earlier terminal of its"); and its question about Devin is answered live, below. Its probes are in the suite |
| T-65 | Claude Opus 5.5 | the ending at `f33219a`: **"Ready: nothing blocks."** "I found no case where a process other than the seat's is ended, apart from the exception you named. I also found nothing on the line that is untrue." Its three probes of T-63 pass and none on timing; its new probe (what a host-ended terminal left starts a job while the next terminal runs: not written down, left alone, said truly) passes and is in the suite. **Its owner's list, none of it over the bar:** two windows of a few milliseconds (a harness that ends by itself in the same moment as the person's stop, accept or quit is marked as the host's doing, and its command is left alone and said so); a program still listed from an earlier terminal is ended by a later ending and not marked; short-lived children of a leftover are listed by a number that is gone a moment later; a preview that is meant to stay is said at every start. And one test outside the ending failed once for it under load, on timing: fixed |

What these runs are, and are not: one command (`sleep`), one worker, small models, a scratch project. No harness started anything of its own that outlived its terminal here. Codex's own background server, which it shares between sessions, is never started or joined by a seat: the adapter always starts Codex with `--no-daemon` [test]. A harness that starts something of its own in other use would be named as that seat's if the seat's harness started it, and ended only if it also works in a task's copy.

Settings files, by their times (names and times only; nothing read): `~/.claude.json` changed during the runs, as it does whenever this session, which is itself Claude Code, writes it. No other settings file of the six harnesses changed.

## What a killed host leaves, and what proves whose it is

Checked before any of the ending is built [probe: `leftover.sh`, `leftover2.sh`; Codex and Devin; each with the same harness started by hand in the same folder beside it].

- **On Codex and Devin the agent's running command outlives the host and the harness.** It is in a session and a process group of its own, has no terminal, and gets launchd for a parent. Nothing was left in the session the terminal's own program began.
- **Nothing on such a leftover says whose it is** to a host that comes later: not its session, its group, its folder (the seat's folder; for the Chief that is the person's own project), its name or its start time. A mark in its environment cannot be read either: macOS gives another process the arguments of a program of its own (`/bin/sleep`, `/bin/sh`, `/bin/bash`, `/usr/bin/tail`) and not its variables.
- **What the system itself keeps does:** each process has a unique id that is never reused in a boot, and keeps the unique id of whoever started it and the version of whoever forked it after that one is dead. On Codex the leftover names the terminal's own program; on Devin a helper of Devin's that is there from the start, before any turn. Neither program's version changed after launch.
- **The rule as built is ConsensFlow 3's** (its design D5, `owned-process-identity.md`): a process is the seat's when the host that is gone wrote its unique id down and it still runs, or when it names, as its starter or its forker, an identity that was written down. Written down with the boot's id; signalled only by number and version together; nothing ended on a name, a folder, a session or a start time. **One difference:** where it cannot be proved, the process is left alone and the reason is shown on the seat's line, and the seat is started all the same (D5 keeps it paused): a seat left unstarted for a process that may be the person's own would be a seat stuck on something that is not its fault.
- **Checked on this Mac before building on it** [probe]: of 858 processes no two shared a unique id or a version; versions are used up at about forty million a day here, so they begin again after about a hundred days, and a version is believed only from a process that came before and near in unique ids.

## Not done

- **Devin, Muse Code, `agy`:** each start is a new conversation. Their names are learnt after the launch, each its own way (probed on 2026-11-29; in the spec).
- **macOS only.** On any other system nothing is written down and nothing is ended; Windows needs its own way (a Job Object).
- **The Chief's leftovers** work in the project itself, which is not the board's: they are listed on its line and never ended.
- **A command whose shell lived under a quarter of a second and was gone before any look** names nobody the board wrote down: it is the seat's by nothing. If it works in the seat's copy it is listed as "not known to be its own"; anywhere else it is not seen at all.
- **What is written down** is forgotten at the seat's next start when nothing of theirs runs, and, once there are more than 256 rows, whatever names nothing any more [test]. Measured on the stand-in [test, run by name]: a turn of 16 s that started about 1200 processes wrote 637 rows; reading them back took 0.6 ms and one look at every process with the rule 1.7 ms. Not pruned, and not measured over a day of real builds.
- **The window** has the Paused line with Resume on the board and Close in the bar [test: `paused.test.tsx`; seen in a browser against a real host on a scratch home, through the dev page: a project that opened paused showed the line, Resume took it away, Close brought it back, and the host's own board said "Paused"]. That host had a project with no seats: **not yet tried in the built app, nor with seats that come back.** The seat's line (with what was ended) is shown as the note it already shows.
- **An old terminal's request after its replacement started** is not refused yet.
- **A read whose answer was lost, across a terminal or host that died.**
- **Seen on the stand-in only:** the Chief coming back to its conversation (the live runs bring back a worker).
- **The ending passed its fifth look** (T-57, T-59, T-61 and T-63: not ready, reworked each time; T-65: ready), and the host program ends what was left since then. Left from T-65's list: the two windows of a few milliseconds, and the wording noise above.
- **A preview that is meant to stay is said again at every start of the seat** for as long as it runs (T-63's owner's list): true each time, and more than is needed.
- **The one exception, the owner's to accept:** after a killed host, a server that a seat's command started **inside its own copy** (sccache started there, say) is one of the seat's leftovers there and is ended; a job it was running in that copy for someone else goes with it, and the seat's line names it among what was ended, as left "by an earlier terminal of its, or by something that terminal had started". Nothing tells such a job from the seat's own. A server that works in a folder of its own (Gradle's daemon) is left alone, with every job it runs.
