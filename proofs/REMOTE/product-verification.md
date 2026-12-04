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

## Exclusions / Pending Live Remote Runs

The following live cross-OS remote host runs (`RM-16`) were **not** executed during this offline verification pass and remain ready to run when approved against live remote machines:

1. **Mac window ↔ Windows host (`zeewin2`):** `REMOTE_HOST=zeewin2 scripts/app-run.sh pi` (12-step lead run, whole-team run, mid-run SSH kill + reconnect, laptop quit/reopen, remote folder picker, remote harness login terminal).
2. **Mac window ↔ Linux host:** Install A bootstrap of static musl binary (`linux-x64` / `linux-arm64`) into a disposable Linux VM/container with `sshd` + `systemd --user`, service restart, 12-step run, and mid-run SSH drop.
3. **Windows window ↔ Mac host (reverse direction):** Windows `SshTransport`, `cf4 --machine`, and remote macOS folder browsing end to end.
