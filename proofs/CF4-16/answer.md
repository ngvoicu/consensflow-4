# CF4-16 — The window

**ConsensFlow 4 has a window: a desktop app that shows a project's board and its seats' real terminals, and does from there what `cf4` does. The code that decides what it types into a terminal was checked twice by another model, which ended on "ready: nothing blocks". The code around it, and the two new controls, are with the two reviewers now (T-18, T-19).**

Run on 2026-11-28 and 29 on macOS 27.0. Typing path checked by Claude Opus 5.5 (Claude Code); written by Claude Fable 5.2.

Tags: **[test]** a test in the suite; **[live]** seen with a real harness on the owner's login; **[probe]** the reviewer's own test, kept in `proofs/CF4-16/probes/`; **[inf]** my inference.

## Run it

```sh
scripts/demo-step5.sh codex        # claude | codex | pi | devin | muse | agy
cargo test                         # 266 pass, 17 ignored, no model called
(cd apps/ui && pnpm install --frozen-lockfile && pnpm test)    # 53 pass
```

The script builds everything, starts a Chief and a worker on a small model in a scratch folder, and opens the window. When the task is Done, click it, look at Changes, accept it. Closing the window ends the demo. `window-codex.png` beside this page is that window, on the code as it stands [live].

On the code as it stands (`6d5f1fd`) the Rust suite passed ten times in a row, and once more with only 256 open files allowed.

## What the owner must decide

1. **The arrangement.** Projects on the left; the board as one narrow list beside the terminals, and as a column for each state when the terminals are hidden; the Chief's terminal large, one member's beside it. Keep it?
2. **A member's terminal is read only until you switch typing on for it.** The Chief's always takes your keys. Keep that rule?
3. **Whether this step is closed,** once T-18 and T-19 are back with nothing over the bar, and with what is under "Not done" moved on. Before you say yes, three things ordinary use will meet:
   - **The up arrow.** Press it in the Chief's prompt to bring an earlier line back, leave it unsent, and the board holds the Chief's messages as "unsent text" until you press Enter there. That is on purpose: the board cannot see the line that came back. Enter on an empty prompt as the way out was tried in none of the six.
   - **A store opened by this build is not opened by an older host.** Its layout is one number on (a seat can be stopped).
   - **The window started from Finder would find no harness.** There is no app bundle yet; the packaging step has it.

## What is in the window

- **Board:** the staff, each with what its harness reports, how many messages it has not read, and why a message for it is held; tasks by state.
- **Terminals:** real ones, the host's own panes. Nothing is drawn from what a terminal shows.
- **A task's sheet:** brief, result, the changes in its copy, assign, accept with what it came to, send back. For a finished task whose copy was kept: where it is, why, the files, and both ways to remove it.
- **For you:** what was written to you, with a field to answer a question. **New task.**
- **A seat:** Stop (asked twice) and Start.
- **Only what the board has today.** No control for tiers, specs, history or switching the Chief, which the mockups show and the board does not have.

## What was seen working

Two ways of looking, and the table says which. **The app** is the real window, opened by the demo script and captured. **The pages** are the same pages in a test browser (Chromium), reaching a real host through the dev server: everything clicked and typed below was done there, since nothing can press a key in the app's own view from outside. The app's view is Safari's engine, not Chromium's.

| What | How |
|---|---|
| The app opens on a live Chief and worker on Codex, both terminals drawn right, the task Done, Stop on each seat | the app; `window-codex.png` [live] |
| With no host running, the app starts one, and it runs on after the window is closed | the app, then `cf4` against that host [live] |
| Accept merged the task and removed its copy; a task's real changes are shown | the pages; checked on disk [live] |
| Stop ends a seat's terminal and the board says "stopped"; "Start it" brings it back | the pages, then `cf4 board`; `window-seat-stopped.png` [live] |
| An accepted task whose copy holds a leftover build file: the copy is kept, with the reason and the file. "Remove it if nothing would be lost" keeps it and says why; "Remove it with what it holds" removes folder, branch and record, and the merged work is untouched | the pages; checked on disk; `window-kept-copy.png` [live] |
| "hi" typed into the Chief's terminal and not sent held its message, with the reason; deleted, the message went through | the pages, typed into a real Codex terminal [live] |
| The window opened on a terminal, with no key pressed, counts as no typing: a message sent at once was not held for it | the pages, watching `cf4 board` second by second [live] |
| Shift+Enter made a new line in Codex's prompt and sent nothing | the pages [live] |
| A host given only the `PATH` a program gets from Finder says of a Codex seat: "held: codex is not installed" | `cf-host` run that way [live] |
| A clean copy of the repository builds and passes its tests with no Node and no built pages | `git archive`, Node taken off `PATH`: 266 pass |
| The built window fetches nothing from the network | its files are two fonts, one script, one style sheet; the only addresses in them are names of XML formats and links in error texts |

