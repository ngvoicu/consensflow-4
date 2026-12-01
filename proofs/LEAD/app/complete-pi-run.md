# One complete Pi run inside the built Mac window (2026-12-01)

The owner: "give me one complete Pi run inside the built Mac app: assign work, answer a question, approve a handoff, send back a wrong file, verify the correction, and reopen with history intact. Track board approvals separately from harness permissions."

**Verdict: passed, three times.**
- Run 1 was by hand, step by step, at `1b5a2c4` plus the test door below.
- Run 2 was the script, `scripts/app-run.sh pi`, on the same build.
- **Run 3 is the run of record:** the script again, with role and tier routing built. The worker was made a standard worker in the form, and the Lead gave both its tasks by role and tier.
- All three used real Pi agents (`openai/gpt-5.6-luna`) in a plain folder with no git.
- All three ran in **a build of the window with a test door added** (the `test-door` feature), not in the build you run. The window's pages, the shell and the host are the same code in both builds.

## Run 3: with routing by role and tier (the run of record)

`scripts/app-run.sh pi`. It ran the same twelve steps as run 2 (below), with two changes:

- **The worker's tier.** In the New project form it chose "standard" from the worker's Tier box, which starts empty.
- **The brief.** It asked the Lead to give the file "to a standard worker by its tier (not by name)".

What it showed:

- **Every step passed** (`runs/complete-pi-tiers/verdict.txt`).
- **The Lead routed by tier itself.** It gave both tasks, the file (T-2) and its fix (T-3), as a worker of the standard tier, and the board gave each to w1. The routes were read from a copy of the store (`runs/complete-pi-tiers/routes.txt`).
- **Step 12.** lead1 answered: "You chose 'hi'; you sent back the defect that it contained an exclamation mark (hi!) instead of exactly hi."
  - The question wrapped over two lines on the screen, so the script's cut missed it, and its check for "hi" matched the question's own "which".
  - The answer above passes on its own. The judge now joins the screen into one line before it cuts, and looks for "hi" as a word.
  - Tried on the saved screens of runs 2 and 3, it pulls out exactly each answer. A wrong answer fails it.

## How the window was driven

- **The door.** The window was built with the `test-door` feature (`apps/desktop/src/test_door.rs`). It opens only when `CF4_TEST_DOOR` names a socket, and it runs a piece of script in the window's own page.
  - `scripts/mac-app/door.py` sends one piece of script.
  - `scripts/mac-app/page-helpers.js` presses a button by its words, fills a field by its label, opens a card, and types into a terminal.
- **The build you run has no door.** `scripts/app.sh` builds without it, and the test build goes to a folder of its own (`apps/desktop/target/test-door`).
  - `strings` finds `test_door_said` twice in the test build, and not at all in the build `scripts/app.sh` makes.
  - The feature adds no crate: `apps/desktop/Cargo.lock` is unchanged.
- **A press fails where you could not make it.** Each press, field and terminal is refused if it is hidden, disabled, outside the window, or under something else at its middle. Something out of view is scrolled to first, as a person would.
- **What a press is.**
  - A press is the page's own click on that button.
  - A field is filled the way typing fills it.
  - Typing into a terminal goes in through the terminal's own input.
- **Not used:**
  - the macOS pointer and keyboard (the window did not need to be in front);
  - the system's folder chooser (the folder was typed into the form's field);
  - the New task button (the Lead made its own tasks).
- **Where this came from.** ConsensFlow 3 tests its page in a browser and judges the product through processes, files and HTTP. Driving the built window itself is new in ConsensFlow 4.

## Run 2: `scripts/app-run.sh pi`

Human approval was required for the whole run. Every step is judged by the script, which stops at the first that fails. Its words are in `runs/complete-pi-scripted/verdict.txt`.

