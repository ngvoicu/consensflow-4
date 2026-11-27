# Phase 0 Live Spike Evidence (`V0-02`, `V0-03`, `V0-04`) — 2026-11-26

Executed on macOS Apple Silicon (`rustc 1.99.1`, `cargo 1.99.1`) inside `/Users/gabrielvoicu/Projects/ngvoicu/consensflow-4`. Zero user harness configs were modified; zero files in `/Users/gabrielvoicu/Projects/ngvoicu/consensflow` (3.0.7) were touched.

## 1. `V0-04` — Decoupled Rust `cf-host` Reconnect & Desktop Lease IPC: **PASS (macOS)**

Implemented as real workspace crates (`cf-proto` + `ts-rs`, `cf-panes`, `cf-host`) with strict workspace lints (`unwrap_used`, `expect_used`, `print_stdout`, `print_stderr`, `await_holding_lock` denied):
- **22/22 unit + integration tests PASS**, **`cargo clippy --all-targets -- -D warnings` = 0 warnings**.
- **`ts-rs 12.0.1`** exported 10 TypeScript binding files cleanly to `apps/ui/src/bindings/`.
- **`v0_04_decoupled_host_survives_client_disconnect_and_reattaches_under_200ms`**: Client A spawned a live PTY over Unix socket `0600` → Client A dropped completely → child continued printing while detached (`LINE_WHILE_DETACHED`) → fresh Client B reattached in **<200ms** with full scrollback replay and bidirectional live stdin/stdout.
- **`desktop_lease_queues_and_broadcasts_over_ipc`**: Single-owner `DesktopLeaseManager` granted Client A, queued Client B FIFO, broadcast live snapshot updates, and promoted Client B immediately on release (plus unit-tested `force_stop` revocation).
- **Remaining for `V0-04`:** Windows Named Pipe + ConPTY `ESC[6n]` validation on a Windows machine.

## 2. `V0-02` — Live OSC 7501 Across All 6 Installed Harnesses: **6/6 PASS (macOS)**

Tested live through `cf-panes::PaneHandle` (answering `ESC]7501;?` before DA1 `CSI c` + answering detached `ESC[6n]` / `OSC 10/11`):

| Harness (live tested) | Probe Handshake | Observed Live OSC 7501 Transitions | Key Implementation Note Caught Live |
|---|---|---|---|
| **Claude Code `2.1.332`** | `7501=1, da1=1` | Untrusted dir: `Blocked(Permission, "trust this folder")` at +304ms. Trusted workspace: `Working` (+1410ms) → `Done` (+3699ms), `app="claude-code"` | `--no-session-persistence` is `--print`-only; scrub `ANTHROPIC_API_KEY` with `env_remove` (never empty string `""`). |
| **Codex `0.171.0`** | Unconditional TTY emission | `Idle` → `Working`, `app="codex"` | **Critical catch:** Codex `0.171.0` enables `features.tui_workspace = true` by default (opening "Agent Command Center" modal on startup); pass `--no-alt-screen` or `-c features.tui_workspace=false` (and/or use `cf-codex-session` broker). Also canonicalize macOS `/var` → `/private/var` in `-c projects."<path>".trust_level="trusted"`. |
| **Pi `1.6.0`** | `PI_PROGRAM_STATUS=1` | `Idle` (+607ms) → `Working` (+701ms) → `Done` (+2865ms), `app="pi"` | Cleanest startup and full turn lifecycle under 3s. |
| **Devin `3000.15.14`** | Unconditional TTY emission | `Idle` (+125ms) → `Working("Thinking")` (+998ms) → `Working("Typing")` (+3540ms) → `Done("Devin finished")` (+3629ms), `app="devin"` | Streams granular phase messages in `msg=` without probing! |
| **Muse Code `1.4.25`** (`--provider echo`) | `7501=1, da1=1, dsr=1` | `Idle` (+1280ms) → `Working` (+1301ms) → `Done` (+4756ms), `app="muse"` | Requires probe-before-DA1 + `ESC[6n]` reply when detached. |
| **`agy` `1.5.16`** | `7501=1, da1=1` | `Blocked(Auth, "Sign in required")` → `Blocked(Permission, "Trust this folder?")` → answered via OSC 7501 (zero screen-scraping!) → `Idle` → `Working` → `Done("OK")`, `app="antigravity"` | **Zero screen-scraping needed even for `agy`'s startup trust dialog**—it announces itself as `OSC 7501 Blocked(Permission, "Trust this folder?")`! |

- **Remaining for `V0-02`:** Live additive MCP merge check for Muse `-c mcpServers=`, `agy` worktree `.mcp.json`, and native delivery doors (`claude --messaging-socket-path`, `codex queue`, `muse session-message send`).

## 3. `V0-03` — Managed `agent-browser` + `agent-desktop` Live Verification: **PASS (macOS)**

Installed vetted releases (`agent-browser@0.43.0` from 2026-11-12 + `agent-desktop@1.3.1` from 2026-11-13) into an isolated scratch `/tmp` folder:
- **`agent-browser 0.43.0`:** Ran **two parallel isolated sessions (`cf-T-1` on `/alpha`, `cf-T-2` on `/beta`) simultaneously** against a local HTTP server:
  - `cf-T-1` snapshot: `- heading "Hello /alpha" [level=1, ref=e1]` / `- button "Click /alpha" [ref=e2]` (~20 tokens, rc=0, clean close).
  - `cf-T-2` snapshot: `- heading "Hello /beta" [level=1, ref=e1]` / `- button "Click /beta" [ref=e2]` (~20 tokens, rc=0, clean close).
  - Confirmed `agent-browser mcp [--tools <profiles>]` built into the same native binary.
- **`agent-desktop 1.3.1`:** Ran `list-windows` cleanly on macOS (`rc=0`, structured JSON envelope `{"version":"2.6","ok":true,...}`, zero Screen Recording prompt).
- **Remaining for `V0-03`:** Windows UIA check for `agent-desktop` and optional `chrome-devtools-mcp --slim` / `@playwright/cli` toggle check.
