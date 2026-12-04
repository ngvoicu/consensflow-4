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

What it did not show: the old project was paused before any terminal started, so its store held no conversation of any member's, and none was resumed after the upgrade. That is shown below, on the Candidate packaged for you.

The window asks the host exactly what `cf4` asks, so a project that `cf4` reads whole is one the window opens. The packaged window itself was not opened here: it has no test door, and it would open on your screen.

## With conversations in it (CAND-21, Mac, 2026-12-03)

[scripts/live-upgrade.sh](../../scripts/live-upgrade.sh), run from a copy ([record](runs/upgrade-conversations/)). As before, everything ran on a copy of your installed app and a scratch home. Your app and your board were not touched.

| Step | What happened |
|---|---|
| U1 | **The old Candidate** (a copy of yours, build 382, `be74253`) made "Upgrade check" in a scratch folder: a Chief on Codex (`gpt-6.2-sol` at `low`), lead1 on Pi (`openai/gpt-5.6-luna`). Resumed, each was told a word to keep through the board ("amber", "cobalt"), and each took its turn and replied KEPT |
| U2 | Its host stopped with the team running, as the install steps say: its terminals ended with it |
| U3 | **This Candidate** (build 475, `6ce7a39`) packaged by `scripts/package-candidate.sh` and put over the copy with `ditto`, as the install steps say. `codesign --verify --deep --strict` passed |
| U4 | **Opened on the old board.** The store was brought from layout 28 to layout 30, with `board.sqlite3.layout-28` kept beside it. The messages and the project list were the same byte for byte. Every field the old board had kept its value, but what a running host says of its terminals (read running before, paused after). The project was paused. Each history told the turn from before the upgrade, read from the harness's own record: the old build kept no copy of what was said |
| U5 | **Resumed.** Each was asked which word it had been given, with the word not in the question. The Chief answered AMBER and lead1 COBALT. Each history tells both turns under one heading, one conversation across the upgrade |

The Chief's history after U5 (its heading's count of the two tool calls it does not tell, left out here):

> ── the Chief on codex (gpt-6.2-sol · low), now, since 2026-12-03 13:20 UTC ──
>
> On the board, m-1 from the person: Keep this word for later: amber. …
>
> The Chief: KEPT
>
> On the board, m-3 from the person: Which word did I give you to keep earlier? …
>
> The Chief: AMBER

lead1's tells the same, with Pi's reasoning titles between ("Confirming exact one-line reply format"), and ends "lead1: COBALT".

**Settings files:** each kept its time, `~/.claude.json` too (no Claude Code ran).

**The three runs before it** each stopped on the run's own script, never on the app:
1. lead1's turn ended while the run still waited on the Chief's, and was never seen. The two are now watched at once.
2. An apostrophe in a comment closed the shell's quotes around the board comparison. It was fixed, and the comparison was run on that run's own files before the next run.
3. The check looked for "chief:", where the history writes "The Chief:". The Chief's KEPT was told after the upgrade.

**The package for you:** `target/candidate/ConsensFlow4 Candidate.app`, build 475 from `6ce7a39`: the same commit as the build tested here. `codesign --verify` passed.

## Again, and installed (CAND-25, Mac, 2026-12-03)

The same run on this build ([record](runs/upgrade-conversations-94a60f3/)): **passed, U1 to U5.** It used a copy of your installed Candidate (build 382, `be74253`) and a scratch home. The copy was upgraded to build 484 (`94a60f3`), which has Devin's conversation kept ([CAND-23](devin-conversation.md)). The board was brought up with `board.sqlite3.layout-28` kept beside it. The messages and the project list stayed the same byte for byte, and the project stayed paused. After resuming, the Chief answered AMBER and lead1 COBALT. Settings files: only `~/.claude.json` changed, which this Claude Code session writes too.

