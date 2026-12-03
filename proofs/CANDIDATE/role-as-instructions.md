# Each role's text in the harness's own instructions (CAND-27, 2026-12-03)

You asked: "each role gets a system prompt change? like in cf3?"

## Where it stands

| Harness | How the team member's role reaches it | Since |
|---|---|---|
| Claude Code | `--append-system-prompt <the role text>` | before |
| Pi | `--append-system-prompt <launch folder>/role.md` | before |
| Codex | the instructions of the board's tool server | before |
| **agy** | **an always-on rule, in a folder of the launch's own, which agy is handed as one more workspace folder (`--add-dir`)** | **now** |
| Devin | read with its first `cf4 inbox` | unchanged: needs your decision |
| Muse Code | read with its first `cf4 inbox` | unchanged: needs your decision |

ConsensFlow 3 gave all six their role as standing instructions.

## agy

**The probe** (agy, in a scratch folder; its settings file kept its time):
- **With the rule:** a folder of the run's own held `.agents/rules/consensflow-lead.md`, an always-on rule holding a code word. Handed that folder with `--add-dir` and asked for the code word without tools, agy answered **ZEBRA-41**, the word only the rule held.
- **Without it:** the same question without that folder got **NONE**.

**What the launch does now:**
- **The rule:** it writes the role text as `<launch folder>/role/.agents/rules/consensflow-role.md`, with the front matter `trigger: always_on`.
- **The folders:** it hands agy `--add-dir <the project's folder> --add-dir <launch folder>/role`. Your project is handed first, so it stays the terminal's own folder; ConsensFlow 3 learned this the hard way (T-2495).
- **Trust:** both folders are trusted for this launch alone, through `--settings`.
- **The first inbox:** the launch says agy has its role, so the first inbox no longer repeats it.
- **Untouched:** your project and agy's own folder (`~/.gemini`).

**A bug it found on the way.** The host wrote a launch's files without making the folders they are in. Every harness's launch files had sat at the top of the launch folder until then; agy's rule is three folders down.
- The first live run stopped at step 1: lead1 never started.
- **Fixed:** the host now makes a launch file's folders first.
- **The test:** the contract tests' stand-in now keeps its program in a folder of the launch folder's. It failed before the fix and passes now, so every contract test covers the case.

**Live, in the app** ([record](runs/agy-role-rule/)): `scripts/app-run.sh agy`, built from the working tree on `d9f9e74` with this change (committed with this proof), passed ✅ **12 of 12**.
- The Lead was on `gemini-4-hydrogen-high`.
- After two restarts it remembered: "You chose hi, and the defect you sent back was that hello.txt held hi! (with an exclamation mark) instead of hi."
- The Switch from its card took the hand-over.
- Its rule was in its launch folder (4,202 bytes).
- The settings files of the harnesses kept their times. The only exception was `~/.claude.json`, which this Claude Code session writes too.

## Devin and Muse Code: why they need your decision

Each has only a way that **replaces your own settings for the run**. So the board would have to read yours each time it starts one, and pass them along with the role, never writing them. ConsensFlow 3 did that.

**Muse Code** (1.4.25, probed with its echo model and a scratch settings folder; nothing of yours was read or used):
- **The way in:** a hook per run (`-c hooks={"SessionStart": …}`) reaches the session as a developer message (`hook:session_start:session:0`). That is standing instructions.
- **The catch:** it replaces the hooks in your settings for that run. With a hook in the settings and one given per run, only the one given per run ran.
- **What the board would do:** read the `hooks` of your `~/.config/muse/settings.json` at each start, and pass them first with the board's after them.
- **Other routes:** `--agents` defines a helper agent, not the main one's instructions. `-c` refuses `system_prompt`, `instructions`, `developer_instructions` and `rules`.

**Devin** (3000.16.11):
- **The way in:** `--config <file>` replaces your `config.json` for the run.
- **What the board would do:** read your `~/.config/devin/config.json` at each start, and write a copy for the launch with a session-start hook added.
- **Other routes:** Devin's rules are read only from the folder it starts in (`devin rules paths`: `.windsurf/rules`), which is your project. It takes no extra instructions any other way.

**Without them, the role is still read with the first inbox,** as today. A new terminal gets it again. A long conversation that the harness summarises to save space may lose it.
