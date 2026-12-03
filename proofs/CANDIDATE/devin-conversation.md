# Devin keeps its conversation (CAND-23)

You asked whether Devin's fresh conversation after every restart happened in ConsensFlow 3. It did not: ConsensFlow 3 took Devin's conversation up. ConsensFlow 4 now does too, and reads what a Devin Chief or lead said for `cf4 history`. Devin's own store is never opened.

## How

Devin names each session itself and hands the name to no command the agent runs. Today's Devin (3000.16.11) says it in two files the launch can name, and the board reads both ([probes](devin-agy-probes.md)):

| File | What Devin writes there | What the board reads, and when |
|---|---|---|
| Its wire log, `<launch folder>/devin-wire.jsonl` (the variable `CHISEL_PURE_ACP_WIRE_LOG`, as ConsensFlow 3 set it) | What it does. It names the session from the moment it is in it, and a `/new`'s at once | The last session named at the log's end, as each turn begins. By then Devin has taken a line in that session. A session resumed with no message in it opens idle and drops what is typed (ConsensFlow 3's finding), so the name is not taken earlier |
| Its export, `<launch folder>.devin-conversation.json` (`--export`) | The whole conversation it is in, under the session's id, at each turn's end. It is written beside the launch folder, which is made fresh at each start | The session's id as each turn ends, and what was said, for the history: your words, its words, its reasoning, and each tool call's name and what was asked (never what the tool gave back). Devin's own instructions and rules are left out |

After a restart, Devin is started with `--resume <id>`. A resumed Devin came back in the "don't ask" mode it was started in, so the `/bypass` that ConsensFlow 3 typed is not needed.

Other cases:
- **Another conversation in the export:** the export is read only for the conversation it names.
- **The export and the log disagree:** where the log names another session, the export's name is not taken: the export is one not written again yet. Devin's log names a session from the moment it is in it, a `/new`'s too; its export is written only as a turn ends.
- **Half written:** an export that can't be read whole is not read at all.
- **`/new` typed in Devin's terminal:** the board follows it. The conversation left is kept for the history, as one a Switch ends is.
- **The same for Codex, agy and Muse Code:** each names its session to the board with its agent's calls. Before, a new name was written over the old one, and the history no longer told the old conversation.
- **The team member's own arguments:** its own `--export` is dropped. Its own `--resume`, `-r`, `--continue` or `-c` says which conversation it is in, and the board then keeps none.

Tests, each failing first:
- **Devin's adapter:** its export, its log, its resume, and the person's own flags.
- **The host's record reading:** a record of another conversation, and one not read whole.
- **Four contract tests**, on a stand-in harness that names its conversation as Devin does:
  - followed and taken up;
  - stopped in the middle of its first turn;
  - a conversation left for a new one, from the agent's call and from the record;
  - nothing said to be missing of a conversation whose record moved on.

## Live, in the app ([record](runs/devin-app-12-of-12/))

`scripts/app-run.sh devin`, built at `5970585`. ✅ **12 of 12**, the first full pass with Devin. Before this it stopped at 11 of 12 ([TEAM](../LEAD/app/app-run-each-harness.md)).

| Step | What happened |
|---|---|
| 1 | A Devin lead and a Devin standard worker, from the New project form, on Devin's own model ("adaptive") |
| 2 to 4 | lead1 asked you the word. The app quit and the host stopped with the question waiting. Opened again, it still waited, and was answered in the inbox |
| 5 to 8 | lead1 gave the writing to w1 by role and tier, finished T-1 with `hi`, took the wrong file back from the card, and finished the correction, which you checked |
| 9 | Closed, quit, stopped, opened again: the messages the same byte for byte |
| 10 | **Asked without tools what it remembers: "Word: "hi"; defect: the file contained "hi!" instead of exactly "hi"."** It came back in its own conversation, across the two restarts |
| 11 | No harness question in any terminal |
| 12 | Switched from its card, adaptive to `swe-2-1`. The new conversation took the hand-over, and `cf4 history` tells the earlier one: your brief, its reasoning, the board's messages and its replies ([history.txt](runs/devin-app-12-of-12/history.txt)) |

Settings files: only `~/.claude.json` changed, which this Claude Code session writes too. Devin's `config.json` kept its time.

**Again at `9e9c5c7`** ([record](runs/devin-app-12-of-12-9e9c5c7/)), with the export's name taken only where the log agrees: ✅ **12 of 12**. After the reopen: "You chose `hi`; the defect was `hello.txt` contained `hi!` instead of exactly `hi`." Every settings file kept its time. The history now runs to two pages, so the earlier conversation's heading is on page 2, which the record does not hold. Step 12 checked it.

**The first run** ([its record](runs/devin-app-1-stopped-mid-turn/)) stopped at step 5, on a real fault, at `b88ac85`:
- The host was stopped while lead1's first turn was still under way, just after it asked you its question.
- Devin writes its export only as a turn ends, so the board did not have the name yet.
- lead1 came back in a new conversation. It read your answer "hi" and called it "nothing actionable", not knowing the brief.

The wire log, read as each turn begins, closes that gap (`5970585`).

**In the record's history**, the earlier conversation's heading still says "when it was last copied, its record there is now of another conversation". That is untrue: nothing of it was missing. Devin's one export had moved on to the conversation after the Switch. Since `9473d8e` the history says nothing there (`a_harness_that_names_its_conversation_in_its_record_is_followed_and_taken_up_by_that_name`).

## What it does not show

- **Windows.** Devin there keeps its folders under `USERPROFILE`. The export and the log are files the launch names, but they have not been run there.
- **A Devin terminal stopped before its first turn began.** No name is known then, and it starts a new conversation. Nothing was said in it.
- **The model you pick with `/model` in a Devin terminal is not carried to the next start.** Devin's export names each turn's model, but it is not read for that yet.
- **The board's tools for Devin** are still the `cf4` command. They would need a file in your project's folder ([probes](devin-agy-probes.md)).
