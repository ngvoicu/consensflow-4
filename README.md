# ConsensFlow 4

Real PTY terminals for six unmodified coding-agent harnesses (**Claude Code**, **Codex**, **Pi**, **Devin**, **Muse Code**, and **agy**), backed by a decoupled Rust host daemon (`cf-host` + `cf4`), SQLite coordination board, SSH Remote Machines, and a typed React/Tauri desktop app (`cf-desktop`).

## Architecture

- **Decoupled Server (`cf-host` + `cf4`):** Standalone headless Rust daemon owning the SQLite board, PTY sessions, revocable per-run task grants, single per-pane ordered input gate, and OSC 7501 lifecycle tracking. Closing, crashing, or upgrading the desktop UI kills zero agent terminals.
- **Desktop UI (`apps/ui` + `apps/desktop`):** Typed React + TypeScript UI embedded in a thin Tauri shell (`cf-desktop`) that connects to a local `cf-host` over Unix domain socket / Windows named pipe, or to any remote macOS, Linux, or Windows `cf-host` over SSH (`cf4 relay`) with zero inbound TCP ports.
- **Six Harnesses Without Screen-Scraping:** Each harness runs unmodified on your own login in a real terminal. ConsensFlow passes per-launch trust and role flags without writing to user harness config folders (`~/.claude`, `~/.codex`, `~/.pi`, `~/.gemini`, `~/.config/devin`, `~/.config/muse`) and without reading or copying credentials.
- **Multi-Lead Coordination & Slot Grid:** Supports solo Chief, leads-only, and Chief + up to 3 leads with shared workers, nine specialized roles across four work tiers, per-task concurrent worker terminals, backup failover on quota/credit/unavailable-model refusals, and explicit atomic coordinator handover.

## Downloads (GitHub Releases)

Each tagged release (`v*`) publishes:

- **macOS (Developer ID signed & Apple notarized):**
  - `ConsensFlow4-<version>-macos-arm64.dmg`, `ConsensFlow4-<version>-macos-x64.dmg`
  - `ConsensFlow4-<version>-macos-arm64.app.tar.gz`, `ConsensFlow4-<version>-macos-x64.app.tar.gz` *(in-app updater archives)*
- **Windows x64:**
  - `ConsensFlow4-<version>-x64.msix` *(unsigned package for Microsoft Partner Center upload, where Microsoft re-signs it for the Microsoft Store)*
  - `ConsensFlow4-<version>-x64-setup.exe` *(per-user NSIS installer with signed in-app updates)*
  - `ConsensFlow4-<version>-x64-portable.exe` *(single-file self-extracting portable launcher)*
  - `ConsensFlow4-<version>-x64-portable.zip` *(unpacked portable folder)*
- **Standalone Headless Server / Host Archives** (Ed25519 signed, used by Remote Machines Install A):
  - `consensflow4-host-darwin-arm64.tar.gz`, `consensflow4-host-darwin-x64.tar.gz`
  - `consensflow4-host-linux-x64.tar.gz`, `consensflow4-host-linux-arm64.tar.gz` (static musl)
  - `consensflow4-host-windows-x64.zip` (includes SHA-256-verified ConPTY `1.25.260930003`)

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
sh scripts/package-windows.sh                  # cross-compile portable .zip from macOS via mingw-w64
sh scripts/package-host.sh --target darwin-arm64
```

## Privacy, Security & Code Signing

- [Privacy Policy](docs/PRIVACY.md) — zero app telemetry, local-first data storage, and the exact user-directed network activity.
- [Code signing policy](docs/CODE_SIGNING_POLICY.md) — build provenance, maintainer approval rules, current macOS signing status, and the pending SignPath Foundation Windows onboarding.

Current GitHub alpha Windows `.exe` artifacts are not Authenticode-signed; the linked code signing policy tracks the prepared SignPath Foundation onboarding without claiming otherwise.

## License

[MIT](LICENSE)
