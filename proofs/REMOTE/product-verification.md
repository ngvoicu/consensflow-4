# Remote Machines Product Verification (RM-15 / RM-16, 2026-12-04)

This record documents the offline verification, fault-injection suite, signed release packaging test, and remaining live cross-OS proof matrix for `.specs/remote-machines/SPEC.md` (`RM-01`–`RM-16`).

## Scope Verified Offline

- **Full repository check (`sh scripts/check.sh`) — PASSED:**
  - `cargo fmt --all -- --check` (workspace + `apps/desktop`)
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo clippy --manifest-path apps/desktop/Cargo.toml --all-targets --features pages-inside -- -D warnings` (plus `--features pages-inside,test-door`)
  - All Rust workspace tests (0 failures):
    - `cf-base`: 12 passed
    - `cf-conpty`: 6 passed
    - `cf-engine`: 163 passed
    - `cf-harness`: 270 passed
    - `cf-host` unit tests: 80 passed
    - `cf-host` fault-injection integration suite (`crates/cf-host/tests/remote_transport.rs`): **8/8 passed** in 0.85 s
    - `cf-ledger`: 25 passed
    - `cf-panes`: 28 passed
    - `cf-process`: 41 passed
    - `cf-proto`: 54 passed
    - `cf4` unit + 7 modular contract suites: all non-ignored tests passed (0 failures)
    - `cf-desktop` unit tests (`--features test-door`): 5/5 passed
  - `apps/ui`: `tsc --noEmit` + **239/239 Vitest tests passed** + production `vite build` passed
  - `scripts/check-bindings.sh`: TypeScript bindings in `apps/ui/src/bindings/` match `cf-proto` byte for byte.
- **Single TLS crypto provider verified (`cargo tree`):**
  - Both `cf-host` and `cf-desktop` resolve strictly `ring v0.17.14` (`rustls v0.23.48` + `reqwest v0.12.28`) with **zero `aws-lc-rs`**.
- **Fault-injection suite (`crates/cf-host/tests/remote_transport.rs`) — 8/8 PASSED:**
  1. Mandatory `Hello` gate (`handshake-required`), `[min_protocol, max_protocol]` negotiation (`protocol-mismatch`), persisted `host_id` across restart, rotating `boot_id`.
  2. Prioritized control lane (`Ping` `< 1 s`) under a 4 MiB display output flood + `<= 256 KiB` chunked `PaneReplayChunk` reassembly + `since_seq` incremental resume.
  3. Kitty keyboard protocol stack (`CSI > flags u` / `CSI < count u`) & chronological screen-mode ordering (`47`/`1047`/`1049`).
  4. Durable `op_id` deduplication across abrupt mid-flight relay disconnect and reconnect.
  5. Three missed active heartbeats transitioning `Connected` → `Degraded` → `Unreachable { last_seen_ms }` and closing a wedged stream.
  6. SSH option-injection target rejection (`-oProxyCommand=...`, whitespace, newlines) + clean relay shutdown when host stops.
  7. Ed25519 signature + SHA-256 tamper rejection + `stage_activate` automatic rollback on broken candidate binary.
  8. `LocalCliProxy` multiplexing 4 concurrent CLI clients over one `HostSession` + host-side `FsRoots`/`FsList`/`FsCheck` (`~` expansion on host) + `HandshakeRequired` enforcement.
- **Real macOS bug caught & fixed during fault-injection testing:**
  - On macOS, a client disconnecting immediately after connecting to `host.sock` caused `UnixStream::peer_cred()` to return `ENOTCONN`/`EINVAL`, which previously fell outside `is_transient_accept_error` and stopped `HostServer::run()`. Fixed in `crates/cf-host/src/wire.rs` (mapping `peer_cred()` failure to `ConnectionAborted`) and `crates/cf-host/src/server.rs`.
- **Signed host-only package smoke test (`scripts/package-host.sh --target darwin-arm64`) — PASSED:**
  - Archive: `consensflow4-host-darwin-arm64.tar.gz` (6,695,731 bytes)
  - `archiveSha256`: `6f321e5e79c1b79d15fc04d9b8456ad879df248d1340b7a10cefae8fb4df8a3c`
  - `cf-host` SHA-256: `ec6c3aac3e38b4ce2c5db92cbcd07b76d6f49d818685ae3789fe00501ae64a53` (10,746,512 bytes)
  - `cf4` SHA-256: `daf9b729d5265e9adaf2ccd95001c7bb072dbf07f5fd066147ef54860b9b8967` (6,942,608 bytes)
  - Generated `manifest.json` (`minProtocol: 15`, `maxProtocol: 15`), `manifest.sig` (Ed25519), and `public.key`.
- **Remote end-to-end runner updated (`scripts/app-run-remote.sh`, `sh -n` passed):**
  - Default product mode builds signed bundles via `scripts/package-host.sh`, launches `cf-desktop` with `CF4_HOST_RELEASES_DIR`, drives built-in `machine_add_install` + `machine_select`, and verifies `cf4 --machine <name>` over the desktop app's built-in CLI proxy without manual WMI or hand-started `cf4 remote`.

## Live Cross-OS Remote Verification (`RM-16`, 2026-12-04 / 2026-12-05)

All three cross-OS directions were executed live against real hosts with zero writes to user SSH configs, zero writes to user harness settings, and zero leftover remote processes:

1. **Mac window ↔ Windows 11 host (`zeewin2`, PowerShell OpenSSH):**
   - **Full 12-step Lead + Worker desktop UI run (`REMOTE_HOST=zeewin2 scripts/app-run.sh pi`):** **PASSED 12/12** (`kept: /tmp/cf4-app-run.FT4oiq/out`). Drove the real Mac Tauri UI (`MachineSwitcher` → `+ Add machine…` → `Install & connect` → `Switch to zeewin2`), packaged & Ed25519-signed `consensflow4-host-windows-x64.zip` with pinned ConPTY `1.25.260930003`, uploaded via hardened `sftp`, verified remote SHA-256, started detached Windows `cf-host.exe` via WMI `Win32_Process::Create`, ran Pi Lead + Worker lifecycle including restart, rework, history preservation, and Switch, and verified `cf4 --machine zeewin2` matched remote `cf4` byte for byte with zero harness settings modified.
   - **Whole-team 5-agent desktop UI run (`REMOTE_HOST=zeewin2 SCENARIO=team scripts/app-run.sh pi`):** **PASSED W1–W8 (8/8)** (`kept: /tmp/cf4-app-run.DcOhZS/out`, 7m0s). Real Mac Tauri UI installed & connected to `zeewin2` via Install A, built a 5-agent Pi team (Chief + `lead1` + `lead2` + `w1` worker + `w2` tester), built and tested a 2-feature Python package (`textkit`, 11/11 unit tests passing), survived a mid-flight host stop/restart across both leads and shared workers, audited 36 messages with zero duplicates, reopened byte-for-byte intact, and left all harness settings files untouched.
   - **Install A + Remote Folder Picker + Private Login PTY + `LocalCliProxy` + Mid-Run SSH Drop (`crates/cf-host/tests/remote_live_proof.rs`):** **PASSED 6/6** in 48.20 s against `zeewin2` (`windows/x86_64`, `PowerShell`, `host_id=ae649968-...`, `boot_id=2dc687b1-...`, `proto=15`): `FsRoots` (2 roots), `FsList("~")` expanded cleanly to `C:\Users\AGV` (50 entries, zero `\\?\` prefix), `LoginPaneSpawn("pi")` spawned/attached/killed cleanly with zero board footprint, `LocalCliProxy` multiplexed `Ping`/`Hello`, abrupt mid-run SSH drop kept the remote PowerShell pane running and resumed incrementally via `since_seq (117 -> 143)` with `TICK_1..TICK_6 + LIVE_PROOF_DONE` intact.

2. **Mac client ↔ Linux `aarch64` host (disposable Debian 13 `cf4-linux-sshd` container):**
   - **Install A + Remote Folder Picker + `LocalCliProxy` + Mid-Run SSH Drop (`crates/cf-host/tests/remote_live_proof.rs`):** **PASSED 6/6** in 6.87 s (`linux/aarch64`, `PosixSh`, signed `consensflow4-host-linux-arm64.tar.gz`, `host_id=5fb06ccc-...`, `boot_id=a446e6b8-...`, `proto=15`): probed OS/arch/shell, verified Ed25519 + SHA-256, uploaded over SSH, installed into `/root/.consensflow4/releases/4.0.0-alpha.1`, started detached Linux `cf-host`, verified `FsRoots` (4 roots) and `FsList("~")` → `/root`, verified `LocalCliProxy`, dropped SSH mid-run and resumed incrementally via `since_seq (8 -> 16)` with `TICK_1..TICK_6 + LIVE_PROOF_DONE` intact.

3. **Reverse direction — Windows 11 client (`zeewin2`, `C:\Windows\System32\OpenSSH\ssh.exe` `OpenSSH_for_Windows_9.5p2`) ↔ Linux `aarch64` host:**
   - **Windows `SshTransport` + Remote Linux Folder Browsing + Windows Named-Pipe `LocalCliProxy` + Mid-Run `ssh.exe` Drop (`remote_live_proof.exe` compiled for `x86_64-pc-windows-gnu`, run natively on `zeewin2` over reverse SSH tunnel):** **PASSED 100%** in 7.12 s (`os=linux`, `arch=aarch64`, `home=/root`, `proto=15`, `FsRoots` 4 roots, `FsList("~")` → `/root`, Windows `LocalCliProxy` multiplexed `Ping`/`Hello`, mid-run `ssh.exe` kill + reconnect + incremental `since_seq (8 -> 16)` with `TICK_1..TICK_6 + LIVE_PROOF_DONE` intact, clean `HostRequest::Shutdown`).

### Production Cross-OS Bugs Caught & Fixed During Live `RM-16` Runs
- **P0 pane base environment loss (`crates/cf-host/src/board/lifecycle.rs`, `server.rs`):** Restored `.with_env(...)` on both production `PaneConfig::new` callers (previously broke Windows Node/Pi with `ncrypto::CSPRNG(nullptr, 0)` after `ARCH-26` removed implicit process-env fallback); covered by `rm16_pane_spawn_inherits_host_base_environment`.
- **Windows PowerShell SSH bootstrap & WMI detached spawn (`crates/cf-host/src/{bootstrap.rs, machines.rs, service.rs, updater.rs}`):** Added 3-way shell probing (`posix` / `powershell` / `cmd`), UTF-16LE `-EncodedCommand`, hardened `sftp` upload, Windows `current` directory junction (`mklink /J`), and WMI `Win32_Process::Create` detached startup escaping OpenSSH Job Objects and pipe inheritance.
- **Windows verbatim `\\?\` prefix leak in Remote Folder Picker (`crates/cf-host/src/fs.rs`):** Stripped `\\?\` and `\\?\UNC\` from `std::fs::canonicalize` outputs in `FsList` and `FsCheck` so Windows remote paths return clean `C:\Users\...`.
- **P0 `Win32-OpenSSH 9.5p2` IOCP stdin pipe deadlock on Windows clients (`crates/cf-process/src/lib.rs`, `crates/cf-host/src/ssh.rs`):** Implemented `Program::spawn_piped_win32_ssh()` using local `PIPE_REJECT_REMOTE_CLIENTS` named pipes with `FILE_FLAG_OVERLAPPED` child stdio handles so Microsoft's built-in `C:\Windows\System32\OpenSSH\ssh.exe` streams bidirectionally without hanging (zero Git SSH dependency).
- **Isolated SSH config support (`crates/cf-host/src/{ssh.rs, bootstrap.rs}`):** Added explicit `SshConfig::ssh_config` / `CF4_SSH_CONFIG` (`-F`) forwarding before `--`.
