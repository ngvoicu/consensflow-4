# An in-place Candidate upgrade keeps a project

Your words, 2026-12-03: "verify an in-place Candidate upgrade keeps an existing project".

## The run (Mac, 2026-12-03)

All of it ran in a scratch place, and every process was started with `CONSENSFLOW4_HOME` set to a scratch home. Your board (`~/.consensflow4-candidate`) and your installed app were not touched: the app was copied, and the copy upgraded.

1. **The old Candidate.** A copy of your installed `ConsensFlow4 Candidate.app` (build 382, `be74253`) started its host on an empty scratch home. With its own `cf4`, it made:
   - the project "Upgrade check", closed (paused) before any member was added, so no harness started;
   - a description;
   - a Chief on Pi, lead1 on Codex, w1 a standard worker on Pi;
   - T-1 given to w1, T-2 given to lead1;
   - a note to the Chief and one to lead1.

   The board, every message and the project list were written down ([before](runs/upgrade-be74253/before/)), and its host was stopped.
2. **This Candidate.** Packaged from `1ba9d52` (build 457) by `scripts/package-candidate.sh`, and installed over the copy with `ditto`, as the script tells you to. `codesign --verify` passed.
3. **Opened on the old board.** Its host brought the store from layout 28 to layout 30. The old store was kept beside it as `board.sqlite3.layout-28`.

## What it found ([after](runs/upgrade-be74253/after/))

- `cf4 board`, `cf4 messages --all` and `cf4 project list` are the same as before, **byte for byte**. The project is still paused; the team, its harnesses, the held tasks and the unread counts are unchanged.
- Read as JSON, every field the old board had holds the same value. The only new ones are this build's own: each member's `roles` (its role) and `backupOf` (none).
- `cf4 history --of chief`, new since `be74253`, works on the upgraded board. It shows your note to the Chief, and says nothing was said in a terminal because none was ever started.
- No harness settings file changed time.

What it did not show: the old project was paused before any terminal started, so its store held no conversation of any member's, and none was resumed after the upgrade. The upgrade with conversations in it, and a project resumed on them, is not shown here.

The window asks the host exactly what `cf4` asks, so a project that `cf4` reads whole is one the window opens. The packaged window itself was not opened here: it has no test door, and it would open on your screen.
