# CF4-13 — Delivering a message to a running harness, without pasting

**A message reaches all six harnesses as one typed line sent after the harness reports idle. Two of the six also take it through a door of their own that leaves a half-typed draft untouched: Pi (a one-launch extension) and Codex (`codex queue`). Muse's own door refuses a sender from outside, and Claude's is a hidden internal channel that was not driven. A setting placed on the pane reaches the command the agent runs on five harnesses; on Codex, on this machine, it reaches it only through Codex's own per-launch option.**

Run on 2026-11-27 on macOS 27.0.1, git 2.56.1, through the real pane layer (`cf-panes`) with the probe in `probe/`. Every key was sent only after the harness had reported idle since launch. Each real turn was one small instruction: run a script that writes what it sees to a file.

Tags: **[live]** seen in a pane in these runs; **[help]** the harness's own `--help`; **[binary]** text in the installed binary; **[inf]** my inference.

## What the owner must decide

1. **Door or typed line, per harness.** Pi and Codex have a working door. Muse and Claude have none usable from outside today. Devin and `agy` have none at all.
2. **The rule for typing into a pane.** A typed line lands on top of a half-typed draft (shown on Devin). The host passes every key the person types, so it can know that unsent input sits in a pane and hold the line back.
3. **Codex's startup update check.** Started without a prompt while a newer Codex exists, Codex shows a chooser whose default is "Update now" and reports no status while it waits (seen on 0.171.0 earlier the same day). `check_for_update_on_startup=false` skips it for one launch.
4. **Which harness goes first in CF4-14.** Pi has the cleanest door and status; Codex has a door that needs the thread id first.

## One row per harness

| Harness (version) | Own door | Typed line after idle | Half-typed draft | Pane setting reaches the agent's command | Fresh folder trusted for one launch |
|---|---|---|---|---|---|
| **Claude Code 2.1.332** | Hidden `--messaging-socket-path` (cross-session channel with a token) [binary]; not driven | Works [live] | Not tested | Yes [live] | No flag found [help]; tested in an already trusted folder |
| **Codex 0.172.0** | `codex queue --thread <id> --message <text>`: delivered about 7 s after queueing [live] | Works [live] | Kept by the door [live] | No with this machine's config (`inherit = "core"`); yes through `-c shell_environment_policy.set.<NAME>=…` [live] | `-c 'projects={"<path>"={trust_level="trusted"}}'` [live] |
| **Pi 1.6.0** | `--extension` calling `pi.sendUserMessage` [live] | Not needed | Kept by the door [live] | Yes [live] | No prompt appeared in a fresh folder [live] |
| **Devin 3000.15.14** | None | Works [live] | Typed line lands on top of it [live, nothing submitted] | Yes [live] | `--respect-workspace-trust false` [help, live] |
| **Muse Code 1.4.25** | `muse session-message send`: refused, `error_code: sender_unverified` [live] | Works [live] | Not tested | Yes [live] | `--trust-workspace` ("does not save trust") [help, live] |
| **`agy` 1.5.18** | None | Works [live] | Not tested | Yes [live] | `--settings '{"trustedWorkspaces":["<path>"]}'` ("never saved") [help, live] |

## What each run showed

**Codex 0.172.0** (bare TUI with `--no-daemon`, `approval_policy="never"`, `-s workspace-write`, low effort).
- Startup status is `Idle`, then `Working` for about a second, then `Idle` again [live]. A line typed at the first `Idle` was still taken.
- Typed line: `Working` → the script ran → `Done` [live].
- The script saw none of the pane's variables, not even a plain one. This machine's `~/.codex/config.toml` sets `[shell_environment_policy] inherit = "core"` [live]. The binary also names `*KEY*` and `*TOKEN*` as default excludes [binary], so a variable named `GIT_CONFIG_KEY_0` would be dropped under the default policy as well [inf].
- With `-c shell_environment_policy.set.GIT_CONFIG_GLOBAL="<file>"` the script saw the variable and `git config --get core.excludesFile` answered the copy's ignore file [live].
- Door: the first turn wrote `$CODEX_THREAD_ID` to a file. With "my half typed message" in the prompt, `codex queue --thread <id> --message …` printed "Queued message … for thread …"; 7 s later the pane went `Working`, ran the command, and reported `Done`. The draft was still in the prompt [live]. No `--resume` was passed, so the shared background server was not asked to do anything.

**Devin 3000.15.14** (`--permission-mode dangerous --respect-workspace-trust false`).
- `Idle` at 0.2 s; typed line: `Working("Thinking")` → script ran → `Working("Typing")` → `Done("Devin finished")` [live].
- The script saw the pane's variables; git answered the copy's ignore file [live].
- Draft: after "my half typed message", the pointer line typed on top gave `my half typed messageRead your board inbox with cf4 inbox.` in the prompt. Nothing was submitted [live].
- Devin's own screen read "Pro · 0% remaining (resets in 1d 17h)"; the turn ran.

