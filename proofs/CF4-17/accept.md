# CF4-17 — Accept merges what was shown

**Accept merges the changes that were looked at, and no others. A look at a task's changes names the work it shows; an accept merges that work or nothing, and says "look again" when the work changed since. In the window, Accept sends the name of the changes on the screen. A merge made just before the host stopped is found when it opens again, and the task is written down as accepted. A real Chief on each of the six harnesses was brought a result, looked, and accepted, each on the first run. Not yet looked at by a member who did not write it.**

The second piece of step 6; the first is in `answer.md`. Run on 2026-11-29 on macOS 27.0, at `8b0aec8`. Written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[inf]** my inference.

## Run it

```sh
cargo test                                             # 409 pass, 44 ignored, no model called
cargo test -p cf4 --test contract -- accept_merges_the_work_that_was_shown      # the reported fault
cargo test -p cf4 --test contract live_accept_claude -- --ignored --nocapture --exact   # live, on your login
```

The last one starts a real Claude Code Chief in a scratch project, has a stand-in worker report a task, and waits for the Chief to look and accept. Put `pi`, `codex`, `devin`, `muse` or `agy` for `claude`.

The Rust suite passed three times in a row at `8b0aec8` (408 each), and three times in a row at the commit after it (409 each) on a machine at load 28, where two tests had failed once at load 38: a time limit that was too tight, and four tests that read a file before the seat's command had finished writing it. Both are fixed in the tests; neither was a fault of the product. The window's tests: 185 with `CF4_HOST_BIN`, 183 and 2 skipped without.

## The fault

The owner's paste of 2026-11-29: "The diff showed reviewed version. I changed the file to later version, then called Accept. CF4 returned Merged, and later version landed on main."

Accept merged whatever was in the task's copy at that moment. Written as a test before anything was changed, it failed with "T-1 is merged into the project" [test]. Checked the same day: a host killed in the middle of a turn left the agent's running command alive on Codex and on Devin. So the file can be written after the look with nobody meaning it.

## What was asked, and what is so

| The paste | What is so |
|---|---|
| "give each reviewable diff a Git tree ID covering uncommitted changes" | Each look answers with the tree a commit of the copy would hold now: what is staged, what is not, new files, files taken away, renames; lent files left out, as accept leaves them out. It is made in an index of its own. Nothing in the copy changes: what is staged, the files, the last commit, and nothing is left in git's folder [test] |
| "The UI and Chief would pass that ID on Accept" | `cf4 task diff T-1` ends with the command that merges it as shown: `cf4 task accept T-1 --shown 3f2a9c1d0b7e`. The window sends the name of the changes it draws. An accept with no name merges what the board last showed that reader, so a Chief that drops the name is not stuck; one that never looked is refused, with the command to look [test] [live] |
| "If the work changed, CF4 would show the new diff for review" | Refused, nothing merged, "look again". In the window the changes are read again and laid open [test] |

## How it holds

- **What is compared is what is merged.** The copy's changes are committed, and the tree of that very commit is compared with what was shown; the folder is not read again after. A write between the look and the commit is refused the same way [test].
- **A look while the folder is being written is refused:** its picture and its name might not be of the same work [inf: the name is taken before the picture and again after].
- **Each reader's look is their own.** The person's look is not the Chief's, nor one seat's another's [test].
- **The window's looks are its own.** It reads the changes again whenever the board changes, so what it was last sent is not what the person last read. The host writes nothing down from those reads; the window names what it draws. Work that takes the place of what was open is not accepted until the person presses "I have looked at them". With no changes on the screen, Accept lays them open and asks nothing of the board [test: the drawer is drawn and its buttons pressed].
- **A commit hook of the project's** that rewrites a file as the copy is committed makes other work than was shown. Refused once and said as what it is ("was changed as it was committed: by a commit hook of the project's, or…"); merged after a second look, with no hook run twice [test].
- **Files taken away or renamed** are part of the work that is named, in the folder or with git [test].
- **A name that names nothing** (too short, not a name) is refused with where the name is found [test].