Only Codex was opened in the window. The other five harnesses' terminals are the same host panes the six live tests of step 4b use.

## What the window types, and why it took care

The board takes every byte the window sends into a terminal for your own typing: it keeps its hands off for ten seconds, and counts the text as a draft it must never send. So this part is delivery code.

| Cause | What would have happened | What it does now |
|---|---|---|
| **A terminal answers its program's questions by itself** | Each time a terminal was shown, it would have "typed" answers to the old questions in its history, as you. Seen with all six harnesses' recorded output [test] | One place decides what leaves a terminal: your keys, your pastes, your mouse. Every answer is dropped; the host answers [test] |
| **A harness asks its terminal to report focus and the pointer** | Moving the pointer over a terminal, or clicking another window, would have held that seat for ten seconds each time [test] | Focus, the pointer moving and the wheel are passed on and not counted as you. A click is counted: it can pick from a list [test] |
| **A terminal's history loses its beginning** | Every harness asks once, at its start, for pastes in brackets. Shown a long-running terminal, the window would not have known, would have sent a pasted block as it was, and the board would have sent it on [probe] | The host keeps the modes that were set in what the history has lost, and gives them first [test] |
| **A line end was read as Enter wherever it stood** | The same pasted block, whatever the window believed | Enter is a key, and a key is one write. A line end inside anything longer is pasted text [test] |
| **The up arrow brings an earlier line back** | The board could not see that line, and could have typed behind it and sent it [inf] | After an up arrow there may be a draft, until Enter [test] |

## What the host gained for it

Each from a test that failed first.

- One sending of a terminal's output for each client that shows it, ended when it stops showing it.
- One host for each home, whatever socket it is given.
- Each change of a board announced with a number that counts up, so a window that fell behind knows.
- A client is told when its host is gone.
- **`cf4 seat stop <name>` and `cf4 seat start <name>`.** A stopped seat is not started for a message, says so, and stays stopped across a host restart.
- **`cf4 copy remove <T-n> [--anyway]`.** The same look as at accept, with the reason and the files; with `--anyway` the copy goes with what it holds, but never while a program works in it.

## The checks

| Check | By | On | Verdict |
|---|---|---|---|
| 1 | Claude Opus 5.5 | what a terminal in the window sends and shows (`personsInput.ts`, `paneSession.ts`, the host's reading of keys) | Not ready: a paste after a history that lost its beginning would be sent by the board |
| 2 | the same | the fix, and three smaller changes | Ready: nothing blocks. Three notes, below |
| 3 | the same | the window's own code around that, the shell, and the host's side | not in yet (T-19) |
| 4 | GPT-6.2 Astra | removing a kept copy, stopping a seat, the store's new layout | not in yet (T-18) |

## Not done

- **How long a harness reports a question after its answer** is timed for Claude Code only (25 to 37 ms). Codex in this version asks only when its model wants out of its sandbox, which took more than a command to bring about; the test for it takes any harness's arguments and key (`live_timing_other_<harness>`).
- **Started from Finder:** there is no app bundle yet, so the app itself could not be started that way. A host given Finder's bare `PATH` does not find the harnesses (see the table). It belongs with packaging.
- **Removing a kept copy whose worker left the task's branch:** `--anyway` looks for the checkout on the task's branch at the copy's folder, finds none, and keeps the copy with a pointer to `git worktree list`. The copies reviewer is asked what it should go by (T-18).
- **A terminal shown for the first time at another size** than it was started at keeps its old drawing until the harness draws again.
- **From check 2:**
  - a history cut inside the very sequence that asks for bracketed paste gives nothing first, until the terminal writes again (about 1 in 100, once in a terminal's life, and the line-end rule covers the board meanwhile);
  - a block pasted behind the board's own waiting line counts as the Enter for that line, and the line may be typed twice later;
  - the way out of the hold after an up arrow, Enter on an empty prompt, was tried in none of the six.
- **The screens themselves have no tests,** only the logic under them. I looked at them and clicked through them in a test browser, and looked at the app.
- **Nothing was typed or clicked in the app's own view,** only looked at. Keys, pastes and clicks were tried in Chromium; the app uses Safari's engine.
- **Not in the window:** adding a project or a seat, and `cf4 say` (the Chief's terminal is where you talk to it).
- **Windows** was not run.
