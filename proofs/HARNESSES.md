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
| **Codex** | ✅ ([run](TEAM/runs/milestone-codex/)) | ◐ per-launch `-c` settings over your `config.toml` | ◐ the board's server beside yours | ◐ `/` in a Lead's terminal opens its own menu (`/daybreak` `/fast` `/ide` `/keymap` `/model`, …) and Esc closes it ([run](TEAM/runs/slash-codex/)) | ◐ tracked in `browser-and-computer-use` spec | ✅ the Lead remembers after the reopen ([run](TEAM/runs/milestone-codex/)); two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-codex/)) |
| **Pi** | ✅ ([run](TEAM/runs/app-tasks-mac/)) | ◐ the board's extension is added beside yours | ◐ the board's server comes through its extension | ◐ `/` in a Lead's terminal opens its own menu (`/settings` `/model` `/tree` `/thinking`, …) and Esc closes it ([run](TEAM/runs/slash-pi/)) | ◐ tracked in `browser-and-computer-use` spec | ✅ two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-pi/)) |
| **Devin** | ✅ ([run](TEAM/runs/milestone-devin/)) | ✅ standing role via `SessionStart` hook in a private `0600` launch copy of `config.json` (whole but for `mcpServers`, deleted as the terminal closes), preserving MCP/skills/rules/plugins ([CAND-27](CANDIDATE/role-as-instructions.md#devin-and-muse-code-your-1-yes)) | ✅ yours load as usual (neutral-copy probe byte-identical); board via `cf4` ([CAND-27](CANDIDATE/role-as-instructions.md#devin-and-muse-code-your-1-yes)) | ◐ native prompt active | ◐ tracked in `browser-and-computer-use` spec | ✅ (`--resume <id>` from wire log + export); 12/12 in app across two restarts ([CAND-23](CANDIDATE/devin-conversation.md), [CAND-27](CANDIDATE/role-as-instructions.md#devin-and-muse-code-your-1-yes)) |
| **Muse Code** | ✅ ([run](TEAM/runs/milestone-muse/)) | ✅ standing role via per-run `-c hooks=` prepended before your hooks, nothing saved; 12/12 in app ([CAND-27](CANDIDATE/role-as-instructions.md#devin-and-muse-code-your-1-yes)) | ✅ the board's server beside yours ([CAND-15](CANDIDATE/quota.md#live-mac-2026-12-03)) | ◐ `/` in a Lead's terminal opens its own menu (`/bug` `/clear` `/compact` `/copy` `/cron`, …) and Esc closes it ([run](TEAM/runs/slash-muse/)) | ◐ tracked in `browser-and-computer-use` spec | ✅ the Lead remembers after the reopen ([run](TEAM/runs/milestone-muse/)); two tasks at once, each back on its own after a restart, nothing brought twice ([run](TEAM/runs/two-tasks-muse/)) |
| **agy** | ✅ its list read signed in ([attempt](TEAM/runs/app-agy-attempt/)) | ✅ standing role via `--add-dir` always-on rule beside your workspace; 12/12 in app ([CAND-27](CANDIDATE/role-as-instructions.md#agy)) | ◐ yours load as usual; the board reaches it by `cf4` commands | ◐ native prompt active | ◐ tracked in `browser-and-computer-use` spec | ✅ by the id agy gives its conversation: 12/12 in app across restarts and Switch ([CAND-27](CANDIDATE/role-as-instructions.md#agy)) |

## 2. What the board needs from each

| | A task gets in | The agent's own words handed over | Its model list read | `cf4 history`: what you and it said, kept by the board from its own record | Quota / credit / moved-model failover (`CAND-15`, `TEAM-34`) | Windows |
|---|---|---|---|---|---|---|
| **Claude Code** | typed line | ✅ unified transcript read (`LastReply::FromRecord`, `ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ words, tool calls (`--tools`), reasoning ([CAND-18](CANDIDATE/history-tools.md)) | ✅ record parser + cooldown + "Try again now" | ◐ CLI up to one-time folder-trust notice (`TEAM-35`; [W5 run 2](CF4-W5/runs/2-claude-through-the-host.txt)) |
| **Codex** | `codex queue` into its own thread (typed until the thread is known) | ✅ unified transcript read (`LastReply::FromRecord`, `ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ words, tool calls (`--tools`), reasoning, survives record removal ([CAND-17](CANDIDATE/memory.md), [CAND-18](CANDIDATE/history-tools.md)) | ✅ record parser (with reset time) + cooldown + "Try again now" | ◐ CLI task & file change ([W3 run 6](CF4-W3/runs/6-codex-desktop-passed.txt)) |
| **Pi** | the board's extension hands it in; nothing typed | ✅ unified transcript read (`LastReply::FromRecord`, `ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ words, tool calls (`--tools`), reasoning, survives record removal ([CAND-17](CANDIDATE/memory.md), [CAND-18](CANDIDATE/history-tools.md)) | ✅ record parser + cooldown + "Try again now" | ✅ native window, 3-lead run, AND remote Mac→Windows 12/12 + 8/8 whole-team ([CAND-20](CANDIDATE/three-leads.md), [RM-16](REMOTE/product-verification.md)) |
| **Devin** | typed line | ✅ unified transcript read (`LastReply::FromRecord`, `ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ export JSON: person, agent, reasoning, tool calls masked ([CAND-23](CANDIDATE/devin-conversation.md)) | ✅ export parser + cooldown + "Try again now" | ✗ not tried |
| **Muse Code** | typed line | ✅ unified transcript read (`LastReply::FromRecord`, `ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ adapter + 12/12 live app run ([CAND-27](CANDIDATE/runs/muse-role-hook/)) | ✅ proven live on real 429 limit ([CAND-15](CANDIDATE/quota.md#live-mac-2026-12-03)) + cooldown + "Try again now" | ✗ does not answer OSC status query on Windows |
| **agy** | typed line | ✅ OSC 7501 first line + transcript read (`ARCH-14`) | ✅ ([reads](TEAM/models-and-dont-ask.md#each-harnesss-list-read-live)) | ✅ transcript read by adapter + 12/12 live app run ([CAND-27](CANDIDATE/runs/agy-role-rule/)) | ✅ record parser + cooldown + "Try again now" | ✗ desktop sign-in |

**Working or waiting:** all six report it themselves in their terminal (OSC 7501), and the board reads only that, never the screen.

**Claude Code folder trust (`TEAM-35`):** Claude Code does not offer a CLI flag for one-time folder trust, and ConsensFlow never writes to `~/.claude` or scrapes terminal screens. When OSC 7501 reports a Claude Code `Blocked(Permission)` trust prompt, the board notifies the person once with the exact project folder and `cf4 screen` command.

**One rule for delivery, every harness:** a line is told only to a terminal that has reported idle since it started, has stayed idle for its harness's settle time, and holds none of your unsent typing. Human input and automated delivery share one per-pane ordered gate (`ARCH-04`). Otherwise it waits, and the board says why.

## 3. What is deferred or not proven yet

- **Browser and computer-use tools across all six harnesses** are tracked in the dedicated `.specs/browser-and-computer-use/` spec (paused pending tooling evaluation); only Claude Code's Playwright plugin has been exercised end to end here.
- **Executing a slash command** inside Codex, Pi, or Muse Code (their slash menus open and dismiss cleanly; `/model` was executed and persisted on Claude Code).
- **Windows runs on non-Pi harnesses:** Pi is fully proven on native Windows and over Remote Machines (12/12 + 8/8 whole-team + 3-lead); Claude Code and Codex were verified at the CLI level; Devin, Muse Code, and agy remain Mac-only for now.
- **Nothing brought twice.** The two-task run showed each task back on its own conversation after a restart, with the board's messages the same byte for byte. The scenario also writes an answer while the project is paused, so it crosses the restart unread, and counts each task's brief, question, answer and result on the board: one of each. `cf4 inbox` marks a message read in the store, so only the board's pointer line could repeat, and pointers are not counted.
- **All six harnesses proven 12/12 in the Mac app:** Claude Code ([end to end](TEAM/claude-end-to-end.md)), Pi ([two-task](TEAM/runs/two-tasks-pi/), [whole-team](TEAM/whole-team.md)), Codex ([two-task](TEAM/runs/two-tasks-codex/)), Muse Code ([two-task](TEAM/runs/two-tasks-muse/), [role-hook 12/12](CANDIDATE/runs/muse-role-hook/)), Devin ([conversation 12/12](CANDIDATE/devin-conversation.md), [role-hook 12/12](CANDIDATE/runs/devin-role-hook/)), and agy ([role-rule 12/12](CANDIDATE/runs/agy-role-rule/)). Every settings file kept its mtime across runs.
