# Each harness: what you have in its own client, and what you have in ConsensFlow 4 (checklist, kept up to date)

The owner, 2026-12-02: "Start with a per-harness checklist of what works in the native client versus in ConsensFlow." The aim is to keep the full native experience of each harness for every role, and to claim only what has been shown.

**How a team member runs.** Every team member is the harness's own program, started on your own login, in a real terminal that the window shows and that you can type into. The board adds what it needs for that one launch only (its role text, its MCP server or door, the folder's trust, the "don't ask" mode) and writes nothing into your settings. Each adapter lists what it adds and why, in `FLAGS` in its own file (`crates/cf-harness/src/<harness>.rs`).

**Kept by the owner's decision:**
- Your claude.ai connectors in every Claude Code team member, Interactive Brokers among them (2026-12-03: yes to "leave your claude.ai connectors loaded for Claude Code team members"). They load as in your own Claude Code, and a team member uses them without asking; a brief can keep it to the tools it needs.

**Out by the owner's decision:**
- Asking before acting (2026-12-02: "never ask before acting, we don't want this feature"). Every team member starts in its harness's own "don't ask" mode, in a trusted folder. A member's own argument that would make it ask is dropped before the launch, and the window no longer shows it.
- Board approvals (removed 2026-12-02).

**Marks:**
- ✅ shown with real agents (the run is linked)
- ◐ in place by how the launch is built, not yet shown live with that harness
- ✗ not yet, or not possible, with why
- — does not apply

Mac runs unless the column says otherwise.

## 1. What you keep from the harness's own client

| | Your login and billing | Your settings, plugins, skills, extensions | Your own MCP servers | Slash commands you type | Browser tools | The same conversation after a restart |
|---|---|---|---|---|---|---|
| **Claude Code** | ✅ ([run](TEAM/coordinators-change-and-switch.md#claude-code-without-asking-in-the-folder-you-trusted-once-team-03)) | ✅ your Playwright plugin used by a team member ([end to end](TEAM/claude-end-to-end.md)) | ✅ the plugin's MCP server, beside the board's ([end to end](TEAM/claude-end-to-end.md)) | ✅ `/model` typed in a Lead's terminal, kept at reopen ([run](TEAM/runs/app-claude-own-model/)) | ✅ a page read with Playwright's browser, the visit written down by the page's server ([end to end](TEAM/claude-end-to-end.md)) | ✅ (`--session-id`); two tasks at once, each back on its own after a restart ([end to end](TEAM/claude-end-to-end.md)) |
| **Codex** | ✅ ([run](TEAM/runs/milestone-codex/)) | ◐ per-launch `-c` settings over your `config.toml` | ◐ the board's server beside yours | ◐ `/` in a Lead's terminal opens its own menu (/daybreak /fast /ide /keymap /model, …) and Esc closes it; no command run yet ([run](TEAM/runs/slash-codex/)) | ◐ not tried | ✅ the Lead remembers after the reopen ([run](TEAM/runs/milestone-codex/)); two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-codex/)) |
| **Pi** | ✅ ([run](TEAM/runs/app-tasks-mac/)) | ◐ the board's extension is added beside yours | ◐ the board's server comes through its extension | ◐ `/` in a Lead's terminal opens its own menu (/settings /model /tree /thinking, …) and Esc closes it; no command run yet ([run](TEAM/runs/slash-pi/)) | ◐ not tried | ✅ two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-pi/)) |
| **Devin** | ✅ ([run](TEAM/runs/milestone-devin/)) | ◐ | ◐ yours load as usual; the board reaches it by `cf4` commands | ◐ not tried | ◐ not tried | ✗ no Devin conversation is kept yet (TEAM-33) |
| **Muse Code** | ✅ ([run](TEAM/runs/milestone-muse/)) | ◐ per-run `-c` settings, nothing saved | ◐ the board's server beside yours | ◐ `/` in a Lead's terminal opens its own menu (/bug /clear /compact /copy /cron, …) and Esc closes it; no command run yet ([run](TEAM/runs/slash-muse/)) | ◐ not tried | ✅ the Lead remembers after the reopen ([run](TEAM/runs/milestone-muse/)); two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-muse/)) |
| **agy** | ✅ its list read signed in ([attempt](TEAM/runs/app-agy-attempt/)) | ◐ the launch's settings add to yours | ◐ yours load as usual; the board reaches it by `cf4` commands | ◐ not tried | ◐ not tried | ✅ by the id agy gives its conversation: the Lead remembers after the reopen, and a Switch hands over to a new one ([run](TEAM/runs/app-agy-attempt-5/)) |

