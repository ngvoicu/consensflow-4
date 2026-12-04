# Each role's text in the harness's own instructions (CAND-27, 2026-12-03)

You asked: "each role gets a system prompt change? like in cf3?"

## Where it stands

| Harness | How the team member's role reaches it | Since |
|---|---|---|
| Claude Code | `--append-system-prompt <the role text>` | before |
| Pi | `--append-system-prompt <launch folder>/role.md` | before |
| Codex | the instructions of the board's tool server | before |
| **agy** | **an always-on rule, in a folder of the launch's own, which agy is handed as one more workspace folder (`--add-dir`)** | **now** |
| **Devin** | **a session-start hook in the launch's own copy of your config (`--config`)** | **now** |
| **Muse Code** | **a session-start hook of the run (`-c hooks=`), put before your own** | **now** |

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

## Devin and Muse Code (your "1 yes")

Each takes a hook for one run only in a way that **replaces your own settings for that run**. So the board reads yours at each launch and passes them along with its hook, never writing them, as ConsensFlow 3 did.

**The hook** is `cf4 session-role <launch folder>/role.md`, a command of `cf4`'s own like `turn-said`:
- **What it prints:** the role, in the answer Claude Code's hooks give (`hookSpecificOutput.additionalContext`). Both harnesses read that answer.
- **When:** only as a session of the terminal's own starts, comes back, is cleared or compacted.
- **When not:** a helper agent's session (`agent_id` or `parent_session_id`), any other event, or no role.
- **Never an error:** it asks no host and needs no pass.

| | Devin | Muse Code |
|---|---|---|
| **The way in** | `--config <launch folder>/devin-config.json`, which replaces your `config.json` for the run | `-c hooks=<json>`, which replaces the hooks of your `settings.json` for the run |
| **What the board reads at each launch** | your `~/.config/devin/config.json`, read as Devin reads it, comments and all | your `~/.config/muse/settings.json`'s `hooks` |
| **Where the board's hook goes** | after your own SessionStart hooks | **before** your own: Muse numbers the blocks of the hooks that printed, in order, so the role always keeps block 0 and is written over in place when the conversation is taken up again |
| **Your file** | read, never written; the launch's copy is in the launch folder, yours alone (0600) | read, never written; the hooks ride in the run's command line, as ConsensFlow 3's did |
| **Probes** | **neutral copy:** a byte copy of your config at another path gave byte-identical MCP-server, skills, rules and plugins listings. **Live:** given a copy of your config plus the hook and asked for a word only the role held, Devin answered **FOXTROT-6** | **order:** a silent hook before the board's left the board's block 0. **Live:** with the echo model and scratch settings, the session's developer block 0 held the role text exactly |

**What makes the board fall back** to the role in the first inbox, as before. In each case it replaces none of your settings:
- your file can't be read, or isn't what the harness reads (not JSON, `hooks` not an object, SessionStart not a list);
- for Muse Code, a role past 16,000 bytes. Muse refuses a hook's output past 16,384. The longest role, with every role on the team, is 6,812 bytes, and a test holds every role to the limit;
- on Windows. Muse Code runs a hook's command through cmd.exe with no word quoted (ConsensFlow 3), and how Devin runs one there is not yet known. Neither ran on Windows here.

**Also changed:**
- **The member's own arguments:** a member's own `--config` (Devin) or `-c hooks=` (Muse Code) is dropped, as it would replace the board's.
- **Launch folders:** every launch folder is now its owner's alone, 0700, and every launch file 0600. Your board folder is readable by other accounts on this Mac, and a launch folder may now hold a copy of your Devin config.

**Tests:**
- **Unit tests:** the hook's answer and when it says nothing; the hook's command; your hooks kept, with the board's first or last; Devin's config read with its comments; each harness's launch; the fallbacks; every role's size.
- **Contract tests:** the `cf4 session-role` command itself; the host handing a launch the person's settings file it read, and leaving it unwritten; a launch's folders and files being private.

**Live, in the app:**
- **Muse Code** ([record](runs/muse-role-hook/)): `scripts/app-run.sh muse` passed ✅ **12 of 12** (`muse-wonder-1.0` at `high`, switched to `minimal`). After two restarts `lead1` remembered: `You chose "hi"; the defect was hello.txt held "hi!" instead of exactly "hi".` Its role file was in its launch folder (`4,109` bytes, `0600`). Every harness settings file kept its time.
- **Bug found on the first Devin live run** (`/private/tmp/cf4-app-run.99iGpN`): `lead1` (`adaptive`, routed to `gpt-6-1-sol-low`) finished T-1 (`cf4 task accept T-2 && cf4 task finish …`), then the model returned an empty final reply (`cause: "empty_response"`, `"The model ended its turn without a response. Send a message to continue."`). Devin emits `OSC 7501 state=error` and stays in `error` at its live prompt until the next message is sent (verified live on Devin 3000.16.11: silent for 3 s after `state=error`, then immediately entered `state=working` when `"Read your board inbox with cf4 inbox.\r"` was typed). ConsensFlow held every subsequent delivery under `Hold::Errored` and left `in_turn` / `turns_under_way` open, so when T-1 reopened 4.5 s later (`m-6`), `lead1` was never told.
  - **Fixed, test first** (`crates/cf-engine/src/telling.rs`, `crates/cf-host/src/board.rs`, `crates/cf4/tests/contract.rs`): once a harness error stands past `ERROR_STANDS` (and no backup move happened), the host ends the turn (`turns_under_way` cleared, conversation copied) and marks `Telling::error_stood`; new messages (reopened tasks, leader messages) are then delivered while automatic retries of the message whose turn just errored remain held under `Hold::Errored`, and provider quota/credit refusals stay held until whoever leads the member writes to it.
  - **Also fixed on the way** (`crates/cf-process/src/tree.rs`): `tree_of` / `under` matched every process on `root`'s controlling TTY even when `root` did not lead its own session (`Program::converse` for model listing), which killed sibling processes on the caller's TTY when run from a real terminal. Only a root leading its own session (`root.session == root.pid`, a pane PTY) on a terminal other than the host's own now claims that terminal.
- **Devin** ([record](runs/devin-role-hook/)): `scripts/app-run.sh devin` passed ✅ **12 of 12** (`adaptive`, switched to `swe-2-1`, 2 m 22 s). The `SessionStart` hook injected the role on `lead1` and both worker launches (`devin-config.json` and `role.md` written `0600` in a `0700` launch folder); the first inbox did not repeat it. After two restarts `lead1` remembered: `You chose the word "hi"; the defect was that the file held "hi!" instead of exactly "hi".` Every harness settings file kept its time.