**`agy` 1.5.18** (`--dangerously-skip-permissions`).
- Fresh folder, no setting: `Blocked(Auth, "Sign in required")` for a moment, then `Blocked(Permission, "Trust this folder?")` and a chooser [live]. No key was sent.
- With `--settings '{"trustedWorkspaces":["<path>"]}'`: the same momentary `Blocked(Auth)`, then `Idle` 35 ms later, no chooser [live]. `--settings` rejects names it does not know (`security`, `folderTrust`, `trustedFolders`, `workspaceTrust`) [live].
- Typed line: `Working` → script ran → `Done("DONE")`; the script saw the pane's variables [live].

**Pi 1.6.0** (`--no-session -e probe/pi-door.mjs`, `PI_PROGRAM_STATUS=1`).
- With "my half typed message" in the prompt, a message written to a file was handed in by the extension: `Working` → script ran → `Done`; the draft was still in the prompt afterwards [live]. The person's own extensions stayed loaded [live].
- The script saw the pane's variables [live].
- The turn ran on the person's default Pi model, Claude Opus on the subscription.

**Muse Code 1.4.25**.
- Fresh folder, no flag: a "Do you trust this workspace?" chooser and no status report at all [live]. No key was sent.
- With `--trust-workspace`: `Idle` at 1 s [live].
- Door (echo provider, no model): `muse sessions --json` listed the session; `muse session-message send --target <id>` answered `"status":"unavailable"`, `"error_code":"sender_unverified"` [live].
- Typed line (real provider, `--approval-mode never`): `Working` → script ran → `Done`; the script saw the pane's variables [live].

**Claude Code 2.1.332** (`--model haiku`, the person's own permission mode, one command pre-approved with `--allowedTools`; started in this repository's folder, which was already trusted).
- `Idle` at 0.5 s; typed line: `Working` → script ran → `Done`; the script saw the pane's variables [live].
- The probe itself was started from inside a Claude Code session, so the pane inherited `CLAUDE_CODE_CHILD_SESSION` and showed "Transcript saving is off — inherited CLAUDE_CODE_CHILD_SESSION marker" [live]. A host started from a clean environment would not hand that marker down [inf].
- `--messaging-socket-path` is not in `--help`. The binary describes it as "Cross-session messaging server path: a Unix domain socket on Mac/Linux, a \\.\pipe\ name on Windows" and names `CLAUDE_CODE_MESSAGING_SOCKET` and `CLAUDE_CODE_MESSAGING_TOKEN` [binary]. Its protocol is not published; it was not driven.

## What follows for the code

- **The copy's git setting should be one variable, `GIT_CONFIG_GLOBAL`,** naming a per-copy config file that includes the person's own global config and sets `core.excludesFile`. The three-variable form (`GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0`, `GIT_CONFIG_VALUE_0`) has a name Codex's default policy drops [inf from binary]. Every run above used `GIT_CONFIG_GLOBAL`.
- **Each adapter says how the setting reaches the agent's command:** the pane's environment for five; Codex's `shell_environment_policy.set` for Codex.
- **Idle is not always the first status.** Codex reports `Idle`, `Working`, `Idle` at startup; `agy` reports `Blocked(Auth)` for a moment before `Idle`.
- **Three startup screens report no status:** Codex's update chooser and Codex's folder-trust screen (0.171.0, earlier the same day), and Muse's workspace-trust screen. A pane that has never reported idle is never typed into.

## Not tested

- Windows. Codex through the shared background server or the ConsensFlow 3 broker. `codex queue --resume`.
- A draft on Claude, Muse and `agy` (the typed line is the same mechanism as on Devin [inf]).
- Whether Muse accepts a sender that is itself a Muse session, or a hook of the target session.
- Claude in a fresh folder: its trust prompt is announced as `Blocked(Permission)` (seen 2026-11-26), and answering it saves into the person's config.
- Additive MCP and hooks on any harness; these runs added none.

## Cost

Nine real turns on the owner's logins: Codex 4 (low effort), Devin 1, `agy` 1, Pi 1 (Claude Opus on the subscription), Muse 1, Claude 1 (Haiku). The other runs sent no prompt. Two more turns followed when the reworked live probes (`crates/cf-panes/tests/v0_02_live_probes.rs`) were run for Codex and `agy`; both passed. No trust decision was saved, no key was sent to a pane that had not reported idle, and no process was left running.

## Files

- `probe/`: the probe (`src/main.rs`, `Cargo.toml`), the screen renderer (`render.py`), the Pi extension (`pi-door.mjs`) and the Muse sender (`muse-send.sh`).
- `screens/`: the last screen of each run, as text.
