# CF4-17 — Accept merges what was shown

**What a look at a task shows is what an accept does to the project, and nothing else is merged. A look merges the work as an accept would, in objects nothing points at, and shows the difference between the project as it is and that merge; its name is of that merge, the task and the branch. An accept names the work again and compares; anything else asks for another look. A merge made just before the host stopped is found when it opens again. A seat is given the same message again when it reads twice in a turn, also across a permission prompt. A harness's own error on an open task tells the Chief once. Two members who did not write it have looked at it, accept six times. The turn's rule is "ready: nothing blocks" (T-52). Accept was "not ready" each time, six times: every earlier finding gone, and new ones from deeper corners of git each round; every one is fixed here from a failing test, and a seventh look is asked for. Accept has not yet passed an independent look.**

The second piece of step 6; the first is in `answer.md`. Run on 2026-11-29 and 30 on macOS 27.0.1, at `1f231e3`. Written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** a reviewer's own test; **[inf]** my inference.

## Run it

```sh
cargo test                                             # 514 pass, 55 ignored, no model called
cargo test -p cf4 --test contract -- what_is_shown_is_what_the_accept_does      # the owner's case
cargo test -p cf4 --test contract live_prompt_devin -- --ignored --nocapture --exact   # live, on your login
```

The second is the owner's test: main gains a file, the worker takes main into its copy and deletes that file, and the Chief's diff must show the deletion before an accept can put it on main. The last starts a real Devin Chief under its ordinary approval and answers each of its questions "yes, this once"; put `agy` for `devin`.

The window's tests: 188 with `CF4_HOST_BIN`, 186 and 2 skipped without.

## The fault, and the owner's three cases

The owner's first paste, 2026-11-29: "The diff showed reviewed version. I changed the file to later version, then called Accept. CF4 returned Merged, and later version landed on main." Accept merged whatever was in the task's copy at that moment.

His second, the same day, after the first version of the fix: "Make the reviewed diff match what Accept will change. Build the displayed diff and its review ID from the same immutable Git snapshot, using the same merge base as Accept. Bind the review to the task and target branch. The test I care about is this: main gains a file, the worker incorporates main and then deletes that file. The Chief must see the deletion before Accept can put it on main. If the reviewed inputs change, ask for another look." Then: "Keep the same inbox message across a permission prompt … Verify that sequence on Devin and agy with their ordinary approval settings." And: "Tell the Chief when a worker's harness reports an error."

