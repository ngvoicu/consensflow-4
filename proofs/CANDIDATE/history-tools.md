# Tool calls and reasoning in a coordinator's history

Your words, 2026-12-03: "Continue the approved history work for tool calls and harness-provided reasoning summaries."

## What the board does now

The board's copy of a Chief's or a lead's conversation ([memory.md](memory.md)) now keeps two more kinds of line, each in its place among the words:

- **Its tool calls.** Each is one line: the tool's name and what was asked of it.
  - An object's fields are said as `name: value`.
  - Short fields come first, so a file's body never hides its path.
  - Each field is held to 80 characters, and the line to 200.
  - It is masked before it is cut, so a key is never shown in part.
  - What the tool gave back is never read.
- **Its reasoning, where its harness wrote it readably.**
  - Some harnesses keep it encrypted, or signed and empty. Of those lines, only the first is kept.
  - The history then says once: "(its reasoning is not told where its harness kept it unreadable)".

`cf4 history` tells:

- the reasoning, by default, held to 600 characters (it is kept whole);
- the tool calls only with `--tools`. Without it, the heading says how many were not told: "(3 tool calls of its are not told here: cf4 history --tools tells them)".

The card's History has a "Tool calls too" box that does the same.

The history keeps the copy's own order. The board's messages go in by time among it. A message's words are timed by their latest words, so a tool call after them is told after them.

## What each harness's record gives

| Harness | Tool calls | Reasoning | Seen in a real record? |
|---|---|---|---|
| Claude Code | `tool_use`, `server_tool_use` (the advisor) | `thinking` text; `redacted_thinking` is unreadable | tool calls yes (its fixture); thinking text as ConsensFlow 3's fixture has it |
| Codex | `custom_tool_call` (its code), `function_call`, `local_shell_call`, `web_search_call` | `reasoning`'s summary | tool calls yes; its summary was empty in the fixture (unreadable) |
| Pi | `toolCall` | `thinking` | tool calls yes; thinking signed and empty in the fixture (unreadable) |
| Muse Code | `assistant_tool_calls_committed`, each call | `reasoning_committed` | tool calls yes; reasoning encrypted in the fixture (unreadable) |
| agy, Devin | not read | not read | |

## Tests (each written first and seen to fail)

- `crates/cf-harness`:
  - each reader on its real fixture: the three tool calls in order, the reasoning in its place, and no tool output;
  - each reader on readable reasoning written as its harness writes it;
  - the tool-call line: short fields first, each field held short, and the line held short, masked first;
  - keys in the four shapes a harness writes arguments in, each masked: a header in a command, a nested JSON value, Codex's code with escaped quotes, Muse Code's JSON text.
- `crates/cf-ledger`: tool and reasoning lines are kept as such. A kind a later build adds is read past.
- `crates/cf-host`:
  - the copy keeps only the first unreadable reasoning;
  - the history tells tool calls only when asked, and says once what it does not tell;
  - the copy's order is kept, with the board's messages put in by time. This test fails with the old time sort.
- `crates/cf4/tests/contract.rs`: `a_leads_tool_calls_and_reasoning_are_kept_and_its_tool_calls_told_when_asked_for`. A lead's record holds reasoning, unreadable reasoning, and a tool call holding a key. After the record is gone:
  - the history tells the reasoning;
  - it says once what is unreadable, and how many tool calls are not told;
  - with `--tools`, it tells the call with the key masked, in order.
- `apps/ui`: the History dialog's "Tool calls too" box asks for them from the newest page.

## Live (Mac, 2026-12-03)

`scripts/live-history.sh`, run from a copy. No window was opened: a host and `cf4` ran on a scratch home, and your board was not touched.

Each run had one lead on its harness's own model, and one small turn typed to it through the board: think first, read notes.txt, run `ls no-such-folder`, change nothing, and reply DONE.

| Harness | Tool calls told with `--tools` | Reasoning | Records |
|---|---|---|---|
| Pi | 3: the board's `inbox_read`, `read path: notes.txt`, `bash command: ls no-such-folder` | readable: told in its place | [history-pi](runs/history-pi/) |
| Claude Code (in `~/cf4-claude-check`, emptied after) | 4: `ToolSearch`, the board's `inbox_read`, `Read`, `Bash` | readable: told in its place | [history-claude](runs/history-claude/) |
| Codex | 3: its code, each an `exec_command` (`cf4 inbox`, `cat notes.txt`, `ls no-such-folder`) | none written (an empty summary): said once to be unreadable | [history-codex](runs/history-codex/) |

In each run:

- Without `--tools`, the history told no tool call, and its heading said how many it did not tell. The number matched what `--tools` told.
- The read of notes.txt was told before the lead's DONE.

Claude Code's lead, with `--tools`:

> lead1's tool call: mcp__cf-board__inbox_read
>
> lead1's reasoning: The note comes from the person through the board, and it asks me to read notes.txt, run ls on no-such-folder, and then reply exactly "DONE." …
>
> lead1's tool call: Read file_path: ~/cf4-claude-check/notes.txt
>
> lead1's tool call: Bash command: ls no-such-folder; description: List a folder that does not exist
>
> lead1: DONE

**Found and fixed.** Pi sends the options it leaves unset as `null`, and the first Pi run told them ("read limit: null; offset: null; path: notes.txt"). A field asked as nothing is now left out (test first). The Pi run kept here is the run after the fix.

**Settings files** (names and times only). None changed, except `~/.claude.json` during the Claude Code run. Claude Code rewrites that file in every session, this one included.

Not run: Muse Code. Its account is at its usage limit until 16:00 UTC, and its fixture's reasoning is encrypted.
