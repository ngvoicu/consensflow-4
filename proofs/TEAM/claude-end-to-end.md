# Claude Code end to end, with your own plugin (TEAM-36)

The owner, 2026-12-02: keep the full native experience of each harness; pick one integration and prove it end to end, with two tasks in parallel, a restart mid-task, both back in the right conversations, nothing delivered twice, and the harness's own tools. Claude Code is the first ([HARNESSES.md](../HARNESSES.md)).

**The run** ([record](runs/claude-end-to-end/)): `SCENARIO=tasks BROWSER=1 ROLE=researcher PROJECT_DIR=~/cf4-claude-check scripts/app-run.sh claude`, built at `a0b5d8d`, in the native app on the Mac. ✅ every step passed. (A first run at `7d31746` passed too; its record is replaced by this one, whose checks tell Playwright's browser from Chrome DevTools'.)

| Step | What happened |
|---|---|
| 1 | New project: a Lead and a standard researcher on Claude Code, `claude-haiku-5-5` picked from its own list; no arguments |
| T2 | Two tasks to the researcher at once from New task, T-1 by role and tier, T-2 by name; each in a terminal of its own, opened from its card |
| T3 | Each picked a number in its own conversation only, then asked you a question |
| T4 | The app quit and the host stopped with both waiting; opened again, the project was paused with no terminal running, and the messages read the same byte for byte |
| T5 | T-1's question answered while the project was paused, so the answer crossed the restart unread; resumed, both terminals came back |
| T6 | T-1 finished "green 317 falcon": the answer, the number it picked before the restart (on its own screen then), and the page's word. Accepted from its card while T-2 still waited: only T-1's terminal ended |
| T7 | T-2 answered after that; it finished "fox 734" in its own terminal, the same pane, and was accepted. Each task picked from a range of its own, and the run fails if a task's number is on the other's screen |
| T8 | Nothing brought twice: each task's brief, question, answer and result on the board once, eight messages in all |

**Your own plugin, through its MCP server.**
- T-1's brief asked it to open a page with its Playwright browser tool and read the word. The page was served by the run on this Mac, and its word appears only once the page's script runs.
- The page's server wrote down who asked: Chrome, twice (`/` and `/favicon.ico`), and nothing else. A Chrome visit alone fits Chrome DevTools' plugin too, which is also yours and connected.
- So T-1's terminal was saved as the page was visited. It shows `plugin:playwright:playwright - Navigate to a URL (MCP)` and `Page snapshot (MCP)`, and no Chrome DevTools tool.
- The result carries the page's word, "falcon", checked by the run.

**What "nothing brought twice" covers.** It is counted on the board. `cf4 inbox` marks a message read in the store, so what could come again is only the board's pointer line typed into the terminal, and pointers are not counted.

**Settings files.** Only `~/.claude.json` changed, which this Claude Code session writes too. `~/cf4-claude-check` was emptied at the end.

**Your connectors.** Every Claude Code team member loads your claude.ai connectors too, Interactive Brokers among them, and acts without asking. You chose to keep it so (2026-12-03). The brief kept this one to its one tool.
