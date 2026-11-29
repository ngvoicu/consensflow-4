# CF4-16 — The window

**ConsensFlow 4 has a window: a desktop app that shows a project's board and its seats' real terminals, and does from there what `cf4` does. It is drawn as ConsensFlow 3's window is, by the owner's decision. Two other models checked the window and the host under it in fifteen looks before that decision and found twenty-eight faults over the bar by their count: twenty-six are fixed and were looked at again, two I rank below the bar. Clicking through the rebuilt window against a real host then found one more in the host, which is fixed: a seat whose folder was not a folder was started in the person's home folder. Two more looks, at the rebuilt screens and at that fix, both came back ready. Eight more looks (checks 18 to 25), at the project things the host gained and at how `cf4` reads a folder and a command line, found nineteen more over the bar, each fixed from a test that failed first; the last of them was the last look at the command line for this step. Looking at the window again on 2026-11-29 found one more, fixed: its inbox could mark messages read that it then did not show.**

Run on 2026-11-28 and 29 on macOS 27.0. Checked by Claude Opus 5.5 (Claude Code) and GPT-6.2 Astra (Codex); written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** the reviewer's own test or log, kept in `proofs/CF4-16/probes/`; **[inf]** my inference.

## Run it

```sh
scripts/demo-step5.sh codex        # claude | codex | pi | devin | muse | agy
cargo test                         # 393 pass, 38 ignored, no model called
(cd apps/ui && pnpm install --frozen-lockfile && pnpm test)    # 175 pass, 2 more with a built host
```

The script builds everything, starts a Chief and a worker on a small model in a scratch folder, and opens the window. The eye on the worker's row shows its terminal beside the Chief's. When the task is Done, click it, look at Changes, accept it; the Done column is at the board's right, so drag the divider or scroll the board sideways. Closing the window ends the demo.

The Rust suite passed ten times in a row, 303 tests each, on `325f2a1`, before the project things; it is 393 now, and passed three times in a row at `384d70e`; the window's is 177 with a built host. The app was built and linted, and the script run again with `agy` through to the window with its board, the Chief at work and a note waiting in "For you", at `e9204ba` and at `384d70e`. One run with only 256 open files allowed was on `f2633e2`, before the rebuild.

## What the owner decided, and what is still his

His answers of 2026-11-29 to the three questions this step ended with, and what was done with each.

1. **The arrangement: "keep design of consensflow 3".** Done: the window was rebuilt in ConsensFlow 3's look and layout (`d39782e`). `window-beside-consensflow-3.png` in this folder shows the two, one above the other; it is kept out of git, since it shows his other projects' names.
2. **A worker's terminal read only: yes, if the board's messages reach it another way.** They do, and always did: the host writes a seat's messages into its terminal itself; nothing of the board's goes through the window's keyboard. Typed into a read-only worker's card, a key did not reach its prompt [live]. One switch on the card lets it take his keys, because Devin and `agy` ask in a worker's terminal before each `cf4` command until he allows it there.
3. **Closing the step: not yet.** He asked that seats come back by themselves after a restart, as in ConsensFlow 3, and for the rest in plainer words.
   - **Closing and opening the window stops nothing**, seen with the real app: the host and a terminal it ran went on while the window was closed, and the reopened window was on the same host [live].
   - **When the host itself stops** (the computer restarts, an update), its terminals end. Started again, a seat comes back only when a message arrives for it or he presses Start, and in a new conversation. **When one harness ends in the middle of its task**, the seat says so and waits for Start.
   - **ConsensFlow 3's rule for both:** a start opens every project paused; one Resume on a project brings back the Chief and each member with work under way, each in its own conversation. That is the first piece of step 6, for all six harnesses or none: a seat's conversation must be kept by name and taken up again, which each harness does its own way.
   - **`cf4 copy remove`** removes by hand the copy of the project a task worked in, when accept kept it for something that exists nowhere else. The window's task drawer has the same two buttons.

His second answer, the same day, after looking at the rebuilt window: **"1 yes, but we need rename for projects, description for projects and the right click just like in cf3 … i dont see the new project button, project settings window"**. Done, as far as this board goes:

- **A project's menu,** on a right-click and from the keyboard (the context-menu key, or Shift+F10): Rename…, Description…, Project settings…. A name is shown in the list and over the board; a description is one line under the name, his alone, and no seat is told it. The project's folder and its short name for `cf4` stay.
- **New project,** in the bar: the folder (typed, or chosen with the system's dialog in the app), a name, the Chief and any workers, each with its harness, its model and his own arguments, one on each line. All of it is added or nothing, and the Chief's terminal is started with it.
- **Project settings,** in the bar and in the menu: the staff, each seat with what it runs on; a seat can be changed (harness, model, arguments; from its next start) and a worker added.
- **Not there, because the board has no such thing yet:** removing a seat; Close, Resume and Delete on a project's card (they come with "seats come back as in ConsensFlow 3"); Specs; the gear with the harnesses' own page.

**Still his:**

- to try two things in the app itself, which nothing can press from outside: **a right-click on a project** (its menu, not the system's own) and **Choose… in New project** (the system's folder dialog);
- whether the step is closed.

## What is in the window

Drawn as ConsensFlow 3's: its colours and its two faces, the same parts in the same places. Only what this board has is drawn: no tiers, roles beyond Chief and worker, specs, history or project settings.

- **The bar:** the name, the project and its folder, Inbox (amber while something waits), New task, Project settings and New project.
- **Projects,** on the left, each a card with its name and what he wrote of it; the one shown is lit. The panel folds to a rail.
- **The board:** "For you" first (what was written to him, and each seat that waits for him in its terminal, with the way there), then a table: a row for each worker under the band "Workers", a column for each state (Backlog, Queued, Working, Waiting, Done, Finished). A row says who the worker is, what it runs on, what its harness reports, how many messages it has not read and why it is not getting on, with the eye that shows or hides its terminal and Start where a start would do something. A task is a card with its number in its state's colour; four or more in one cell are one stack that opens as a list. A task nobody holds is on the Chief's row, which is there only then. The band folds, and folded it says what in it needs him.
- **The terminals,** in a dock that takes half the window: the Chief's card is the whole dock; a worker's terminal is out of it until shown, opens at the right end, comes into view and takes the keyboard, and nothing already there changes size or place. The row moves a card at a time: a sideways swipe, Ctrl+Tab, or the map in the dock's head, which marks what is in view and which terminal is typed into. A divider shares the width between board and dock; either folds away. What he set is kept in the window's own storage.
- **A terminal** is the host's own pane, in the system's monospace and the stylesheet's colours; words read at 4.5 to 1 at least, and a harness's dim hints are readable and still dim. A worker's is read only until its switch is on.
- **A task's drawer:** its number, title, how it stands and who holds it; give it to a worker, or accept it, at the top with what the board answered; then brief, result, send back, the kept copy with its two removals, and its changes.
- **Dialogs:** the inbox, with a field under each question; a new task; a crowded cell's tasks; a new project; a project's settings, its name and its description.
- **A project's menu,** on a right-click or the menu key: Rename…, Description…, Project settings….
- **A seat:** Stop (asked twice) on its card, Start on its row and card, each with what came of it, said once.

## What was seen working

### The window as it is now

On `d39782e` unless a row says otherwise. **The app** is the real window, opened by the demo script and captured. **The pages** are the same pages in a test browser (Chromium) reaching a real host through the dev server, with a Chief and two workers on Codex: everything clicked and typed was done there.

| What | How |
|---|---|
| The app opens on a live Chief and worker on Codex in the new design, the task done, one message waiting under "For you" | the app, by `scripts/demo-step5.sh codex`; `window-codex.png`, `window-beside-consensflow-3.png` [live] |
| The window closed and opened again: the host it had started and a terminal went on meanwhile, and the new window was on the same host | the app's own program started, ended and started again on a scratch home; the host's process and a pane's output watched [live] (`5bd886c`, the app before the rebuild; the shell is unchanged) |
| The eye on a worker's row shows its terminal at the right of the Chief's, brings it into view and gives it the keyboard; Hide takes it out; shown again it has its whole history | the pages [live] |
| Ctrl+Tab goes from card to card and round, the row moving with it; the map marks what is in view and which is typed into | the pages [live] |
| A key typed into a worker's read-only card does not reach its prompt | the pages, Codex [live] |
| "hi" typed into the Chief's terminal while the row rested on a worker's card: the Chief's prompt took it and the row stayed where it was | the pages, real keys, Codex [live] (`325f2a1`) |
| That draft left unsent held a message for the Chief: its card said "Held: you have unsent text in its terminal; send it, or clear it and press Enter there" and "1 unread"; Shift+Enter made a second line in the draft and sent nothing; the draft deleted, the hold went, the Chief was told, read, and answered | the pages; `cf4 say`, then the card watched [live] (`325f2a1`) |
| A worker's switch turned on: a key reached its prompt. Turned off again: the next key did not | the pages, Codex [live] (`325f2a1`) |
| A task made in the New task dialog and given to a worker is on the board at once, and its worker starts | the pages [live] |
| Stop on a worker's card in the middle of a command, asked twice: its terminal ends, row and card say "Stopped by you", Start on the row starts it and it is told to read | the pages; `window-seat-stopped.png` [live] |
| Accept in the drawer: "T-1 is merged into the project (…). Its copy is removed." | the pages; the changes shown first [live] |
| A copy kept for a file that exists nowhere else: the card says so; "Remove it if nothing would be lost" names the file; "Remove it with what it holds" removes the copy and says "Its branch is left: … git branch -d cf4/T-2"; on disk the copy was gone and the branch there | the pages; `window-kept-copy.png` [live]. This is the button that was tests only since the branch rule changed |
| A copy moved with git: "Look again" says where it is, prints the command that moves it back, and offers no removal; its changes say where the copy was looked for | the pages; `window-moved-copy.png` [live] |
| A worker whose copy's place is taken by a plain file: Start is refused, row and card say "its copy's folder, …, is not a folder", once; the folder put back, Start starts it in its copy | the pages; `window-start-failed.png`; the harness's own line names the copy's folder [live] |
| The host stopped and started again under the open window, twice: the window reads the board again by itself | the pages [live], after the fix of the dev bridge below |
| The divider moved by the arrow keys and by the pointer; the share is kept | the pages |
| **New project** by a typed folder whose name has a space: the project is added with its Chief and a worker, it is the one shown, and its Chief's terminal is up in that folder with nothing sent to it; a line typed to that Chief was answered | the pages, Codex [live] (the commit of the project things) |
| A folder that is not a git repository, and one that is a project already, are refused in the dialog, which keeps what was typed | the pages [live] |
| **A right-click on a project** opens its menu where the pointer is, the keyboard on Rename…; Rename opens on the name, selected; saved, the card and the bar have the new name, the foot of the board says "my project is now The pantry app.", and the keyboard is back on the project | the pages, real mouse and keys; `window-project-menu.png` [live] |
| The menu from the keyboard: Shift+F10 opens it under the project, the arrow keys move in it, Enter opens Description…, which is saved and shown under the name; the context-menu key opens it, and Esc shuts it with the keyboard back on the project | the pages, real keys [live] |
| A project renamed from the command line while the window is open has its new name on the card and over the board at once | `cf4 project rename`, then the pages [live] |
| **Project settings:** the staff, the Chief first; Change on a worker opens on what it runs on, a new model and arguments (one of them with quotes in it) are saved and shown; a worker on another harness is added | the pages; `window-project-settings.png` [live] |
| The app with a named and described project: the four buttons in the bar, the name and the description on the card | the app, captured [live] |
| The app opened on a home with no project says how to add one; a project, a seat and a task added from the command line while it was open appeared in it, the task nobody holds on a row of its own | the app, captured before and after [live] (the last commit) |

**The harnesses' settings files.** `~/.codex/config.toml` got a newer time at 13:31:57 on 2026-11-29. Another Codex session, started from a shell on this machine at 13:31:45 and not by this host, was running then; a scratch Codex Chief started alone by this host afterwards left the file's time as it was, and so did the later run of typing. That does not cover the worker that ran in the home folder at 13:18: a write then would be hidden behind the later time. What speaks against one: that worker was not asked whether it trusts the folder (it went straight to work), and answering that question is when Codex writes a folder into that file. The file does name the home folder; I counted the line and read nothing else of it, and cannot say since when. `~/.claude.json` is rewritten by Claude Code as it runs.

### Before the rebuild

What follows was seen on the screens as they were before `d39782e`. The host under them is the same, and so is the code that decides what a terminal sends (`paneSession.ts`, `personsInput.ts`); the screens are not.

Two ways of looking, and the table says which. **The app** is the real window, opened by the demo script and captured. **The pages** are the same pages in a test browser (Chromium), reaching a real host through the dev server: everything clicked and typed below was done there, since nothing can press a key in the app's own view from outside. The app's view is Safari's engine, not Chromium's. The last column is the commit it was seen on; the fixes of the checks came after `6d5f1fd`. The click-through of the fixes was on `f0a4432`. What came after it (how two names for a folder are compared, and that removing a kept copy leaves the task's branch) is tests only, but for the ordinary accept in the table.

| What | How | Seen on |
|---|---|---|
| The app opens on a live Chief and worker on Codex, both terminals drawn right, the task Done, Stop on each seat; closing it ends the demo's host | the app; `window-codex.png` [live] | `d72b7b1` |
| With no host running, the app starts one, and it runs on after the window is closed | the app, then `cf4` against that host [live] | `6d5f1fd` |
| Accept in the window merged a task and removed its copy; a task's real changes are shown | the pages; checked on disk [live] | `da742fe` or before |
| "hi" typed into the Chief's terminal and not sent held its message, with the reason; deleted, the message went through | the pages, typed into a real Codex terminal [live] | `da742fe` or before |
| The window opened on a terminal, with no key pressed, counts as no typing: a message sent at once was not held for it | the pages, watching `cf4 board` second by second [live] | `6d5f1fd` |
| Stop in the middle of a task ends the seat's terminal with the command it was running, and the board says "stopped" | the pages; then `cf4 board` and the process list [live] | `f0a4432` |
| Start with the worker's copy moved away fails, and the window shows the reason, in the staff list and under the terminal | the pages; `window-start-failed.png` [live] | `f0a4432` |
| Start with the copy back: the worker is told to read, reads the board's line and its task as it stands, goes on and finishes | the pages; then `cf4 screen w1` [live] | `f0a4432` |
| A copy whose worker left the task's branch: accept merges it and keeps the copy for a build file; "Remove it if nothing would be lost" keeps it, with the reason and the file | the pages; `window-kept-copy.png` [live] | `f0a4432` |
| That copy moved with git to a folder with a space in its name: "Look again" says where it is and offers no removal; the command it prints, pasted as it is, moves it back | the pages; `window-moved-copy.png` [live] | `f0a4432` |
| "Remove it with what it holds" removes folder, checkout and record; the worker's own branch stays; the merged work is untouched. (It deleted the task's branch then; since `f63d1a3` it leaves it and names the command, which is tests only) | the pages; checked on disk [live] | `f0a4432` |
| An ordinary accept with each of the six harnesses: the worker's task is merged and its copy removed; git's folder for the finished copy held only what a quiet checkout holds. Claude Code's project was itself a linked checkout of this repository | the six `live_<harness>_a_worker_…` tests, which end in an accept [live] | `f2633e2` |
| Shift+Enter makes a new line in the Chief's prompt and sends nothing | the pages, Codex [live] | `f0a4432` |
| A line feed is a new line in the prompt of each of the six harnesses and sends nothing; `ESC` Enter is one in five and sends the draft in Pi | `live_newline_<harness>`: each harness started with nothing to read, three keys typed, its screen read [live] | `d84affe` |
| A window's session against a host of the build before is refused with "expected protocol 1, got 2" | the session's real-host test, run against the older host program | `e0ab1ca` |
| A host given only the `PATH` a program gets from Finder says of a Codex seat: "held: codex is not installed" | `cf-host` run that way [live] | `6d5f1fd` |
| A clean copy of the repository builds and passes its tests with no Node and no built pages | `git archive`, Node taken off `PATH`: 266 pass then | `da742fe` |
| The built window fetches nothing from the network | its files are two fonts, one script, one style sheet; the only addresses in them are names of XML formats and links in error texts | `d72b7b1` |

Only Codex was opened in the window. The other five harnesses' terminals are the same host panes the six live tests of step 4b use. No harness settings file changed during the live runs; `~/.claude.json`, which Claude Code rewrites as it runs (this session included), has a newer time.

## What the checks found, and what was done

Twenty-eight faults over the bar, by the reviewers' own count; two of the last three I rank below it (see "Not done"). The six of checks 1, 3 and 4 were fixed from tests that failed first, and so were the false reason on a seat and all of checks 7 to 13. The other four of check 6 failed in the reviewer's own runs [probe]; my tests for them were written with their fix.

| Found by | Fault | What it does now |
|---|---|---|
| check 1 | **A paste into a long-running terminal could be sent by the board.** A terminal's history loses its beginning, and with it the harness's request for pastes in brackets | The host keeps the modes set in what the history has lost, and gives them first. A line end inside anything longer than a key is pasted text [test] |
| check 3 | **A terminal shown afresh stopped showing its pane,** while keys still went into it. The window shows every terminal afresh when it fell behind; the old terminal's ending reached the host after the new one began, and ended the new one | Each showing has a number, counted over the whole host, and an ending ends only the showing it names. The window's own session code was run against a real host: it failed before, and passes [test] |
| check 4 | **Removing a kept copy "anyway" went in a circle** when the worker had left the task's branch | The copy is the checkout git made for it, known by git's own name for it, on any branch or none [test] [live] |
| check 4 | **The board could say "removed" of a copy that was still there** (moved with git), **or go on listing one that was gone** | "Removed" is said only once folder and checkout are seen to be gone. A moved copy is kept, with where it is, and stays on the board. A branch that stays is said, with the reason [test] [live] |
| check 4 | **A worker stopped in the middle of its task and started again sat idle,** with no reason shown | Start writes it one line, so its new terminal is told to read and gets the task as it stands. The same state without a Stop shows on the seat [test] [live] |
| check 4 | **A start that failed was reported as "started"** | The answer carries the reason, `cf4 seat start` fails, and the seat shows it [test] [live] |
| check 6 | **A copy's folder moved with the file manager:** the board told git to let go of the checkout, and what was staged only there was gone | Git is never told to let go of a checkout whose folder is away. The copy is kept, and the answer names the two things you can tell git [test] |
| check 6 | **A copy from before names were kept, moved with git, was forgotten** | Found by the task's branch when something has it checked out; otherwise the board says it cannot tell, lists what git has, and lets go only on your word [test] |
| check 6 | **Git set to write its links relative** (`worktree.useRelativePaths`): an untouched copy was called moved at the first accept | Git's way back is read as git writes it [test] |
| check 6 | **"Nothing was removed", while the task's branch was deleted** | The answer says the checkout was already gone and what became of the branch [test] |
| check 6 | **A reason for a start that failed stayed on a seat** after its task was accepted | Cleared when the seat's task is accepted; shown only for a seat that has somewhere to be started [test] |
| check 7 | **A copy that could not be seen or read** (permissions) was "not there" or "not a checkout", with advice to delete it | An error: the board says it cannot tell, and touches nothing [test] |
| check 7 | **Another repository answered at the project's folder** (a submodule taken out of use): the copy was "not a checkout" | The repository that answers must be the one the copy says it belongs to [test] |
| check 8 | **The task's branch could be deleted with work that was nowhere else:** "are its commits in the project" was asked by a name a tag could also have, against whatever the project had checked out. My own fix for check 6 opened this: it put the board's judgment in the place of git's own guard | The branch by its exact name, against the project's own branch by name; a project on no branch is not judged against; a branch checked out anywhere is never deleted [test]. Check 10 went further: removing a kept copy no longer deletes the branch at all |
| check 8 | **A copy with no name on record was taken for whatever had the task's branch checked out,** which could be the project itself; both commands the answer printed then failed | Nothing is guessed. The board says it cannot tell; on your word it lets go of its own row and of nothing else [test] |
| check 8 | **With git's links relative and the folder of all copies away,** the copy was "moved" from one spelling of a missing place to another | Two spellings of one place are one place, the place being there or not [test] |
| check 9 | **With the copy's folder away, another repository could still answer for the project:** the copy was "gone", and a branch of the task's name in that other repository was deleted | The repository that answers must have the commit the copy was made from [test] |
| check 10 | **A third way to misjudge the branch:** the person had the task's branch checked out in the project under another spelling, on a file system that takes the two for one; the branch was deleted with a commit that was nowhere else | Not patched again. Removing a kept copy leaves the task's branch and names the command. Only an accept deletes the branch it has just merged, and only when the board and git's own guard both agree [test] [live] |
| check 10 | **A copy the board could not find was offered for "removal with what it holds"**, and the answer said its checkout was gone, while it stood elsewhere | The answer names the command that lets go of the board's row and says it removes nothing; "no longer there" says only what was seen [test] |
| check 10 | **Copies reached through a link to a disk that was away** were "moved", and the printed commands failed or let go of what was staged | A link in a path is followed as the system follows it, and one whose end is away as it is written. The copy's folder is then "not there now", and the answer says to bring the disk back before anything else [test] |
| check 11 | **The careful look removed a copy in which git held a worker's saved draft** for a merge it had not finished (`git merge --autostash`): nothing showed as changed, and the draft was on no branch | A copy in which git has unfinished work of its own is kept, and the answer says what [test] |
| check 13 | **The general rule's own fault: finished work taken for unfinished.** With `rerere` on every commit leaves an empty file, and a rebase that went through leaves a ref; a clean copy was kept at accept, and the answer spoke of a merge that had not begun | What finished work leaves behind counts as quiet; what is under way has its own marks beside it and still keeps the copy. The message of a tag that could not be made keeps the copy, and is called that [test] |
| check 12 | **Four more that a list of names missed:** a squash merge with a draft set aside where git keeps refs in tables; a merge of notes; several commits being picked; patches being applied, called "a rebase" | The careful look no longer goes by a list of what git can be doing. It keeps a copy when git's own folder for it, or git's own refs for it, hold anything a quiet checkout does not, and names what it does not know as it is [test]. A real Codex worker's finished copy holds nothing beyond that, and an ordinary accept removes it [live] |

Two more, found here and not by a reviewer:

- **With the project's folder away, a real copy was called "not a checkout"** with advice to delete its folder. The second model that advises me pointed at it; the test failed; now an error [test].
- **Shift+Enter sent the draft in Pi.** I had sent it as `ESC` then Enter, having seen that work in Codex only. Tried in each harness, Pi sends on it. A line feed is a new line in all six and sends nothing, so the window sends that [live].

Found after the owner's answer, clicking through the rebuilt window against a real host. Each fixed from a test that failed first.

- **A seat whose folder was not a folder was started in the person's home folder.** I had put a plain file where a stopped worker's copy folder was, and pressed Start: its harness came up in `~`, with whatever it may do without asking. The library that opens a terminal starts a program in the home folder when the folder it is given is not one, and says nothing. A Chief whose project folder was moved was started there the same way, and moving a project's folder is an ordinary thing to do. A pane is now started in the folder it was given or not at all, the board checks the seat's place before it starts anything, and the seat shows the reason [test] [live]. That test worker ran in the owner's home folder from 13:18 to 13:19 on 2026-11-29 and was stopped while it still waited in the `sleep` its task began with. What I checked afterwards: no file in the top of the home folder has a change time from 13:17:30 to 13:20:30, none was made there in that time, and the file it was to write is not there. Codex keeps its own records of every session under `~/.codex`, as for any run.
- **A task's changes, asked for when its copy is not at its place, said "I/O error: No such file or directory (os error 2)".** They say where the copy was looked for [test] [live].
- **A host that went before its hello was answered was marked connected** until the next try, 1.5 seconds later (check 16's note). The window's shell hands on what the host says before it answers the hello. Such a try is now left as gone [test].
- **A project added while the window was open did not appear in it.** The window with no project says "run: cf4 project add", and then went on saying "None yet": it asked for the list once. It asks again when the host announces a board it does not list [test] [live].
- **The window connected again more than once for one lost host.** Said twice that a connection was gone, it began two tries, and each try that found no host could be told so again. One try for each lost connection now, and an older connection's late word takes nothing down [test].
- **The dev bridge (development only) multiplied those tries.** It told every page the host was gone for each failed try and for a connection it had replaced itself, and never ended a page's stream of events; after a host restart the browser had no connection left for the page, which sat at "Reading the board…". Each connection ends only what was asked on it, and a page's stream ends when the host is gone [test] [live].

Smaller things done with them:

- The way on to `--anyway` is offered only where it would remove the copy, in `cf4` and in the window; it was decided by a word in the answer's text [test] [live].
- A copy that is kept makes `cf4 copy remove` fail. The commands the answer prints can be pasted whatever a folder is called [test] [live].
- A window and a host of different builds say so at hello; before, the window would have waited for ever with a blank terminal [test].
- Under a terminal that is not running, the window says the board's own reason when there is one [test] [live].
- Stop says when not everything its terminal started is seen to be gone. I found no way to make that happen; only the wording is tested [inf].

## What the project things added to the host

Each from a test that failed first.

- **The store's layout is 6:** a project has what the person wrote of it. A store of layout 5 is brought up, its projects with no description.
- **`cf4 project rename "<name>"`** and **`cf4 project describe "<text>"`**, the person's alone. A name is some text on one line, at most 100 characters; a description one line of at most 200, and empty takes it away. The short name a project was added under never changes: `--project` finds it as before, and its copies' and launches' folders are named by it. `cf4 project list` shows the short name, the name, the folder and the description.
- **No seat is told the description:** a seat's board and a seat's list of projects carry none.
- **A project with its staff in one call** (`projectStart`, which the window's New project makes): the folder and every seat, or nothing; then its Chief's terminal is started, and the answer says when that failed. A folder that is a project already is refused.
- **`cf4 seat change <name> --harness <harness> [--model <model>] [-- <arguments>]`:** what a seat runs on from its next start, said whole. Its name, its role and what it holds stay; a terminal that is running goes on as it was started.
- **`cf4 harnesses`:** the harnesses the host runs, and whether each one's program is found.
- **A change of the list of projects is announced as one** (`boardChanged.listed`): a project added, renamed or described. The window asks for the list again on it.

What check 18 found in them, and what they do now. Each fixed from a test that failed first; with the fault put back, each test fails again.

| Fault | What it does now |
|---|---|
| **`--project <short name>` could reach another project.** The host read the word as a folder of the place it runs in before it looked for the short name: with a folder `docs` there, inside a project `service`, `--project docs` described `service` and left the project `docs` untouched. It was so before the project things; they made it write | A short name is looked for first, as it was given. A folder is named with its path, and `cf4` makes the path whole from where the person is; the host looks for nothing among its own folders. A word that is neither is "no project has the short name …" [test] |
| **A Chief whose harness ended as it started sat with no terminal and no reason.** A new project's Chief has nothing to read, so nothing starts it a second time, and the reason came only after two starts | A harness that ends before it ever reported idle says so at once: "its harness ended as it started; its last screen: cf4 screen chief" [test] |
| **Anything the person did on the board took a failed start's reason off the seat,** which was still down. Describing the project was enough (check 17 had it as a note; with New project it is ordinary use) | The person's act lets a start be tried again; the reason stays until a start works [test] |
| **A seat changed while its terminal ran was shown as its new harness, idle,** before that harness had run: the status was the old terminal's | The seat says what its running terminal was started on, in `cf4 board` ("…, from its next start; its terminal runs …") and in the window's row and card, until its next start [test] |

Also from that look: a project is started with exactly one pass for each seat, or not at all.

Check 19 found one more in the first fix, and it is fixed from a test that failed first: **a folder named a project by how it was typed as well as by where it led**, and the longer match won, so `..` from inside a project that lies in another named the inner one. A folder names the project it leads to, and only that; one that is not there is read as written, its `.` and `..` taken out first [test]. From its note, the same class: **a project's folder that was not written from the top was looked for in the place the host runs in**, and the window passes on what is typed. It is refused with the way to write it; `~` is the person's home [test].

Check 20 found three more ways a written folder named another place, and check 21 two more. All five came from one thing: **a folder that is not there was guessed at from how it is written.** That is gone. A folder names a project only if it is there, and then by where the system says it leads; one that is not there is refused ("no folder is at …") and nothing is written, whether it is a folder a build has yet to make, a link whose end was cleaned away, or a path that crosses a file. `~` is the person's home whoever reads it, `cf4` included, for `--project` and for `project add` alike, since a shell leaves it as it is inside quotes; and whatever follows `~/` is under the home, however many slashes [test].

Checks 22 and 23 found the same class one layer up, in how `cf4` reads what is typed: a file taken for a folder; and a command line read by taking pieces out of it wherever they stood, so that what nobody took was dropped (`--project=docs`, the folder after `--`) and what looked like an option was taken for one (`--brief "--json"`). **The command line is now read once, from left to right.** An option is `--option value` or `--option=value`, and its value is the word after it whatever that word looks like. A word left over, an option given twice and an empty folder are said, and the command is not run [test].

Check 24 found three more of the same kind, and they set the rule as it is now: **before a bare `--`, a word that begins with two dashes is an option or it is refused; after `--`, every word is a word.** A mistyped `--projet` is refused, with how to write it if it is text. One of the options every command takes, standing after a command's free text has begun, is refused and not taken, so a report never goes out without the flag it was about. Asking for help is never run as the command. This costs an agent that writes a bare `--word` into an unquoted report one refusal, with the fix in the message; that is chosen over text that is silently read as something else [test].

## What the window types, and why it took care

The board takes every byte the window sends into a terminal for your own typing: it keeps its hands off for ten seconds, and counts the text as a draft it must never send. So this part is delivery code.

| Cause | What would have happened | What it does now |
|---|---|---|
| **A terminal answers its program's questions by itself** | Each time a terminal was shown, it would have "typed" answers to the old questions in its history, as you. Seen with all six harnesses' recorded output [test] | One place decides what leaves a terminal: your keys, your pastes, your mouse. Every answer is dropped; the host answers [test] |
| **A harness asks its terminal to report focus and the pointer** | Moving the pointer over a terminal, or clicking another window, would have held that seat for ten seconds each time [test] | Focus, the pointer moving and the wheel are passed on and not counted as you. A click is counted: it can pick from a list [test] |
| **A terminal's history loses its beginning** | Check 1's fault, above [probe] | The host keeps the modes that were set in what the history has lost, and gives them first [test] |
| **A line end was read as Enter wherever it stood** | The same pasted block, whatever the window believed | Enter is a key, and a key is one write. A line end inside anything longer is pasted text [test] |
| **The up arrow brings an earlier line back** | The board could not see that line, and could have typed behind it and sent it [inf] | After an up arrow there may be a draft, until Enter [test] |
| **Shift+Enter is plain Enter to this terminal** | A new line meant for the draft would have sent it | It is sent as a line feed, one piece of your input. Each of the six harnesses takes that for a new line in its prompt and sends nothing (`live_newline_<harness>`) [live], and the board reads it as one [test] |

## What the host gained for it

Each from a test that failed first.

- One sending of a terminal's output for each client that shows it, with a number, ended by that number.
- One host for each home, whatever socket it is given.
- Each change of a board announced with a number that counts up, so a window that fell behind knows.
- A client is told when its host is gone.
- **`cf4 seat stop <name>` and `cf4 seat start <name>`.** A stopped seat is not started for a message, says so, and stays stopped across a host restart.
- **`cf4 copy remove <T-n> [--anyway]`.** The same look as at accept, with the reason and the files; with `--anyway` the copy goes with what it holds, but never while a program works in it, never a copy that was moved, and never when the board cannot tell. The task's branch is left, and the answer names the command for it.
- **The store's layout is 5:** a seat can be stopped (4), and a copy is known by git's name for it (5). The protocol number is 2.

## The checks

| Check | By | On | Verdict |
|---|---|---|---|
| 1 (T-16) | Claude Opus 5.5 | what a terminal in the window sends and shows (`personsInput.ts`, `paneSession.ts`, the host's reading of keys) | Not ready: a paste after a history that lost its beginning would be sent by the board |
| 2 (T-17) | the same | the fix, and three smaller changes | Ready: nothing blocks. Three notes, below |
| 3 (T-19) | the same | the window's own code around that, the shell, and the host's side | Not ready: a terminal shown afresh stops showing its pane [probe] |
| 4 (T-18) | GPT-6.2 Astra | removing a kept copy, stopping a seat, the store's new layout | Not ready: four findings over the bar [probe]. The layout's upgrade and downgrade passed |
| 5 (T-20) | Claude Opus 5.5 | the fix of check 3 | Ready: nothing blocks. Three notes, all three done |
| 6 (T-21) | GPT-6.2 Astra | the fixes of check 4 | Not ready. The circle and the idle restart are fixed; five more found, in the table above [probe] |
| 7 (T-22) | the same | "git could not be asked" is an error | Not ready: two more ways of not being able to look [probe] |
| 8 (T-23) | the same | the fixes of check 6 | Not ready. Four of the seven confirmed, among them the folder moved by hand and the false reason on a seat; three found in the rest [probe] |
| 9 (T-24) | the same | the fixes of check 7 | Not ready. A copy that cannot be seen or read is confirmed; one case found, another repository answering while the copy's folder is away [probe] |
| 10 (T-25) | the same | the fixes of check 8 | Not ready. The tag and the project on no branch are confirmed; three found [probe] |
| 11 (T-26) | the same | the fixes of checks 9 and 10: branch deletion out of `copy remove` | Not ready. The branch change, the ordinary accept and the words for a copy that cannot be found are confirmed; one found, a draft git holds for an unfinished merge [probe] |
| 12 (T-27) | the same | the fix of check 11 | Not ready. The merge case is confirmed; four more that a list of names missed [probe] |
| 13 (T-28) | the same | the fix of check 12: anything git keeps beyond a quiet checkout | Not ready. Its four cases are confirmed; three found: the rule kept clean copies after finished work; a message that reached no tag or commit; a fetched commit on no branch [probe] |
| 14 (T-29) | the same | the fix of check 13, against the reviewer's own runs; no search for more | Ready, with one wording note. Finished work no longer keeps a copy (three runs); unfinished work still does, each by its right name (five runs); a tag's unsaved message keeps it [probe] |
| 15 (T-30) | Claude Opus 5.5 | the window's changes since check 5: Shift+Enter as a line feed, the words for what a seat and a copy came to, check 5's three notes | Ready: nothing blocks. Two cosmetic notes, below [probe] |
| 16 (T-31) | Claude Opus 5.5 | the rebuilt screens at `d39782e`: what is sent into a pane, Show and Hide, the read-only rule, connecting again | Ready: nothing blocks. Nothing sends bytes the person did not type; no pane is left shown without its card; a read-only terminal takes no key, paste or Shift+Enter; the window does not stay on a gone host's board. One note, done: a host that goes before its hello is answered was marked connected for 1.5 s [probe] |
| 17 (T-32) | GPT-6.2 Astra | the fix that a seat is never started outside its folder | Ready: nothing blocks. Start was refused for the worker and for the Chief, each with its reason, and worked once the folder was back; a start and an accept hold the same lock, so nothing of the board's moves the folder between the check and the start. Four notes, below [probe] |
| 18 (T-33) | GPT-6.2 Astra | the project things in the host: the store's sixth layout, rename and describe, a project started with its staff, a seat changed | Not ready: four findings block, below; all four are fixed. Confirmed: the short name survives a rename; no seat is told a description (board, list, inbox, the MCP tools); a staff member that cannot be added takes the project with it; a real store of layout 5 is brought up and the build before refuses layout 6 [probe] |
| 19 (T-34) | the same | the fixes of check 18 | Not ready: one finding blocks, fixed. All four of check 18 are confirmed fixed in the reviewer's own runs. Found: `--project ..` from inside a project that lies in another described the inner one, and so did a link leading into a third [probe] |
| 20 (T-35) | the same | the fix of check 19 | Not ready: three findings block, fixed. Both of check 19's reproductions are confirmed fixed. Found: a folder not there yet under a link named the project the link is written in; `~/…` in quotes reached `cf4` as it is and named the project the person was in; `~//…` at creation was read from the top of the disk [probe] |
| 21 (T-36) | the same | the fix of check 20 | Not ready: two findings block, fixed. All three of check 20's reproductions are confirmed fixed. Found: a link whose end was cleaned away (a build's output), and a path that crosses a file, each still named the project it is written in [probe] |
| 22 (T-38) | the same | the fix of check 21 | Not ready: two findings block, fixed. Both of check 21's reproductions are confirmed fixed. Found: a file, or a link to one, was taken for a folder and named the project the file is in; `cf4 project add -- <folder>` dropped the folder and added the one the person was in [probe] |
| 23 (T-40) | the same | the fix of check 22 | Not ready: three findings block, fixed. Both of check 22's reproductions are confirmed fixed. Found, in how `cf4` reads its command line: `--project=docs` was left as a word, and a seat of the wrong project was stopped; `--brief "--json"` was taken for the switch, and the task lost its brief and whom it was for; an empty folder added the one the person was in [probe] |
| 24 (T-42) | the same | the command line as it is read, at `55190b7` | Not ready: three findings block, fixed. All three of check 23's reproductions are confirmed fixed. Found: `cf4 task finish --help` marked the task done with "--help" for its result; a report lost the flag it was about (`cf4 task finish Implemented --json support`); a mistyped `--projet=docs` went into another project's description as text [probe] |
| 25 (T-44) | the same | its probes of check 24 again, at `b8cc397` | Not ready: one finding blocks, fixed. All three of check 24's reproductions are confirmed fixed, and its owner's-list probes hold. Found: a report in quotes that begins `--help=…` printed help and left its task open with nothing said. A switch written with a value is never run as the switch, and the message says how to write it as text. This was the last look at the command line for this step [probe] |

Each look at removing a copy found rarer conditions than the one before: a worker on another branch; a folder moved by hand; permissions and a project inside another repository; a tag of the branch's name and a project with no branch checked out; another spelling of the branch's name and a link to a disk that was away; then a draft git itself had set aside, and other things git can be in the middle of. Nothing was found twice. What the code now follows: what the board cannot tell, it says, and it touches nothing; and when you ask for a copy to be removed it does not judge the branch at all.

## Found by looking at the window again (2026-11-29)

Opening the inbox in the development page said "Nothing new for you" over a note that was waiting, and the note was gone: marked read, and shown nowhere. The dialog read the inbox from its own drawing; the development page draws a dialog twice, the first answer was dropped with the first drawing, and the second read found nothing left. The app draws once, so there it took shutting the dialog in the moment before the answer came. The inbox is now read once, where its answer is never dropped (`InboxRead`, `apps/ui/src/state/inboxRead.ts`), and what was read is shown whatever happened to the dialog meanwhile [test]. Seen after the fix, against a real host: a note of several lines in "For you" and in the inbox, each line on its own; and Start on a worker that holds no task, which then reads "Ready for a task" [live].

## Not done

- **How long a harness reports a question after its answer** is timed for Claude Code only (25 to 37 ms). Codex in this version asks only when its model wants out of its sandbox, which took more than a command to bring about; the test for it takes any harness's arguments and key (`live_timing_other_<harness>`).
- **Started from Finder:** there is no app bundle yet, so the app itself could not be started that way. A host given Finder's bare `PATH` does not find the harnesses (see the table). It belongs with packaging.
- **Left on the owner's list by the copies reviewer** (states the board does not make):
  - the project replaced by a clone of itself while a copy is away: the clone has the commit the copy was made from, and the board takes the copy for gone;
  - the copies folder reached through two links in a row, or through a link to a path the system spells two ways, with the disk away: the copy is "moved", and kept;
  - a damaged `.git` file or `gitdir` in a copy's records; git's folder of checkouts made unreadable; a task's branch made an alias of another;
  - somebody removes the board's copy and makes a checkout of their own at the copy's folder; git gives it the same name, and `--anyway` would remove it. A mark of the board's own in git's folder for the checkout would tell them apart; the board writes nothing there today;
  - a project's folder that has lost its own `.git`, with the copy's folder away as well: there is nothing to compare the answering repository with.
- **From check 14:** while several commits are being picked, the answer names the picks and also says "a merge", which is not so.
- **From check 15:**
  - a newer window opened while an older host still runs says "the host was started and does not answer", and only then the real reason (the two are of different builds): the shell tries to start a host of its own first, which cannot take the home the old one holds;
  - for a moment, a seat that has something to read and no terminal yet is "Terminal closed" on its card's head and "Its terminal is not running" under it.
- **From check 17** (states somebody else makes):
  - a plain folder, another checkout or a link to a folder put at a copy's place is taken for the copy, and a worker would be started in it: the board checks that the place is a folder, not that it is the copy's own checkout;
  - a folder moved by something else in the moment between the last check and the terminal's start could still end in the home folder (read in the code, not seen);
  - a worker with a file the project lends, whose copy's place holds a plain file, is refused with "File exists (os error 17)" and no path: the lending fails before the folder is looked at;
  - a Chief refused for a moved project loses its shown reason when the person does anything else on the board (every such act lets a failed start be tried again); the reason is back at the next try.
- **Found by check 13 and not fixed, which I rank below the bar:**
  - a commit's message that reached no commit (signing failed after it was written) sits in a file every commit also writes, so it cannot be told from the last commit's own message without keeping ordinary copies. What is lost is the text of a message; the changes themselves keep the copy;
  - a commit somebody else published, fetched by address without a branch, and then replaced by them: the copy's `FETCH_HEAD` was its only name here. It is not the worker's work, and it can still be had by its id until git cleans up.
- **Left out of the careful look on purpose:** commits the worker itself threw away (they are in the copy's own log of where it has been, and nowhere else); files hidden from `git status` by a mark somebody set on them; what a submodule inside a copy holds.
- **Alt+Enter in Pi sends the draft** (Pi's own rule), and the board counts it as a new line: it then holds Pi's messages as "unsent text" until the next Enter there. It errs on the side of holding.
- **The reason shown for a start that failed is git's own sentence,** and says nothing of what to do.
- **A terminal shown for the first time at another size** than it was started at keeps its old drawing until the harness draws again.
- **From check 2:**
  - a history cut inside the very sequence that asks for bracketed paste gives nothing first, until the terminal writes again (about 1 in 100, once in a terminal's life, and the line-end rule covers the board meanwhile);
  - a block pasted behind the board's own waiting line counts as the Enter for that line, and the line may be typed twice later;
  - the way out of the hold after an up arrow, Enter on an empty prompt, was tried in none of the six.
- **From check 3:**
  - Shift+Enter inside a harness's own question now sends a line feed where it sent Enter. What a question makes of that was tried in none of the six;
  - while text is being composed (an input method), Shift+Enter's new line goes out before the composed text;
  - a member's terminal that is only looked at is still told the size of its box, which changes the harness's size for anyone else showing it;
  - the shell keeps one connection for every page. A second window would get the first one's terminals wrong; there is one window today.
- **The screens' tests draw them to markup and read it back.** They say what is on a screen for a given board, and press nothing; what a press does was clicked through in a test browser.
- **Nothing was typed or clicked in the app's own view,** only looked at. Keys, pastes, clicks, Ctrl+Tab and the divider were tried in Chromium; the app uses Safari's engine. A trackpad's sideways swipe along the terminals was tried nowhere: its rule is ConsensFlow 3's, measured there in both engines.
- **At the window's first size the board shows the staff and the first states; Done and Finished are to the right,** behind a scroll or a drag of the divider. ConsensFlow 3 shares the width the same way, half to the terminals.
- **Not in the window:** removing a seat, and `cf4 say` (the Chief's terminal is where you talk to it). A project's card has no Close, Resume or Delete: the board has no such thing yet, and Resume comes with "seats come back as in ConsensFlow 3". No Specs and no gear.
- **Two things only the owner can try,** in the app's own view: a right-click on a project (the page keeps the system's own menu away; seen in Chromium, not in Safari's engine), and Choose… in New project (the system's folder dialog, asked for by the app's shell and not waited for on the window's thread; it was built and never opened).
- **A model is typed, not picked:** the board does not know which models a harness lists.
- **Seats do not come back by themselves after the host was started again,** and a seat started again begins a new conversation. Step 6's first piece.
- **Windows** was not run.