Seen to fail with the rule taken out: the reported fault (accept as it was); the named accept (the name ignored; the window's looks written down).

## A read whose answer was lost

From the same paste: "If the host records an inbox read but the reply is lost, retrying that request should return the same message."

The board marks a message read when it hands it over. A seat that asked again in the same turn was told "nothing more for this turn": when the first answer had never arrived, the message was marked read and nobody had seen it. Now a second read in a turn gives that turn's message again, and no other, and says it is the same one so that it is not done twice. What came beside it comes again too: the seat's place on the board, and its task as it stands, which are said once for a terminal [test].

**Not covered:** the same after the terminal or the host has died. What a turn was brought is kept in the terminal's memory. It goes with "seats come back".

## A merge made just before the host stopped

From the same paste: "If Git finishes a merge and the host stops before updating the board, reopening should find the merge and mark the task accepted."

An accept merges, ends the seat's terminal, removes the copy, and then writes the task down as accepted. A host that stopped in between left the work in the project and the task waiting, with nobody answered.

- **Written down before it is made:** when every check has passed, the copy's own commit and the project's branch it goes into (store layout 11). Taken away when the task is written down as accepted [test].
- **Settled as the board opens, before any seat starts,** by what the project holds [test]:
  - the commit is in that branch: the task is finished, its copy kept (nobody looked at what its terminal left), and whoever asked is told: "T-1 is merged into the project (…, in main). The merge was made and the board had not written it down, so you were not answered. T-1 is finished now. Its copy was kept at …". When the accept had removed the copy already, the board lists none and the note says "Its copy is removed.";
  - it is not: the merge was not made; the task waits as before and nobody is told anything;
  - the project cannot be read: it stays written down, and whoever asked is told why, once. Nothing of this stops the open.
- **"Not in the branch" and "git could not say" are told apart:** a branch that is gone, a commit git does not know, a folder that is no repository are never "no" [test].
- **Asked again,** the accept is refused as before: "T-1 is finished: it was accepted and merged before" [test].
- An accept that ends without saying merged settles its own in the same way, at once.

**How it was tried:** the three half-states are made by hand with the host stopped (the merge written down and made, by the same call the host uses; the same with the copy removed; written down and not made), and the host opened on them. **Not tried:** a host killed outright in that gap. The helper that kills a host and opens it again on the same store belongs to "seats come back".

## Live: a real Chief accepts

`live_accept_<harness>`, at `748db96`, each on the first run. The Chief is real; the worker is the stand-in. The person writes what a person would ("when its result is brought to you, look at what it changed, and accept it if that is what it did"), and nothing about how to accept.

| Harness | Accepted after | Refused for not having looked | Its screen shows `--shown` |
|---|---|---|---|
| Claude Code | 9 s | no | yes |
| Pi | 16 s | no | not seen on its screen |
| Codex | 29 s | no | yes |
| Devin | 31 s | no | yes |
| Muse Code | 39 s | no | not seen on its screen |
| `agy` | 19 s | no | yes |

An ordinary task (given, sent back once, accepted by the person) ran on Claude Code and Codex at `f67c5c2`.

Settings files, by their times (names and times only; nothing read): `~/.claude.json` changed during the run, as it does whenever this session, which is itself Claude Code, writes it. No other settings file of the six harnesses changed.

## Three things the owner will meet

- **Accept comes after a look.** `cf4 task accept T-1` with no look before is refused, with the command to look. A script that accepts without looking now needs `cf4 task diff T-1` first.
- **In the window,** when a task's changes change while they are open, Accept gives way to "Its changes were changed while you had them open" and a button, "I have looked at them".
- **A second `cf4 inbox` in one turn** gives the same message again, said to be the same. It used to say "nothing more for this turn".

## Not done, and not claimed

- **Not yet looked at by a member who did not write it.** Asked on the board.
- **A Chief that means not to look is not stopped:** `cf4 task diff T-1 > /dev/null && cf4 task accept T-1` merges work it did not read. Naming the work proves the look's answer arrived; it cannot prove it was read.
- **From the same paste, not built here:** an old terminal's request that arrives after its replacement started is refused. It needs each terminal named to its seat, which "seats come back" adds.
- **The window's drawer was not pressed in the app itself:** its test draws the drawer and presses its buttons against a host that answers as the real one does; the two calls it makes were tried against the real host from the contract suite.
- **Windows:** nothing of ConsensFlow 4 runs there yet.
