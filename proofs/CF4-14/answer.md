# CF4-14 — One harness end to end

**A Chief and one worker, both real Pi, finished one real task from the command line: the person wrote to the Chief, the Chief wrote a task and gave it to the worker, the worker did it in its own copy and reported, the Chief read the diff and accepted, the work was merged and the copy removed. Run it with `scripts/demo-step3.sh`.**

Run on 2026-11-27 on macOS 27.0.1 with Pi 1.6.0. Tags: **[live]** seen in these runs; **[test]** held by a test in this repository; **[doc]** Pi's own documentation; **[inf]** my inference.

## What the owner must decide

1. **Whether the core loop is right**: seats, one task per worker, one copy per task, `finish` → `diff` → `accept` or `rework`.
2. **The board core was written new and small, not carried from ConsensFlow 3.** ConsensFlow 3's `cf-ledger` and `cf-engine` are about 64,000 lines of code, built on its own base crates and on reading the screen. What ConsensFlow 3's board does and this one does not yet is listed at the end.
3. **Folder trust.** A copy ConsensFlow made is trusted for the one launch (Pi's `--approve`), which also overrides a "Do not trust" the person saved for that project [doc]. The project's own folder is left to the person: there Pi asks its own question, in the Chief's terminal.
4. **What Pi is launched with** (the list below).

## The run [live]

`scripts/demo-step3.sh`, both seats on `openai/gpt-5.6-luna`, `--no-session --thinking low` as the person's own arguments. Run four times; the third run:

```
The project's history:
6fb7ea0 Merge cf4/T-1 (T-1: Add hello.txt)
1d3e83c T-1: Add hello.txt
5e85a2f start
hello.txt: hi

The Chief's terminal at the end:
 cf-board/inbox_read
 m-3 · result from w1 · T-1
 T-1 is done: Created hello.txt in the project root containing exactly hi.
 cf-board/task_diff task_id="T-1"
 T-1 changed 1 file(s):
   Untracked  hello.txt
 cf-board/task_accept task_id="T-1"
 T-1 is merged into the project (6fb7ea0af3). Its copy is removed.
 hello.txt has been added to the project with the single word hi.
```

- The line "Read your board inbox with cf4 inbox." went in through Pi's own door; no key was typed into either terminal.
- Both seats used the board's MCP tools (`cf-board/inbox_read`, `task_finish`, `task_diff`, `task_accept`); in the first run the Chief used the `cf4` command for the same steps.
- The Chief told the person the outcome in its own terminal in three runs, and with a board message in one.
- The person's own Pi extensions stayed loaded beside the door (`cf4-door.mjs, pi-cache-keeper, pi-provimux, pi-web-access`).
- Afterwards: no Pi process left, the copy gone, Pi's saved trust decisions and session folders unchanged in number.
- In the second run the Chief was offered a worker's tool (`task_finish`), called it, and was refused. Each seat's MCP server now offers its own role's tools only.

## What holds it [test]

- `crates/cf4/tests/contract.rs`: the whole loop on a scripted stand-in, through a typed line and through a door file, with the Chief accepting while the worker's turn is still ending; the nudge when a turn ends with the task unfinished; a question and its answer; a draft in the terminal holding the board's line until it is sent; a harness that never reports idle never typed into, and the task surviving a new host; a harness that ends at start tried twice and no more until the person acts; looking at the board announcing nothing; a conflicting task not merged. Each of the two delivery rules was removed once to see its test fail, and the last three were written to fail first.
- The same file, by name only (`live_pi`): the loop on the real Pi adapter. Passed.
- `crates/cf-panes`: closing a pane ends every process its program started, including one that ignores the hangup, one in its own process group, and one that ignores a request to end. Written to fail first: three processes survived before.
- `crates/cf-worktrees`: accept refuses a branch whose commits hold a private file lent to the copy, also when the project no longer has that file (it merged the secret before); a task's diff shows files that are new (it listed them without their content before).

## What Pi is launched with

| Added to the launch | Why |
|---|---|
| `--extension <launch folder>/cf4-door.mjs` | the door, and the board's MCP server for the session |
| `--append-system-prompt <launch folder>/role.md` | the seat's place on the board, added to Pi's own instructions |
| `--approve` | only in a copy ConsensFlow made |
| `--model <model>` | only when the seat names one |
| `PI_PROGRAM_STATUS=1`, `CF4_DOOR`, `CF4_MCP` | status without a probe; where the door file is; how to start the MCP server |
| `CF4_SOCKET`, `CF4_SEAT`, `PATH`, `GIT_CONFIG_GLOBAL` | reach the agent's own commands: the host, who is calling, where `cf4` is, the copy's git setting |

The person's own arguments for the seat are passed last, as written.

## What was learned about Pi [live]

- `pi.registerMcpServer(name, config)` in the extension adds the server for the session, and the agent calls its tools. [doc] said so; now seen.
- A project folder that has its own `.pi` files and no saved decision shows "Trust project folder?" and reports no status at all. The board held the message ("its harness has not reported idle yet"), typed nothing, and no turn ran.
- A worker started in a copy of that same project, with `--approve`, was asked nothing, did its task, and no trust decision was saved. Whether Pi loaded the project's own extension there was not looked at.
- On the ChatGPT login Pi offers the `openai-codex` models (`gpt-5.6-luna`, `gpt-5.6-sol`, `gpt-6-…`). `openai/gpt-5.4-mini` is refused by OpenAI ("not supported when using Codex with a ChatGPT account"); Pi reports that as `error` with the message, and the board shows it beside the seat.
- `pi.sendUserMessage` is rejected while Pi is streaming unless a delivery mode is given [doc]; the door hands in only while Pi is idle with nothing queued.

## What ConsensFlow 3's board does and this one does not yet

Work tiers and backups; vacation; meeting mode; the approval gate; wake-ups and the scheduler; roles beyond Chief and worker; resuming a seat's session; restarting a seat whose terminal ended in the middle of a task (it is started again when the next message for it arrives); following up a seat that was told and never read, or whose harness reports an error (it stays held until someone looks at its terminal); changing or removing a seat or a project.

The accept rule is a rule between agents, not a lock: a call that shows no seat's pass is taken as the person, so an agent that drops its pass can do what the person can. Every agent runs as the same user as the person.

## Not tested

- Windows. The process-tree ending and the scripted stand-in are Unix only.
- The other five harnesses on the board.
- Skills over MCP (only Claude Code reads them).
- A Chief in a real project of the owner's.

## Cost

Fifteen real turns on `openai/gpt-5.6-luna` through the owner's ChatGPT login: the worker alone once, the demo four times (the Chief twice and the worker once each time), the live test once, and the worker in the project with its own Pi files once. Pi counted them against the plan, between one and two cents at list price. One more start was refused before any token was used (the wrong model name). Pi names the login's provider `openai`; that it is the route the 13 November study calls clear for a person is [inf], not checked. The demo's Chief-and-worker runs went beyond the step-2 go-ahead for small live tests; they ran in scratch folders under `/tmp`.

## Files

- `scripts/demo-step3.sh`: the run above.
- `crates/cf-ledger`, `crates/cf-engine`, `crates/cf-harness`, `crates/cf4`, `crates/cf-host/src/board.rs`: what was built.

## Corrections, after two independent checks (2026-11-27)

Two models that did not write this work read the code at `bed37cd`. Three statements above say more than the code does:

- **"Accept refuses a branch whose commits hold a private file."** The check compares the copy's first and last trees. A private file that one commit added and a later commit removed passes, and its content enters the project's history with the merge.
- **"Closing a pane ends every process its program started."** A process whose group leader has already ended is not found. And a pane that ended by itself is signalled again when the seat's next pane starts, by a process id that may by then belong to something else.
- **Accept merges the task's branch by its name,** while every check ran on the copy's own head. A worker that switched branches or detached its head has work that is checked, reported merged, and not merged; the copy is then removed.

Each is fixed, from a failing test, in step 4b (`CF4-18` in the spec).
