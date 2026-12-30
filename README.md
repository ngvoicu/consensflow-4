# ConsensFlow 4

Orchestrate a team of AI coding agents inside their real terminals. ConsensFlow 4 coordinates **Claude Code**, **Codex**, **Pi**, **Devin**, **Muse Code**, **Antigravity (`agy`)**, and **Grok Build** through a **Chief** and a local SQLite task board — running each CLI's unmodified interactive TUI inside a decoupled Rust PTY daemon (`cf-host` + `cf4`) with a React/Tauri desktop app (`cf-desktop`), instead of wrapping harnesses behind an ACP or chat interface.

**Website & installs:** [consensflow.ngvoicu.dev](https://consensflow.ngvoicu.dev)

## Key Characteristics

- **Real interactive terminals, no screen-scraping:** Each harness binary runs unmodified on your own account so its native TUI, slash commands, hooks, settings, plugins, extensions, skills, connectors, and MCP servers remain intact in every role — including any browser use or computer use you have enabled in that harness (ConsensFlow also includes its own managed browser and computer use, which you can turn on for each host). Turn lifecycle uses out-of-band **OSC 7501** rev 0.4 signaling (Muse Code on Windows also tails `session.jsonl` until native Windows OSC 7501 arrives; Devin receives `CHISEL_PURE_ACP_WIRE_LOG` inside its ephemeral launch folder, which the board reads to recover the session ID of a terminal stopped during its first turn and to answer Devin's `add_workspace_directory` folder prompt — failing closed, typing nothing, when the prompt is not the expected one).
- **Zero writes to user harness configs:** ConsensFlow injects per-launch board access additively — ephemeral `cf-board` MCP wiring for **Claude Code**, **Codex**, **Pi**, and **Muse Code**, and the `cf4` CLI for **Antigravity (`agy`)**, **Devin**, and **Grok Build** — without writing to your settings in `~/.claude`, `~/.codex`, `~/.pi`, `~/.gemini`, `~/.config/devin`, `~/.config/muse`, or `~/.grok`, and without reading or copying credentials, with one exception. Devin takes a hook for one launch only from a config that replaces yours, so it runs on a private copy of your `config.json`: all of it but MCP servers, so a secret you keep there is copied too. The copy is in its launch folder, readable by your account alone, and deleted as the terminal closes.
- **One folder, no git worktrees:** Every team member works directly in the project directory, which need not be a Git repository. ConsensFlow itself runs zero git commands and never creates or forces worktrees; coordinators order overlapping edits with task dependencies (`needs`) while read-only verification roles inspect the live integrated workspace in place. The agents (Chief, team members) may still use git as a task calls for, creating a worktree only when explicitly asked. Several independent projects can share one folder, each with its own team, board, tasks, and history while sharing the folder's files and Git state (Git stays optional).
- **Decoupled Rust host daemon (`cf-host` + `cf4`):** Owns the SQLite board, PTY sessions, revocable per-run task grants, single per-pane ordered input gate, and crash recovery. Closing, crashing, or restarting the desktop UI — as well as protocol-compatible desktop UI updates by default (unless you opt to restart the host) — kills zero running agent terminals; protocol-breaking host daemon upgrades (such as `22 -> 23`) restart `cf-host` and resume configured conversations on a best-effort basis.
- **Zero-port SSH Remote Machines:** The desktop UI connects locally over a Unix domain socket (macOS) or Windows named pipe, or to any remote macOS, Linux, or Windows `cf-host` over a single persistent `ssh -T` stream (`cf4 relay`) with no inbound TCP ports.
- **Project Specs, Project Memory & History built in:** Stores structured project specs (objectives, milestones, acceptance criteria, linked tasks/memory, offline Mermaid diagrams, portable Markdown export) and reusable project memory directly in the host's SQLite store, alongside a unified cross-harness History viewer.
- **Separate local data folder:** Stores all state under `~/.consensflow4/` (`%USERPROFILE%\.consensflow4\` on Windows) and never modifies ConsensFlow 3's `~/.consensflow/`.

## Workspace & Team Model

From left to right, the resizable, collapsible workspace contains:
**Projects sidebar** | **Counsel (`0–10`, hidden when `0`)** | **Chief** | **Board** | **Terminals (opens on demand)**

| Role | Count | Tiered | Responsibilities |
|---|---|---|---|
| **Chief** | 1 | No | Coordinates delivery, works directly and delegates tasks. |
| **Counsel** | 0–10 | No | Advises you privately. Messages to the Chief wait for your approval. |
| **Worker, Frontend, Architect / Advisor, Reviewer, Tester, Image designer, Video designer** | Up to 5 new members per role and tier | Yes | Each runs a task in its own terminal. Architect / Advisor research and advice are read-only by default. Design work can include documents, schemas, contracts and module skeletons. Image designer generates and iterates on images and visual assets. It runs on Codex, Muse Code, Antigravity or Grok Build, which generate images natively. Video designer generates video clips. It runs on Muse Code or Grok Build, which generate video natively. Both have the same model, effort and tier controls. |

### Routing and recovery

The Chief chooses a role and tier. The board assigns the first available member, regardless of harness. Busy groups queue work in order. When a requested tier is missing, the board chooses the nearest configured non-critical tier, using Critical only as a last resort.

**Automatic quota recovery** is on by default in Project settings. If every member of a tier is blocked by a usage or credit limit, unstarted work can move to the nearest available tier within the same role (using Critical only as a last resort). The board remembers the requested tier while work waits. A newly hired eligible member can take waiting work immediately.

**Grok Build can bill past your plan.** With pay as you go set to unlimited (`payAsYouGo.mode = "unlimited"` in `grok usage --json`), Grok can go on past the plan's quota and bill you for it. ConsensFlow does not cap that: set a limit in your Grok account, or turn pay as you go off, before you leave a team running.

A confirmed limit blocks that member across restarts. When a provider reports a reliable future usage reset, the host schedules one retry for the affected member. Turning off automatic recovery cancels pending automatic retries and stops automatic transfers. Your own schedules stay in place.

Only an unread initial assignment can move automatically after a confirmed stop. Started tasks and conversation continuations stay with their member. Open **Blocked** to find affected work. To move a held task manually, choose **Reassign** and select a destination in the task drawer. The board preserves the task ID, dependencies, progress and questions. Blind reviews keep their isolation. For the Chief or a Counsel, use **Switch harness** and retry on the same seat to keep its standing session history together.

**Schema 48 (alpha.43+):** Schema `48` removes the Lead role, unifies Image designer tiers, and drops legacy alpha database migrations. Starting in alpha.44 (schema `47`) and alpha.47 (schema `46`), a schema `46` or `47` board is upgraded in place on first start: a full copy is saved first as `~/.consensflow4/board.sqlite3.pre-48-<ms>`, backup seats from schema `46` become departed historical members (cancelling unfinished work held by backups and their unfinished descendants, while active members' unresolved refusals convert into `member_blocks`), and every Lead is deleted together with its conversations and every message to, from or about it (surviving worker tasks whose Lead dispatch or pending question was removed are repaired so they stay actionable). Projects, other members, tasks, specs and memory are kept; tasks a Lead gave read as given by you, and work a Lead still held returns to the backlog unassigned. Older alpha databases (schema below `46`) are still refused untouched. Your project folders and files remain untouched.

Use **Try again** for a single attempt or **Schedule retry** for one attempt at a reported reset or a time you choose. You can change or cancel the schedule. **Retry all** covers eligible interrupted work in the project. Switching configurations alone leaves the warning in place until the host confirms recovery. For a blocked task-taking member with no work to retry, **Verify access** is available on supported configurations. It sends one short, isolated request that may consume quota. Only the owner can start this check.

## Requirements & Downloads

- **Desktop app:** `macOS 11.0+` (Apple Silicon or Intel) or `Windows 10 build 19041+` / Windows 11 (`x64`), plus at least one supported harness CLI installed and signed in.
- **Headless remote host:** macOS (`arm64` / `x64`), Linux static musl (`x64` / `arm64`), or Windows (`x64`).

Install scripts are available at **[consensflow.ngvoicu.dev](https://consensflow.ngvoicu.dev)**, and pre-release builds are published on **[GitHub Releases](https://github.com/ngvoicu/consensflow-4/releases)**:

- **macOS (Developer ID signed & Apple notarized):**
  - `ConsensFlow4-<version>-macos-arm64.dmg`, `ConsensFlow4-<version>-macos-x64.dmg`
  - `ConsensFlow4-<version>-macos-arm64.app.tar.gz`, `ConsensFlow4-<version>-macos-x64.app.tar.gz` *(signed in-app updater archives)*
- **Windows x64:**
  - **Microsoft Store** *(certified live, product ID `9PN2QM9955QW` — Microsoft-signed MSIX with Store-managed updates)*
  - `ConsensFlow4-<version>-x64-setup.exe` *(per-user NSIS installer with signed in-app update checks)*
  - `ConsensFlow4-<version>-x64-portable.exe` *(single-file self-extracting portable launcher)*
  - `ConsensFlow4-<version>-x64-portable.zip` *(unpacked portable folder)*
  - `ConsensFlow4-<version>-x64.msix` *(outer-unsigned build intended only for Microsoft Partner Center upload, where Microsoft re-signs it for the Microsoft Store — not for direct install)*
- **Standalone headless host archives** *(Ed25519 signed; auto-installed over SSH by Remote Machines)*:
  - `consensflow4-host-darwin-arm64.tar.gz`, `consensflow4-host-darwin-x64.tar.gz` *(Developer ID signed binaries)*
  - `consensflow4-host-linux-x64.tar.gz`, `consensflow4-host-linux-arm64.tar.gz` *(static musl)*
  - `consensflow4-host-windows-x64.zip` *(bundles SHA-256-verified ConPTY `1.25.260930003`)*

## Before You Start (Permissions & Security)

To keep unattended background panes from stalling on hidden confirmation prompts, ConsensFlow launches harnesses in act-without-asking / trusted-workspace mode under your OS user, inheriting each harness's own tools, skills, and MCP servers. Use version control on your projects, and run untrusted repositories on an isolated host or VM over SSH Remote Machines.

- [Privacy Policy](docs/PRIVACY.md) — zero app telemetry, local-first storage, and user-directed network activity.
- [Code Signing Policy](docs/CODE_SIGNING_POLICY.md) — build provenance, Ed25519 release-manifest keys, macOS Developer ID notarization, and Microsoft Store (`9PN2QM9955QW`) distribution.

Direct GitHub Windows `.exe` downloads (including `consensflow4-host-windows-x64.zip` inner executables) are not Authenticode-signed; verify downloads against `SHA256SUMS.txt` attached to each release, or install from the Microsoft Store (`9PN2QM9955QW`) for Microsoft-signed packages and automatic Store updates.

## Optional Companion Tools for Pi (MIT, same author)

None of these are required — every harness works directly with its own login or API key, and ConsensFlow 4 never proxies model traffic. If you run **Pi**, these optional open-source tools fit beside it:

- **[pi-cache-keeper](https://pi-cache-keeper.providers.dev)** *(standalone Pi extension)* — keeps prompt caches paying off: cache warming timed by `providers.dev` published lifetimes, compacting from the warm cache before expiry, compacting at a context threshold, plus optional guarded Claude Messages keeper-pinning when paired with Provimux via `pi-provimux`.
- **[Provimux](https://provimux.providers.dev)** + **[pi-provimux](https://github.com/ngvoicu/pi-provimux)** — self-hosted AI gateway built on CLIProxyAPI (*"One key for every AI account"*): one local OpenAI-compatible endpoint for your AI API keys, with routing, fallbacks, session affinity, virtual models, web console, and which account answered. Provimux can also route supported local subscription logins; users are responsible for complying with each provider's terms.
- **[providers.dev](https://providers.dev)** — open, read-only JSON API (`/api/v2/*`) and catalog of model context windows, prices, and prompt-cache lifetimes per provider and access method.

## Building & Checking From Source

Requirements: Rust `>= 1.95`, Node `>= 22`, `pnpm`.

```sh
# Full verification gate: rustfmt, clippy (-D warnings) on workspace + desktop,
# all Rust tests, UI typecheck + Vitest, and TypeScript binding sync
sh scripts/check.sh
```

Local packaging scripts:

```sh
sh scripts/package-macos-release.sh --arch arm64
sh scripts/package-host.sh --target darwin-arm64
```

## License & Author

[MIT](LICENSE) — created and maintained by [Gabriel Voicu](https://ngvoicu.dev/).