## 2. What the board needs from each

| | A task gets in | The agent's own words handed over | Its model list read | `cf4 history`: what you and it said, kept by the board from its own record | Windows |
|---|---|---|---|---|---|
| **Claude Code** | typed line | ✅ a hook for the launch writes its last reply ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ ([run](TEAM/coordinators-change-and-switch.md#claude-code-without-asking-in-the-folder-you-trusted-once-team-03)) | ◐ the command line, up to its folder-trust question ([W5 run 2](CF4-W5/runs/2-claude-through-the-host.txt)) |
| **Codex** | `codex queue` into its own thread (typed until the thread is known) | ✗ its hooks run only once you trust them, which is not the board's to give ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ ([run](TEAM/runs/switch-pi-codex-2/history.txt)); kept by the board live ([run](CANDIDATE/memory.md)) | ◐ the command line: a task and a file change ([W3 run 6](CF4-W3/runs/6-codex-desktop-passed.txt)) |
| **Pi** | the board's extension hands it in; nothing typed | ✅ the extension writes its last reply ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ ([run](TEAM/coordinators-change-and-switch.md)); kept by the board and read with its record moved aside, for a Chief and a lead ([run](CANDIDATE/memory.md)) | ✅ the window and the command line ([run](CF4-W6/runs/app-tasks-windows/)) |
| **Devin** | typed line | ✗ its config would be replaced, not added to ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✗ it keeps what was said in a database of its own, not read: its history says so | ✗ not tried |
| **Muse Code** | typed line | ✗ not known to add to your hooks ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ◐ read by the adapter, not shown live | ✗ it never asks the status question there |
| **agy** | typed line | ✅ the first line, with its report that the turn ended ([CF4-17](CF4-17/answer.md)) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ◐ its transcript read by the adapter (agy 1.5.13's, kept by ConsensFlow 3), not shown live | ✗ a sign-in on the desktop |

**Working or waiting:** all six report it themselves in their terminal, and the board reads only that, never the screen.

**One rule for delivery, every harness:** a line is told only to a terminal that has reported idle since it started, has stayed idle for its harness's settle time, and holds none of your unsent typing. Otherwise it waits, and the board says why.

## 3. What is not proven yet

- **Your plugins, skills, MCP servers and browser tools** with every harness but Claude Code (its Playwright plugin's browser). Each is loaded the way that harness loads it in your own terminal, but no run has used one.
- **A slash command run** in Codex, Pi or Muse Code. Their own menus open in a Lead's terminal and close with Esc; on Claude Code, `/model` was typed and taken.
- **Nothing brought twice.** The two-task run showed each task back on its own conversation after a restart, with the board's messages the same byte for byte. The scenario now also writes an answer while the project is paused, so it crosses the restart unread, and counts each task's brief, question, answer and result on the board: one of each. That is what is measured. `cf4 inbox` marks a message read in the store, so only the board's pointer line could repeat, and pointers are not counted.
- **Claude Code, proven end to end** ([run](TEAM/claude-end-to-end.md)): two tasks at once, a restart mid-task with an answer crossing it unread, each back in its own conversation, nothing brought twice as above, and your own Playwright plugin used by a team member. The same two-task scenario, without the browser, passed on Pi, Codex and Muse Code too ([Pi](TEAM/runs/two-tasks-pi/), [Codex](TEAM/runs/two-tasks-codex/), [Muse Code](TEAM/runs/two-tasks-muse/)), every settings file keeping its time.