**Installed over yours.** Your Candidate was not running: no host on your board, no terminals. Build 484 was packaged from `94a60f3` and put over `/Applications/ConsensFlow4 Candidate.app` with `ditto`, and `codesign --verify --deep` passed. Your board (`~/.consensflow4-candidate`) was not opened. The first time you open the app, its host brings the store up and keeps a copy of the old one beside it. Your projects open paused.

**Then once more, for one fix.** After the install, the board was made to take Devin's export name only where Devin's log names the same session (`9e9c5c7`). The live Devin run passed again on it, 12 of 12. The upgrade run then started from the build now installed, 484, and put build 488 (`5367193`) over a copy of it ([record](runs/upgrade-484-to-head/)): **passed, U1 to U5.** The store's layout was 30 in both, so there was nothing to bring up and no copy to keep. The script now expects a copy only when the layout changes (`5367193`); it had failed on that assumption once. Build 489 (`c217112`: 488 and this proof's text) was installed over yours as before, and `codesign --verify --deep --strict` passed. Your Candidate was still not running. Your board is still at layout 28, made by build 382, so at its first open it is brought up as in the run with build 484 above, with a copy kept.

**Build 495 (`b157dce`), installed on your "3 yes".** It adds agy's role as a standing rule and the host's fix for launch files in folders ([roles](role-as-instructions.md)). Nothing in the store changed since build 489, so the upgrade rehearsed above is the same one your board will take. Your Candidate was not running. Build 495 was put over it with `ditto`, and `codesign --verify --deep --strict` passed. Your board is still at layout 28, until you open the app.

## Resume from the upgraded Candidate window (build 495 → 497, Mac, 2026-12-04)

Verified **Resume** inside the real packaged `ConsensFlow4 Candidate.app` window (no test door, starting its own bundled `cf-host`) on a scratch copy of installed build 495 (`b157dce`) upgraded in place with `ditto` to packaged **build 497 (`f98850e`)** ([record](runs/upgrade-495-to-497-window/)): **passed, U1 to U5.** Your installed app (`/Applications/ConsensFlow4 Candidate.app`, build 495) and your board (`~/.consensflow4-candidate`, layout 28) were not touched.

| Step | What happened |
|---|---|
| U1 | **Build 495 (`b157dce`)** on a scratch home created "Upgrade check" with a Pi Chief (`openai/gpt-5.6-luna`, conversation `b46a6ff4-7175-43d0-91c2-4f397af4e202`) and a Devin `lead1` (`adaptive`, conversation `exultant-brie`); each was given a word ("amber", "cobalt") and replied `KEPT`. |
| U2 | Build 495's host was stopped cleanly (`cf4 host stop`, layout 30). |
| U3 | Packaged **build 497 (`f98850e`)** (`target/candidate/ConsensFlow4 Candidate.app`) was put over the scratch copy with `ditto`; `codesign --verify --deep --strict` passed. |
| U4 | Launched the real upgraded Candidate window (`ConsensFlow4 Candidate.app/Contents/MacOS/cf-desktop`) with `CONSENSFLOW4_HOME` set to the scratch home. Its bundled host opened the board with messages and project list byte-for-byte identical, project paused, and the **Resume** button visible in the `ConsensFlow4 Candidate` window. |
| U5 | Pressed the real **Resume** button in the `ConsensFlow4 Candidate` window (`AXPress`). The project unpaused, both members resumed on the exact same conversation IDs (Devin now receiving its `SessionStart` role hook), the Pi Chief answered **AMBER** and Devin `lead1` answered **COBALT**, and each `cf4 history` showed `KEPT` then the recalled word in one continuous conversation. |

**Settings files:** each kept its time. **Installed over yours:** `/Applications/ConsensFlow4 Candidate.app` is now build 497 (`f98850e`), put over build 495 with `ditto`, and `codesign --verify --deep --strict` passed. Your Candidate was not running and your board (`~/.consensflow4-candidate`, layout 28) was not opened.