| # | Step | Done in the window | Judged |
|---|---|---|---|
| 1 | Team | New project: untick "This project has a Chief", Add a lead, Add a worker (both Pi), Start project | lead1 started with the project; no Chief |
| 2 | Approvals on | Project settings: tick "Human approval required" | the project requires approval |
| 3 | Brief | typed into lead1's terminal, then Enter | lead1's question is m-1, to you: "Which single word should hello.txt contain?" |
| 4 | **Answer a question** | For you → Read it → `hi` → Answer | m-2, from you to lead1 |
| 5 | **Assign work** | (lead1 made T-1 and gave T-2 to w1) | what waits is lead1's task to w1, and w1 has not started |
| 6 | **Approve a handoff** | For you → Review → Approve | w1 started |
| 7 | Result | every handoff after that approved in Review; For you → Read it | T-1 finished by lead1 with hello.txt holding exactly `hi`; one result to you |
| 8 | **Send back a wrong file** | `hello.txt` changed to `hi!` by hand; T-1's card → the defect → Send it back | T-1 reopened |
| 9 | **Pending work across a restart** | with the fix's handoff waiting: the app quit **and the host stopped**, then the app opened again | the messages and what waits are the same, byte for byte; T-1 is still reopened; For you shows the approval; the project came back paused, and Resume was pressed |
| 10 | **Verify the correction** | the fix's handoffs approved; T-1's card → what you verified → Record the check | the drawer says "Checked by you"; T-1 is checked |
| 11 | **Reopen with history** | Close, quit, host stopped, opened again, Resume | the 9 messages are the same, byte for byte; T-1 is still checked; lead1 comes back |
| 12 | Recall | typed into lead1: which word, and what defect? | lead1's answer: "You chose 'hi'; you sent back the exclamation mark in 'hi!'." |

**On step 12.**
- In the run of record, the script looked for "hi!" or "exclamation" anywhere on lead1's screen. That was a weak check: those words were already on the screen from earlier turns.
- lead1's actual answer, above, was read from the last thing its turn said (`runs/complete-pi-scripted/lead1-last-answer.txt`). Taken alone, it passes.
- The script now judges only the text after the question.

**A wait I got wrong along the way (not a product fault).**
- An earlier scripted run stopped at step 12: it waited for lead1 to say "idle".
- Pi says "idle" when it starts and "done" when a turn ends. The waits now accept either.
- Steps 1 to 11 had passed in that run too.

## Run 1: by hand

These are the same steps, one command at a time, with the window shown on the desktop for the pictures.

- **The reopen.** The app was quit while the host kept running, and nothing was pending at the quit, so this was a reopen of the app only. Run 2 covers the host's restart with work pending.
- **Messages that waited.** Only messages between team members waited for approval: m-3, m-4, m-7 and m-8 (`runs/complete-pi/approvals.txt`, approval 2). Read from a copy of the store.

## Board approvals, kept apart from harness permissions

- **What this run shows.** Board approvals only: what team members write to each other waits for you, in For you → Review. Your own messages, and the leads' messages to you, did not wait.
- **What it does not show.**
  - Pi asks for no permissions, so no harness permission prompt came up.
  - A harness's prompt shows on its member as "blocked", with its own strip ("waits for you in its terminal", Show terminal).
- **Held by a test.** `apps/ui/src/app/forYou.test.tsx` checks that each kind has its own strip and button, and that neither opens the other:
  - a prompt with no approval waiting;
  - an approval with no prompt;
  - both at once.
- **Still to show live:** a harness with permission prompts (Claude Code or Codex) running under human approval.

## The previous layout, on real data

Run 1's store was of layout 23. A copy of it was opened by today's build: every message the same, a copy of the store as it was kept beside it, and w1 a standard worker ([store-upgrade.md](store-upgrade.md)).

## Files

- **`runs/complete-pi-tiers/`**, run 3: the same files as run 2, and `routes.txt` (each task's role and tier, and each member's tier).
- **`runs/complete-pi-scripted/`**, run 2:
  - `verdict.txt` and `steps.log` (which message was approved, in order);
  - the messages and what waited, before and after the restart with pending work;
  - the board and the messages before and after the last reopen;
  - lead1's screen, and its last answer.
- **`runs/complete-pi/`**, run 1: the messages, the board before the quit and after Resume, and each message's approval.
- **`pictures/complete-pi-checked-by-you.png`**: T-1's drawer with the check recorded (run 1).
- **`pictures/complete-pi-reopened-recall.png`**: the reopened window, with lead1's recall (run 1).

## Harness settings

- Pi's settings files kept their names and times in both runs.
- `~/.claude.json` changed during each run. It belongs to the Claude Code session that ran the tests; no run started Claude Code.
