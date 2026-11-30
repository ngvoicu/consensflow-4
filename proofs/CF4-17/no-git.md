# The board does no git

The owner, 2026-11-30: "consensflow should not merge, should like use git, right?"; then "yes, consensflow doesn't do any git"; then "we don't have to tell agents to use git; some project don't have git".

Before this, the board made a git worktree for every task, copied the project's private files into it, showed a diff of it, committed and merged it at an accept, and cleaned up after. Some twenty looks at that by members who did not write it (T-47 to T-77) each found a way it lost work or said something untrue. ConsensFlow 3 does none of it: its code runs no git, and every terminal is started in the project's folder.

## Run it

```
scripts/demo-unattended.sh codex            claude | codex | pi | devin | muse | agy
WINDOW=0 scripts/demo-unattended.sh codex   no window: it prints the board and ends
```

A Chief and one worker on your own login, in a plain scratch folder with no git in it. The worker writes the file in the project's folder; the Chief reads it there, accepts the result, and tells you what it checked.

Run on 2026-11-30 with real Codex on both seats, no window: T-1 finished, `hello.txt` in the scratch folder, and the Chief wrote "T-1 was completed and accepted. w1 wrote hello.txt directly with the single word hi. I checked the file myself" [live]. Only that harness and that form were run.

## What is so now

- **A project is any folder that is there.** The board asks nothing of what it holds.
- **Every seat works in the project's folder:** the Chief always, a worker while it holds a task. The board makes no folder for anybody.
- **Accepting a task is accepting its result.** The task is finished and the worker's terminal, which was started for it, is ended. Nothing in the project's folder is changed, and the reply says so.
- **The board runs no git, and tells no agent to.** The role texts have no git in them. They have one rule for a folder that several work in: "Others work in this folder at the same time as you, and their changes may not be saved anywhere else. Never undo, write over, set aside or delete a change you did not make, and never put the folder as a whole back to an earlier state."
- **Shown by one test** [`a_project_with_no_git_runs_a_task_to_its_end_and_git_is_never_called`]: the project is a plain folder, and the host finds a `git` that writes down every call and fails. A task goes from new to accepted and that `git` is never called. It failed before the change, at `cf4 project add`: "is not a git repository with a commit; each task gets a copy made by git".

## What was taken out

| | |
|---|---|
| The crate that did the board's git (`cf-worktrees`) | about 11,800 lines and 175 tests |
| Commands | `cf4 task diff`, `cf4 copy remove`, `cf4 task accept --shown` |
| The window | the Changes view, the look before an accept, the kept-copy controls |
| The store | three tables (copies, what each reader was shown, a merge under way); layout 17 drops them |
| The shared types | copies, diffs, accept and removal outcomes; protocol 3 |
| The adapters | the arguments that trusted a board-made copy for one launch |

In all 58 files, 544 lines added and 15,971 removed. The Rust suite at the removal: 339 pass, 0 fail, 65 not run (48 need a real harness, 11 were set aside for one commit; they run again, with three more, in the commit after). The window's: 175 pass.

**The contract tests, sorted:** 25 whose subject was git, copies, diffs or merges are deleted; about twenty whose subject is delivery, notes or a seat's life are rewritten for one folder and an accept of a result; 11 about what a killed host's terminal left were set aside for one commit (below).

## Not done, and not claimed

- **What a seat's earlier terminal left** is ended again, in the commit after the removal: the rule that had been looked at five times, with the project's folder where a seat's own copy was (`come-back.md`). What that changes: a Chief's leftovers are ended too; a stranger in the folder is no longer listed; and a server a seat started in the project's folder is ended with every job it runs there, whoever asked. With the project's folder in that place the rule is being looked at by another member (T-79).
- **A worker's harness may ask whether the project's folder is trusted,** as the Chief's always could: the board passes no trust argument for the person's own folder. The demo scripts pass them for both seats, for their scratch folder.
- **Two workers at work at once share one folder** and can write over each other, as in ConsensFlow 3.
- **The rule for a shared folder is not tried with a real agent** asked to tidy up: whether those words stop what ConsensFlow 3's sentence names (`git stash`, `git checkout`, `git reset --hard`, `git clean`) is not known.
- **Coming back after a killed host, with the Chief and the worker in one folder,** is seen on Codex only (`come-back.md`): the worker in its own conversation, its old command ended, nothing of the Chief's named. Devin and Muse Code find a conversation by its folder: two seats of one of those in one folder is not tried.
- **Seen with Codex only,** and without the window.