| He asked | What is so |
|---|---|
| The diff and its review ID from the same immutable Git snapshot | A look makes the work a commit (its tree, on the copy's own last commit), merges it into the commit the project has checked out as an accept would, and names one commit object: the merged tree, on the project's commit, with the task and the branch in its message. Nothing points at any of it; nothing in the copy or the project changes. The files and the patch are read from those objects, never from the folder [test] |
| Using the same merge base as Accept | More than the same base: the same merge. What is shown is the difference between the project's commit and the merged tree, which is what the accept installs. (Shown against one common commit, a file the project had renamed since was shown under its old name, and with histories that cross a deletion was missing: T-49.) [test] |
| Bound to the task and target branch | Both are in the snapshot: the same files under another task's number, or to go into another branch, have another name [test] |
| His test | `what_is_shown_is_what_the_accept_does_to_the_project`: the Chief's diff says "Deleted policy.txt" and "-the policy"; accepted by that name, the file goes. It failed before, with nothing shown [test] |
| If the reviewed inputs change, ask for another look | The accept names its own merge the same way and compares: other work, another commit of the project's, another task or another branch is refused with "look again", and nothing is merged. So the project moving on is a reason to look again, as the work changing is. A task that is sent back is looked at afresh [test] |
| The same inbox message across a permission prompt | A turn begins when work is reported after idle, done or nothing; working again after a question is the same turn. The second read gives A again; B waits [test] [live: Devin and `agy`, ordinary approval, each on the first run] |
| A harness error on an open task tells the Chief | One note naming the worker and the task, with what the harness said with its report; the task is left as it is. An approval prompt tells nobody [test] |

## How it holds

- **What is compared is what is merged.** The copy's changes are committed and merged without touching the project; that very merge, on the project's commit, for the task and the branch, is named and compared with what was shown, and is then what the project is stepped onto. The folder is not read again after [test: `what_a_look_shows_is_what_the_accept_does_when_the_project_renamed_the_file_meanwhile`, `…_when_histories_cross` compare the look's list with `git diff` across the accept].
- **Work that cannot be merged** is shown as what it changed, with a note of where it conflicts; an accept refuses it, as before.
- **Git's own settings cannot hide a submodule that moved** (`ignore = all`, `diff.ignoreSubmodules`): every listing, in the look and in the accept, asks for all of them [test].
- **What was shown is what was named,** whatever is written in the copy meanwhile: the picture is read from the look's own two objects [test].
- **A rename names both files:** "README.md → manual.md", and the patch says "rename from" and "rename to" [test].
- **A repository of its own inside the copy,** which the project does not declare as a submodule, would go in as a link to a commit the project does not have, with none of its files. It is said when it is looked at ("Note: A git repository of its own is inside the copy: vendor …") and refused by the accept [test].
- **Files that are only lent to the copy** and were staged there (a worker's `git add -A`, where the project's own ignore file lets the name through) are named by the look and not shown. The accept refuses them by name before anything is committed, with how to unstage them; unstaged, the work goes in without them [test].
- **Each reader's look is their own.** The person's is not the Chief's, nor one seat's another's [test].
- **The window names what it draws.** It reads the changes again whenever the board changes, so the host writes nothing down from its reads. Work that takes the place of what was open is not accepted until the person presses "I have looked at them": also when a reading failed in between. With no changes on the screen, Accept lays them open and asks nothing of the board [test: the drawer is drawn and its buttons pressed].
- **A commit hook of the project's** that rewrites a file as the copy is committed makes other work than was shown: refused once and said as what it is; merged after a second look [test].
- **A name that is not text** given to the board's `task_accept` tool is refused; it used to be taken for no name [test].
- **A file staged one way and in the folder as the last commit has it** leaves nothing to commit, and the accept goes through. The project switched to another branch at the same commit in the moment of the merge: nothing is merged [test].
- **A look writes nothing in the checkout:** it takes none of git's optional locks, and its own index is written whole [inf: by the options it passes; the look's test compares what is staged, the files and the last commit before and after].

## The two looks

| Look | By | Of | Verdict, and what became of it |
|---|---|---|---|
| T-47 | GPT-6.2 Astra | accept and the reopen, at `748db96` | "Not ready: 11 findings block." Sorted by the step's bar by me. **One root, four findings, over the bar** (the picture compared with the task's first commit, not the merge's base; the name was the tree alone; the patch read from the folder between two readings; a rename hid the old name and a repository inside the copy went in as a link): rebuilt as above. **Over the bar:** a failed refresh in the window let other work pass as the first shown (fixed); a permission prompt lost the repeat read (fixed); a name given as a number was taken for none (fixed). **Fixed before it reported:** a removed copy said to be kept (`a4cb8f3`). **Wording:** "the merge was made" said of a task with nothing to merge; now "its work is in the project". **Fixed though not over the bar:** a staged-only draft made the accept fail once; the branch switched in the moment of the merge. **Left, for the owner's list:** a commit that reached the branch by hand and was reverted before the board opened finishes the task; a draft that is only staged is dropped from the copy's index by the accept; an accept in the middle of an unresolved merge commits the conflict markers, which the look shows [probe] |
| T-48 | Claude Opus 5.5 | the repeat read, at `eaee1cf` | "Not ready: 1 finding blocks." A question inside a turn was taken for a new turn: the second read brought the next message, and a lost answer stayed lost; for Devin and `agy`, which ask before every `cf4 inbox`, one message a turn was one a read. Fixed. **Left, for the owner's list:** a first read that brought only the seat's place, then a message in the same turn: the place is said twice [probe] |

| T-49 | GPT-6.2 Astra | accept again, at `141ff88` | "Not ready: 5 findings block." All eleven of T-47's no longer reproduce. **Over the bar:** the picture against one common commit was still not the merge (a rename on main; histories that cross): the look is now the merge itself. Git's submodule settings hid a moved dependency: every listing asks for all. A staged loan gave a refusal that repeated with a false reason: refused by name before anything is committed. **Wording, fixed:** a copy whose removal was itself cut short was said to be "kept at" a folder that was gone; the error note after a rework said nothing had been reported. **Left, for the owner's list:** a question between two error reports in one turn can bring the warning twice [probe] |
| T-50 | Claude Opus 5.5 | the turn's rule again, at `141ff88` | "Not ready: 1 finding blocks." The repeat read holds across a question. An older rule it exposed: a turn that ends after a question the person dismissed (working, waiting, done) was no turn's end, so no reminder and no note: the task sat open with no reason shown. Fixed: whether a turn is under way is kept in one place, and its reported end ends it whatever came before. **Also fixed:** an error the harness gets over by itself is not told of (it is told when it still stands two seconds later); the seat's line says "its harness reports an error"; no diff is offered for a task not yet read. **Left, for the owner's list:** one note for a round, so a worker that went on after an error and then went quiet leaves "error" as the Chief's last word; a harness that never reports a turn's end is given the same message at every read [probe] |

| T-51 | GPT-6.2 Astra | accept a third time, at `f086219` | "Not ready: 7 findings block." All of T-47's and T-49's no longer reproduce. **Fixed, each from a failing test** (`a739aa1`): a file the project has under a name that was lent was left out of the picture as "lent"; the person's `merge.autostash` let the step unstage their changes or leave their checkout in conflict; a merge driver's own line was read as git's answer; the patch was drawn by the copy's older `.gitattributes`; bytes that are no UTF-8 showed two different lines alike; a loan in the copy's own commits was answered with "unstage it"; and, from its other checks, a file taken away with `git rm` made the look and the accept fail, and a look at work that conflicts ended with the command to merge it. **Left, for the owner's list:** a hook of the project's that commits after a merge takes the person's own staged changes into its commit (as after any merge of theirs); a merge driver that writes git's side label into its result; a type change is listed as "Modified"; recovery says a copy's folder is gone when it may not look into the copies folder [probe] |
| T-52 | Claude Opus 5.5 | the turn's rule a third time, at `f086219` | **"Ready: nothing blocks."** A worker whose turn ends on a dismissed question is reminded, and the Chief is told; nothing is counted twice; one terminal's telling never answers for another's. **Left, for the owner's list:** a turn that ends on "idle" and never "done" after a question is still no turn's end (none of the six is known to do that; counting idle could remind a worker in the middle of a turn); an error that ends the turn within two seconds is told of as silence; an error on the Chief's own seat tells nobody [probe] |

| T-53 | GPT-6.2 Astra | accept a fourth time, at `a739aa1` | "Not ready: 7 findings block." T-51's original cases pass. **Fixed, each from a failing test** (`c548fbe`): a merge driver that prints an object's id had its line taken for the merged tree (the look said nothing changed, the accept said merged, the worker's paragraph was missing); a project that is a folder inside its repository was shown only what was under the folder; "lent" was read off the merged picture, so a file the merge put under a lent name was merged unseen and a loan git paired as a rename was shown; a merge the worker had begun and not finished was finished by the accept's commit; a task that changed `.gitattributes` and the file it hid showed "binary files differ"; a byte and the characters that spell it were shown alike; a hook's later commit was named as the merge. And, for the class of them: the look's list and patch are now asked of git's own tree comparison, which goes by none of the person's display settings [probe] |

What held in T-47's look: changed work between look and accept refused; the rewriting hook; a rejecting hook and a dirty destination leave the project intact; person, window, worker and Chief looks stay separate; detached HEAD, sparse checkout, modes, symlinks, file-to-folder, CRLF, clean filters, ignored files and lent paths; the recorded branch found when another is checked out; a missing project or renamed branch keeps what was written down, with a reason.

What held in T-49's: a rewound or rebased main and a change of branch refuse the old name; ordinary submodule updates and removals; names the same across a change of user name, signing and commit template, in SHA-1 and SHA-256 repositories; looking leaves the index, refs and reflogs as they were; the window's reducer through a failed refresh; a number given for a name is refused. In T-50's: a question before any work begins no turn; the worker's words are measured from the turn's real start; the error note is sent once for a round, and each command it names is its reader's to run.

| T-54 | GPT-6.2 Astra | accept a fifth time, at `acd85d3` | "Not ready: 6 findings block." T-53's seven hold. **Fixed, each from a failing test** (`080475c`): a project that is a folder inside its repository was shown another file's size and a lent file's text (now refused: a project is the top folder of its git repository, said with where the top is); a driver that writes a tree's id and a NUL had it taken for the merge (git's answer is read from the end); a staged loan was shown when the project came to track that name (one rule for look and accept of what a loan is); a file taken away beside a loan was hidden with it and the look said "changed nothing yet" (loans are taken out of both trees first); a series of picks or reverts with one settled was accepted with the rest to do; a stopped `git am` was called a rebase [probe] |

| T-55 | GPT-6.2 Astra | accept a sixth time, at `080475c` | "Not ready: 5 findings block." T-54's six hold. Three classes were back for the third time, so each is **closed by its cause, by refusing more** (`28fb398`), each from a failing test: a merge driver's helper wrote a tree's id after git's answer (a driver is now run with what it writes sent to the error stream, and the answer is taken only when it is exactly git's; anything else is refused with the reason); a lent file's text came out under the name the project had renamed the file to (work that holds a loan is not drawn at all, and said to be so); a worker that only fast-forwarded to the project was refused for the project's own commit (only the copy's own commits count); the printed unstage command took a second file with it for a name like `[id].txt` (literal names); a series of picks whose pending subject was not UTF-8 looked finished (unfinished git work is found by the general check that goes by no list) [probe] |

| T-56 | GPT-6.2 Astra | accept a seventh time, at `59abb08` | "Not ready: 8 findings block." T-55's five hold. **Five fixed, each from a failing test** (`0eefa04`): keeping a driver's output out of git's answer had changed what two drivers did (a line is now put before the person's command and nothing after, it is handed on as the bytes it is, and no driver is left out for its name; tested against git's own merge); an object's id was listed as a file in conflict; a saved branch description and a finished merge of notes were called unfinished (what is in git's folder is said as what was found); a conflicted update inside a worker's submodule left the project pointing at a commit only that copy had (work that moves a submodule is shown, said, and not merged). **Three about lent files**, closed as far as can be promised (`f458526`, each from a failing test; see "Lent files" below): a folder moved with `git mv` carried a lent file with it and it was merged; a merge driver's diagnostic printed a lent line; after the project published a lent file, a worker's edit to it was left out of the look. |
| T-58 | GPT-6.2 Astra | a new rule for lent files, attacked **before it was built** | "The rule fails: 11 cases", six of them with default settings and an ordinary action. No rule by name, by the file itself or by content can tell a private file from the worker's own in every case; and one case is not about lent files at all: **an accept merges the worker's own commits, so text that a commit added and a later one took away is in the project's history though the look, rightly, showed no change.** Not built. With the owner: whether an accepted task lands as one commit. |

| T-60 | GPT-6.2 Astra | accept an eighth time, at `38ec4bd` | "Not ready: 6 findings block", four with default settings and ordinary actions, **all four in code written after the seventh look**. T-56's and T-58's cases hold. **Fixed, each from a failing test** (`49758dc`): work that had landed once and been reverted was called merged without being landed, and its copy and branch were removed (whether work is in the project is now asked of what the project's files would become, not of a landing commit's line); one published file of a lent folder took the whole folder out of what is compared and kept; a lent file over 4 MiB, one sixteen folders down, and a lent link were not compared and nothing said so; a look that was withheld said "It conflicts with the project in ."; a hook that stages as a commit is made brought lent bytes in after the last whole look for them; making the look's tree handed a copy of a lent file to a clean filter, which printed it. **And found by myself in that fix before asking again** (`454c682`): a tracked template with the bytes of a lent file had the work refused for a file the worker never touched; a look with 20,000 lent files took six to eight seconds (now 1.7 s, measured); a file name that reads as a pattern was handed to git as one |

| T-62 | GPT-6.2 Astra | accept a ninth time, at `454c682` | "Not ready: 7 findings block", three with default settings and ordinary actions. T-60's six hold. **Fixed, each from a failing test** (`1f231e3`): the cleanup deleted the last branch that held a worker's commit, because under the project's own `merge=union` merging it would change nothing (a copy or branch now goes only when merging it would change nothing **and** a commit of the project's is what merging it made); a branch whose commits the person had picked one by one was said to have landed "as one commit" (said now as what is so); a lent file whose mode alone changed, one over the look's reading limit and the 257th of many were left out without a word, and the CLI said "has changed nothing yet" (the mode is compared, how many were not read is said, and "nothing yet" is not said beside a note); a lent file that could not be read was compared as no match, and its text landed under another name (what cannot be read or listed cannot be compared: the work is not shown or merged until it can); a lent file's bytes in a link, and a lent link's in a file, passed (bytes are compared whatever holds them); a filter of the project's that stores a file otherwise than it is let a copy through, and the project's folder got the lent file byte for byte (the work is compared as git stores it **and** as it is in the copy's folder); a hook that wrote a new lent file as the commit was made was checked against the list made before it (listed again after the commit). **Not fixed, and no longer promised:** that a filter of the project's never sees a copy of a lent file (see "Lent files"). **Below the bar, fixed with them:** bytes the project holds were refused when unstaged, as a link, or with two-byte line ends; a thousand work files as long as a lent file cost one git each (one git reads them all). **Below the bar, left:** a landing the project reworked before its copy was cleaned up keeps the copy, with the true reason, and it goes on the person's word [probe] |

**Accept has not passed a look.** Nine looks: 11, 5, 7, 7, 6, 5, 8, 6 and 7 findings. **A tenth is asked for,** of what changed since the ninth. Lent files have come back in five looks running: each look found exact bytes that got through another way. So what is promised of them is now only what is decided by a name; finding a lent file's bytes elsewhere is a check, with its limits listed, and is said to be one (below).

## Lent files: what is promised, and what is not

Files a project lends to each copy (`.worktreeinclude`: a local `.env`, say) are the person's own and belong in no commit. After five looks at them, and an attack on a rule for them before it was built:

**Promised: by name** [test]

- **The board never stages, shows or lands a file under a lent name.** What a worker puts under one is left out of the work, and said. One the project has since published, and the copy took through the project's own commits, is the project's file from then on: its changes are the work's, and no cleanup removes it. Answered file by file: one published file of a lent folder leaves the rest of the folder lent.
- **A lent file that is not as the project has it now is said,** by its name: its bytes, its kind, or who may run it. One of the same length and mode that was last written to at the same moment is taken as untouched (as git takes a file by its times; lending hands a file over with its times). Of those written to since, a look reads up to 256 files and 8 MiB, and **says how many it did not read**. The cleanup of a copy reads every one before anything is removed.

**A check, not a promise: a lent file's very bytes somewhere else** [test]

- Work that holds the exact bytes of a lent file at another path is **refused and named, not drawn, and no merge is run for it**. Compared: every lent file and link, as it is now in the copy and in the project's folder, also with its two-byte line ends as one; whatever kind of thing holds the bytes (a file's may be a link's); the work **as git stores it and as it is in the copy's folder**; and again, against the lent files listed afresh, after the accept's own commit. Nothing is deleted for a match.
- **What cannot be compared is not shown:** a lent file that cannot be read, or a lent folder that cannot be listed, keeps the work from being shown or merged until it can, and that is said.
- **Bytes the project itself holds are nobody's secret:** what the project's commit, or a commit the copy and the project both have, holds at any path is not refused, staged or not, as a link too.
- **Its limits. One changed byte passes it.** Text made from a lent file (a copy of `.env.local` with a line changed) is the worker's file as far as anyone can tell: it is staged, and **shown at the look, which is where it has to be caught**. Two files made apart with the same bytes are the same to the board, and the refusal says so. ConsensFlow 3 has nothing here: its workers write in the project's own folder.

What the owner's 29 project folders lend today: none has a `.worktreeinclude`; each lends the few harness files that are lent by default (`CLAUDE.md`, `AGENTS.md`, `.mcp.json`, `.claude/settings.local.json`, and the harness folders), where they are there and not tracked.

**Not promised:**

- **That a filter of the project's never sees a copy of a lent file** (T-62). A filter (`clean`, large-file storage) is handed a changed file whenever git reads the copy: at the worker's own `git status`, and at the board's, of a file git already tracks. Held, and no more: a **new** file with a lent file's bytes is not staged by the board, so not through a filter by the board's hand [test]; and such work is not shown or landed.
- **A project's own history adopted by `git reset --mixed`:** the copy then has the published path in a commit both have, while the file on disk is still the lent one; it is the project's file by the rule, and is shown (T-60's owner's list).

## An accepted task lands as one commit

A look shows what the project's files become. An accept used to merge the copy's own commits, so what one of them added and a later one took away was in the project's history, readable from a parent commit, though the look, rightly, showed no change (T-58, with default settings and an ordinary action). That was so for any content, not only lent files.

Since `38ec4bd` **the work lands as one commit of the board's**, on the project's own commit, holding the tree that was shown; it has one parent, and its message names the task and the work it landed (`Cf4-Work: <the copy's last commit>`). The copy's own commits stay out of the project's history [test: `what_a_commit_of_the_copys_own_added_and_a_later_one_took_away_never_reaches_the_project`]. **A copy and its branch are removed only when the project holds the copy's work** (`git::held_by`): its last commit is one of the project's own; or merging it now would change nothing there **and** a commit on the project's own line is what merging it made [test]. Neither alone:

- **That merging it now changes nothing** is so, under a merge setting that keeps the project's side (`merge=union`, a driver), of work the project never took in: the cleanup deleted the last branch that held a worker's commit (T-62) [test: `a_branch_is_deleted_only_when_a_commit_of_the_projects_holds_its_work`].
- **That a commit once took it in** is so of work the person has taken back since: it is landed again, and its copy is kept until it is (T-60) [test: `work_that_landed_once_and_was_taken_back…`].
- **A line in a commit's message** that names the work says nothing by itself [test]. A landing the person reworded, and work the person picked commit by commit, are still known [test]; work that ends as it began holds nothing, and goes [test].

When the rule cannot tell, the copy is kept, the reason is said, and it goes on the person's word: a landing that was part of a larger commit of the person's own; one the project reworked before the cleanup [test]; one more than 60 commits back whose message was reworded.

**This is the owner's to say no to** (asked 2026-11-30, recommended yes, built on that recommendation): it is one commit, `38ec4bd`, and comes out as one. What it changes for the person: each accepted task is one commit in `git log`, and none of a worker's own commits; `git branch --merged` does not list a task's branch (the board deletes it itself).

Live at `38ec4bd`: a real Claude Code Chief looked at a stand-in worker's task and accepted it by the name its diff ends with, after 11 s [live].

## A read whose answer was lost

The board marks a message read when it hands it over. A second read in a turn gives that turn's message again, and no other, and says it is the same one. What came beside it comes again too: the seat's place on the board, and its task as it stands [test].

**Live, with ordinary approval** (`live_prompt_<harness>`, at `141ff88`, each on the first run): a real Chief is written A and B back to back; A asks it to read again in the same turn.

| Harness | Questions answered "yes, this once" | Between the two reads | The second read | B |
|---|---|---|---|---|
| Devin | 5 | a question, for the second `cf4 inbox` | "returned the same message (m-1) — it noted 'You were brought this earlier in this turn'" | still unread when the first answer came |
| `agy` | 6 | a question, for the second `cf4 inbox` | "second read: same" | still unread when the first answer came |

Each question was answered only when the screen showed the once-only choice taken: Devin's "Allow … Once", `agy`'s "1. Yes, run command". Never a choice that lasts longer; `agy`'s third choice writes to its settings. One of `agy`'s six questions named no `cf4` command on the lines the test keeps; what it asked to run was not recorded.

**Not covered:** the same after the terminal or the host has died. It goes with "seats come back".

## A harness's own error

An error a harness reports was held as a question is held: nothing typed to the seat, nobody told. Now a worker whose harness reports an error while it holds work under way (given and not yet read, being worked on, or waiting for an answer) is told of to the Chief, or to the person where there is none: once for the round, with what the harness said with its report, what would help, and the task left as it is [test: `a_harness_error_on_an_open_task_tells_the_chief_once_and_an_approval_waits_for_the_person`, `a_harness_that_errors_before_it_reads_its_task_leaves_no_work_queued_with_nobody_told`].

**Not seen with a real harness:** which of the six report an error of their own, and when, was not tried.

## A merge made just before the host stopped

- **Written down before it is made:** when every check has passed, the copy's own commit and the project's branch it goes into (store layout 11). Taken away when the task is written down as accepted [test].
- **Settled as the board opens, before any seat starts,** by what the project holds [test]: the commit is in that branch, and the task is finished and whoever asked is told ("T-1's work is in the project (…, in main). It was being accepted when the board stopped hearing of it …"), with the copy kept when its folder is there and listed no more when the accept had removed it already; it is not, and the task waits as before; the project cannot be read, and it stays written down with the reason told once.
- **How it was tried:** the three half-states are made by hand with the host stopped, and the host opened on them. T-47 also stopped a real host process in that gap. A kill in the gap from the suite waits for "seats come back".

## Live: a real Chief accepts

`live_accept_<harness>`, at `748db96`, each on the first run: Claude Code 9 s, Pi 16 s, Codex 29 s, Devin 31 s, Muse Code 39 s, `agy` 19 s; none was refused for not having looked. Run again after the look was rebuilt twice, at `1f22203`, each on the first run: Claude Code 11 s, Codex 28 s, both by the name the diff ends with; and Claude Code once more at `cf8ae54` (12 s). The other four were not run again: the command a Chief runs is the same, and what it is shown ends with the same line.

Settings files, by their times (names and times only; nothing read): `~/.claude.json` changed during the runs, as it does whenever this session, which is itself Claude Code, writes it. No other settings file of the six harnesses changed.

## Under load

Two tests failed once on a machine at load 38 and pass alone: a time limit that was too tight, and four tests that read a file before the seat's command had finished writing it. Both were faults of the tests. Three runs of the whole suite in a row passed at load 28.

## What the owner will meet

- **Accept comes after a look.** `cf4 task accept T-1` with no look before is refused, with the command to look. `cf4 task diff T-1` ends with the command that merges it as shown.
- **A task that is sent back is looked at again,** though its files be the same.
- **In the window,** when a task's changes change while they are open, Accept gives way to "Its changes were changed while you had them open" and a button, "I have looked at them".
- **A second `cf4 inbox` in one turn** gives the same message again, said to be the same.
- **A worker's harness error** brings the Chief one note.

## Not done, and not claimed

- **The seventh look** at accept: it has not passed one yet. Six looks (11, 5, 7, 7, 6 and 5 findings), each with every earlier finding gone and new ones from deeper corners of git. After the sixth, the three classes that kept coming back were closed by refusing more, not by more cases.
- **Refused now, with the reason shown, where it was handled before:** work whose merge runs a driver that writes into git's answer in a way that cannot be kept out; work that holds a lent file is not shown at all until the file is taken out; an accept while an operation of git's is under way in the copy that the worker can finish or give up, a bisect included (and not for anything else git keeps for a copy: a submodule's folder, a tool's folder, an editor's leftover; `59abb08`).
- **Work that moves a git submodule is not merged by the board.** It is shown and said. (None of the owner's 29 project folders has one.)
- **A project must be the top folder of its git repository.** A folder inside one is refused with where the top is. Say if a project in a subfolder is needed: it is a piece of work of its own (what is lent, where a seat starts, what a look names).
- **A look taken before the project moved on is no longer good:** after one task is accepted, the next is looked at again, though its own work is as it was. That is the price of naming the merge itself.
- **A Chief that means not to look is not stopped:** `cf4 task diff T-1 > /dev/null && cf4 task accept T-1` merges work it did not read.
- **May a Chief accept without the name?** Today yes: it merges what the board last showed it. The owner's to say whether it must always name the work.
- **An old terminal's request that arrives after its replacement started** is refused: with "seats come back".
- **The window's drawer was not pressed in the app itself.**
- **Windows:** nothing of ConsensFlow 4 runs there yet.
