# Board link: the verified record of the enabled snapshot (board-connection BC-16)

**Outcome.** On one pinned, enabled snapshot, with Codex as the only adapter that opts in, the independent source review (T-868) answered **land**, with notes and no reachable product blocker. The independent synthetic runtime gate (T-869) answered **PASS**: 43 labelled commands, all exit 0, with no failure, waiver or rerun. All 12 acceptance criteria and all 30 rows BC-A01 to BC-A30 have offline fixture evidence on this snapshot, labelled by class below.

This is not a live, TUI, browser, Linux, native Windows or release claim. The cause of the originally reported live symptom remains unknown. On this labelled evidence, lead2 determined that T-700 is verified. That determination is independent of release.

Plan: `.specs/board-connection/SPEC.md` (its Acceptance Criteria, Acceptance matrix, Testing Strategy and "Contracts for T-619 and T-625"). Path shorthands: `BL` = `crates/cf4/tests/board_link.rs`, `B/` = `crates/cf-host/src/board/`, `H/` = `crates/cf-host/src/`, `C/` = `crates/cf4/src/`, `E/` = `crates/cf-engine/src/`, `A/` = `crates/cf-harness/src/`, `U/` = `apps/ui/src/app/`. Line numbers are those of this snapshot.

## 1. Snapshot

| Item | Value |
|---|---|
| Revision | HEAD `07bda44c5f9d247ad2e0a9584554a40c57013798` with uncommitted working changes |
| Manifest | `git ls-files -co --exclude-standard -z \| xargs -0 shasum -a 256 \| shasum -a 256` over 4050 tracked and non-ignored untracked paths: `543aa919607acdbdc2ded198022de73c055569ec383d53fc6277a7d42f0489e3`. This is the snapshot before this README was added. The same value was found at T-866's end, at T-868's start and end, and at T-869's entry, middle, after its gate and after its cleanup. T-870 found it again before and after writing this file, with this file excluded. |
| Tracked changes | `git diff --shortstat HEAD`: 47 files, +16,701 −811 |
| Untracked, in scope (12) | `apps/ui/src/bindings/{BoardLinkAction,BoardLinkState,BoardLinkView}.ts`, `B/member_link.rs`, `B/member_link/{fixture,verify}.rs`, `B/tests/teardown.rs`, `H/server/{member,tests}.rs`, `C/member_mcp.rs`, `BL`, `crates/cf4/tests/common/mini_host.rs` |
| Untracked, outside scope (7) | `crates/cf-harness/tests/fixtures/records/quota/{agy,claude,codex,pi,muse}.jsonl`, `…/quota/devin.json`, `crates/cf-ledger/tests/fixtures/quota-holds.json`. These are unrelated quota fixtures. The manifest includes them, and the review excluded them. |
| Whitespace | `git diff --check` exit 2, only for the generated trailing space at `apps/ui/src/bindings/MemberView.ts:102`. That space is ts-rs output and was kept as generated (T-868). |
| Desktop schemas | `apps/desktop/gen/schemas/*` hashes were unchanged across T-869's gate |

### Lineage

| Step | Manifest | What it established |
|---|---|---|
| T-864 (review) and T-865 (runtime gate), the T-867 checkpoint | `ac13ffca6f04ca8fea5ae9a7232af95280de7930ed097fa8da2d8bfb3c336101` | Every release row except BC-A26, before any adapter opted in. That tree is historical. Nothing below rests on its runs. |
| T-866, BC-15 (Codex opt-in) | `ac13ffca…` → `543aa919…` | Exactly three tracked paths changed: `A/codex/mod.rs` (`aa12e9d0…` → `c4a460bcbd510416a329f4dec88b0820eab9ad04e1f104cbff6a733989b73a4a`), `A/lib.rs` (`08c269e1…` → `3db5ca7d30102554c4af3c463567c6e066298547149b45c4b698a9090248cb2f`) and `B/tests/terminals.rs` (`4f1f10c1…` → `865fd8af5bff575dc8b00fef2595e11322856da74f193876498d38cfb651f91c`). The tests failed first and passed after the change: Codex tests 37/1 failed → 38 passed, the registry contract 1 failed → 1 passed, host `board::tests::terminals::` 28/1 failed → 29 passed. Then the flags list 1, the exact opt-in test 1 (a duplicate of one of the 38) and one adjacent host test 1 passed: **70 distinct tests**, 0 ignored. Clippy (`-p cf-harness -p cf-host --lib --tests -D warnings`), rustfmt and a scoped `git diff --check` gave exit 0. lead2 reran the launch, registry and host tests: 3 passed. |
| T-868 (r1), BC-16 source review | `543aa919…` before and after | **land**, source review only (§7) |
| T-869 (t1), BC-16 runtime gate | `543aa919…` at four points | **PASS**, synthetic and offline (§2 to §6) |
| lead2, verifying T-869 | the same bytes | Three host controls passed (§2.6) |

T-868 and T-869 ran on identical bytes, and those bytes match T-866's result.

## 2. Platform, environment and commands (T-869)

- **Platform.** Darwin 27.0.0 arm64. rustc 1.95.0 (59807616e 2026-04-14), cargo 1.95.0 (f2d3ce0bd 2026-03-21), Node v26.15.0. No other OS was run.
- **Environment.** Each command ran under `env -i` with these settings:
  - `PATH`: the toolchain bin folders, then `/usr/bin:/bin:/usr/sbin:/sbin`;
  - `CARGO_HOME` and `RUSTUP_HOME`: the standard local toolchain and cache;
  - `HOME=$D/home`, `TMPDIR=TMP=TEMP=$D/tmp`, `XDG_CACHE_HOME=$D/home/cache` and `CLANG_MODULE_CACHE_PATH=$D/tmp/clang`;
  - `TS_RS_EXPORT_DIR=$D/bindings` and `CARGO_TARGET_DIR=$D/b`;
  - `CARGO_NET_OFFLINE=true`, `npm_config_offline=true`, `CARGO_BUILD_JOBS=2` and `LANG=en_US.UTF-8`;
  - `RUST_TEST_THREADS=4` for §2.1 only. Later steps set no thread count.

  `$D` is a fresh, private, git-ignored folder under the project's `target/`, created with `tmp/` and `home/` before Cargo runs. Every Cargo test uses `--locked --offline`. Existing fixtures that use `tempfile::tempdir_in` under the ignored `target/test-scratch/` may create their own temporary folders there.
- **Runner.** Each labelled line ran as `(cd <cwd>; <command>) > $D/<label>.log 2>&1`, and its exit code was recorded. The working folder is the repository root, except where a row below names `apps/ui` or `apps/desktop`. Results were read from verbose test names, not from quiet output.
- **Safety.** Do not run `sh scripts/check.sh` or `sh scripts/check-bindings.sh` on a shared tree. `check-bindings.sh` deletes `apps/ui/src/bindings/*.ts` before it regenerates them. Always point `TS_RS_EXPORT_DIR` at a private folder, because any `cf-proto` test run writes bindings.

### 2.1 Focused release checks, in order

Counts are passed / failed / ignored / measured / filtered out. "ul" means `./node_modules/.bin`.

| Label | Command | Result |
|---|---|---|
| `ui` (apps/ui) | `ul/vitest run --no-cache --maxWorkers=1 --configLoader runner --reporter=verbose src/app/words.test.ts src/app/lanes.test.ts src/app/terminals.test.tsx` | 3 files, 147 passed (words 61, lanes 30, terminals 56) |
| `type` (apps/ui) | `ul/tsc --noEmit` | exit 0, no output |
| `host` | `cargo test --locked --offline -p cf-host --lib -- board::` | 340/0/0/0/200 |
| `engine` | `cargo test --locked --offline -p cf-engine --lib -- text:: board::` | 226/0/0/0/71 |
| `render` | `cargo test --locked --offline -p cf4 --lib -- render::` | 44/0/0/0/64 |
| `link` | `cargo test --locked --offline -p cf4 --test board_link` | 31/0/0/0/0 |
| `phase` | `cargo test --locked --offline -p cf4 --test phase3_workflows` | 4/0/0/0/0 |
| `required` | `cargo test --locked --offline -p cf-host --lib -- board::tests::delivery board::tests::terminals server::` | 124/0/0/0/416 |
| `fault` | `cargo test --locked --offline -p cf-host --lib --features fault-inject -- server::` | 27/0/0/0/513 |
| `recovery` | `cargo test --locked --offline -p cf-host --lib -- recovery:: failover::` | 125/0/0/0/415 |
| `transport` | `cargo test --locked --offline -p cf-host --lib -- session::tests client::tests proxy:: wire::` | 24/0/0/0/516 |
| `baseline` | `cargo test --locked --offline -p cf-engine --lib --` and the 10 T-761 engine names in §9 | 10/0/0/0/287 |
| `chief` | `cargo test --locked --offline -p cf4 --test delivery --` and the 4 Chief-only names in §9 | 4/0/0/0/53 |
| `cli` | `cargo test --locked --offline -p cf4 --lib -- mcp:: args:: catalog::` | 38/0/0/0/70 |
| `auth` | `cargo test --locked --offline -p cf4 --test auth_and_scope` | 29/0/1/0/0 |
| `centric` | `cargo test --locked --offline -p cf4 --test chief_centric` | 7/0/1/0/0 |
| `typed` | `cargo test --locked --offline -p cf4 --lib -- a_host_code_reaches a_connection_that_fails a_host_failure_reaches a_call_that_fails_on_the_command_line a_lost_reply_then a_member_line_sends a_durable_call_closed a_call_that_only_looks_closed a_call_that_changes_the_board` | 11/0/0/0/97 |
| `restored` | `cargo test --locked --offline -p cf-engine --lib -- link_restored` | 1/0/0/0/296 |
| `proto` | `cargo test --locked --offline -p cf-proto` | 94/0/0/0/0 |
| `codex` | `cargo test --locked --offline -p cf-harness --lib -- codex::` | 38/0/0/0/234 |
| `registry` | `cargo test --locked --offline -p cf-harness --lib -- all_six_adapters` | 1/0/0/0/271 |
| `telling` | `cargo test --locked --offline -p cf-engine --lib -- telling:: board::` | 255/0/0/0/42 |

The focused Rust totals over these 20 labels are 1433 passed, 0 failed, 2 ignored, 0 measured and 3545 filtered out. The labels overlap, so 1433 is **not** a count of distinct tests. Because the runner's `type*` pattern also matches `typed`, that label ran from `apps/ui`, and Cargo resolved the root workspace from there.

### 2.2 The full gate: `scripts/check.sh` as its ordered components

The literal script was never invoked. Its components ran in its order, each with its own log. The Cargo flags `--locked --offline` were added, verbose names replaced `-q` for tests, and the private target `$D/b` replaced `target/dev`. The UI ran through the local binaries with the cache off and bounded workers, instead of `pnpm exec`.

| Label | Command | Result |
|---|---|---|
| `default_host` | `cargo test --locked --offline -p cf-host --lib` (the default build, outside `check.sh`, run first) | 540/0/0/0/0 in 128.48 s |
| `normal` | `cargo build --locked --offline -vv -p cf4` | exit 0. It linked `libcf_host-ef064cdb6db2010c` (§6). |
| `features` / `devfeatures` | `cargo tree --locked --offline -p cf4 -e normal,build,features` / the same with `,dev` | exit 0. `fault-inject` appears 0 times in the normal tree and 2 times in the dev tree. |
| `fmt` | `cargo fmt --all -- --check` | exit 0, no output |
| `fmtapp` | `cargo fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | exit 0, no output |
| `lint` | `cargo clippy --locked --offline -q --workspace --all-targets -- -D warnings` | exit 0, no output |
| `desktoplint` (apps/desktop) | `cargo clippy --locked --offline -q --all-targets --features pages-inside -- -D warnings` | exit 0, no output |
| `workspace` | `cargo test --locked --offline --workspace` | **1700 passed, 0 failed, 85 ignored**, 0 filtered out (§3) |
| `desktoptest` (apps/desktop) | `cargo test --locked --offline --features pages-inside` | 147/0/0/0/0 (a Rust count, not the UI's 147) |
| `desktopdoor` (apps/desktop) | `cargo test --locked --offline --features pages-inside,test-door -- test_door test_override` | 11/0/0/0/144 |
| `typeall` (apps/ui) | `ul/tsc --noEmit` | exit 0, no output |
| `uiall` (apps/ui) | `ul/vitest run --silent --no-cache --maxWorkers=2 --configLoader runner --reporter=verbose` | 40 files passed and 1 skipped (41). **756 tests passed and 2 skipped** (758). |
| `bindings` + `binding_diff` | the `check-bindings.sh` equivalent: `mkdir "$D/fresh"` (it must not exist), `TS_RS_EXPORT_DIR="$D/fresh" cargo test --locked --offline -p cf-proto`, then `diff -ru apps/ui/src/bindings "$D/fresh"` | 94/0/0/0/0. diff exit 0: all 59 shared bindings equal a fresh generation, with none stale or missing. Nothing was deleted from the shared folder. |

`cargo test --workspace` unifies `cf4`'s dev-dependency features. So the workspace's `cf-host` unit tests ran in the `fault-inject` build, the same test binary as `fault`. `default_host` is what proves the default build.

### 2.3 Metadata and cleanup labels

- `rustc`, `cargo` and `node`: `--version`, each exit 0.
- `nm-ef064cdb6db2010c` and `nm-47d89d9b3e8314e5`: `nm` over the two `libcf_host` rlibs, each exit 0. The only stderr was `nm`'s metadata-member warning.
- `clean`: `cargo clean --locked --offline --target-dir "$D/b"`, run only after confirming ownership, that it is not a symlink, and that no process from `$D` was running. It exited 0, removed 31,528 files, and left `$D/b` absent.

All **43 labelled exits were 0**: the 22 focused labels, the 13 gate labels, `bindings` and `binding_diff`, the 2 `nm` labels, the 3 versions and `clean`.

### 2.4 Inventory checks around the gate

The manifest command in §1 was run at entry, mid-run, after the gate and after cleanup. The entry list was byte-compared (`cmp`) with T-866's final per-path list, and each later list and its hash with the entry list. Every comparison exited 0.

### 2.5 Concurrency

`CARGO_BUILD_JOBS=2`. The focused Rust run used 4 test threads, and the gate used Cargo's defaults. No other check ran from T-869 during `default_host`.

### 2.6 lead2's verification of T-869, on the same bytes

`cargo test --locked --offline -p cf-host --lib -- --test-threads=2 board::tests::terminals::not_opted_in_launch_is_unchanged no_unread_blame_while_held failed_second_read_holds_then_delivers_once_ms`: all three passed.

## 3. Skipped and ignored, with reasons

No named release case and no matrix test was skipped or ignored. No run passed `--ignored`.

| Where | Count | Reason |
|---|---|---|
| `auth`, `centric` (focused) | 1 each | `the_host_as_a_process_of_its_own`: the body of a host that sibling tests start as a process of their own. It is a helper. |
| workspace: the same helper in `auth_and_scope`, `chief_centric`, `concurrency_and_leases`, `delivery`, `recovery` and `switch_and_history` | 6 | as above |
| workspace: `remote_live_proof` | 1 | live cross-OS SSH proof (RM-16); needs `CF4_LIVE_SSH_TARGET` |
| workspace: `v0_02_live_probes` | 6 | one real harness turn each, on the owner's login |
| workspace: `live_global_rules` | 7 | 5 with real turns on the owner's login, and 2 opt-in (`isolated_rules_cli` and `offline_agy_rule_file`) |
| workspace: `live_harnesses` | 56 | 54 with real harness turns or starts on the owner's login, 1 measurement, and the 7th process helper |
| workspace: `live_roles` | 9 | real turns, run through `scripts/live/test-live-roles.sh` |
| `uiall` | 2 skipped | `src/terminal/againstAHost.test.ts`: opt-in tests against a real host, skipped because `CF4_HOST_BIN` was unset. These are not board-link tests. |

Workspace per suite (passed, with ignored in parentheses):
- library unit tests:
  - `cf_base` 12;
  - `cf_conpty` 6;
  - `cf_engine` 297;
  - `cf_harness` 272;
  - `cf_host` 540;
  - `cf_ledger` 43;
  - `cf_panes` 32;
  - `cf_process` 46;
  - `cf_proto` 94;
  - `cf4` 108;
- the binaries' own unit tests (`cf_conpty` main, `cf_host` main, `cf4` main and `cf4_demo_verdict`): 0 each;
- `cf-host` tests: `remote_live_proof` 0 (1) and `remote_transport` 9;
- `cf-panes` tests: `v0_02_live_probes` 0 (6);
- `cf4` tests:
  - `auth_and_scope` 29 (1);
  - `board_link` 31;
  - `chief_centric` 7 (1), with `two_counsels_are_isolated_and_draft_only_to_chief` passing;
  - `concurrency_and_leases` 9 (1);
  - `delivery` 56 (1);
  - `live_global_rules` 0 (7), `live_harnesses` 0 (56) and `live_roles` 0 (9);
  - `phase1_p0` 3 and `phase3_workflows` 4;
  - `recovery` 39 (1);
  - `role_matrix` 3;
  - `switch_and_history` 26 (1);
  - `tasks_and_roles` 34;
- doc tests: 0.

**The intermittent test from BC-12.** `board::tests::sessions::standing_resume::a_late_copy_stays_out_of_a_replacement_project_with_the_same_member_id` timed out twice in an earlier task. Here it passed in `host`, `default_host` (540/540) and `workspace`. The earlier timeouts were not reproduced, and their cause is not established.

## 4. Evidence classes

| Class | Meaning |
|---|---|
| **SR**, source review | Read, not run (T-868) |
| **FC**, observed fixture with the built child | The real, persistent, built `cf4 mcp member` is launched by an opted-in stand-in pane, on real local Unix IPC to a real in-process host (MiniHost). The test waits on event barriers with a bounded wait, and uses no injected time, sleeps or polling. The socket cut uses a test-only `fault-inject` hook (§6). |
| **FH**, observed host fixture | In-process `cf-host` board tests with synthetic panes whose children are real `cat` or `/bin/sh` processes, plus server tests over real Unix IPC with OS peer PIDs |
| **IN**, injected | The tests supply uptimes (`step_at` and the deadline helper), write and command outcomes, interleaving hooks, and stop results. A stop result is replaced only after real reaping. |
| **UI** / **CLI** | Mounted React components in jsdom with typed test data / `cf4` render and library tests |
| **INF**, source inference | Read in the source, with no forced interleaving |
| **LU**, live unknown | Not tested, and not claimed |

## 5. Acceptance criteria on this snapshot

| Criterion | Evidence here | Class | Not shown |
|---|---|---|---|
| Not opted in, unchanged | `not_opted_in_launch_is_unchanged` (`B/tests/terminals.rs:850`) runs a worker task and a standing lead for every adapter. Only Codex is Pending, with its role and `["mcp","member"]`; the other five get `["mcp"]` and no link. The registry contract (`A/lib.rs:1005`; Codex alone overrides the default false at `A/codex/mod.rs:472` against `A/lib.rs:485`) passed with Codex's 38 tests. The workspace suites passed. | FH, SR | No real adapter binary was launched. The 85 live and opt-in tests were not run. |
| Proof is the member's own route | BC-A01 to A04, A11 (`bind_and_ready_change_nothing`), A21 and A22 with the built child. The server tests passed with `fault-inject` off and on (27 each). In `B/member_link/verify.rs`, the OS walk happens outside the locks, and pane root, grant, role, held task and generation are rechecked under the turn (T-868). | FC, FH, SR | Peer-PID availability on other platforms (LU) |
| Fail closed, typed | A06 with the child, A20, and `member_mode_fails_closed` (`C/member_mcp.rs:686`). The `cli` (38), `auth` (29) and `typed` (11) labels passed. | FC, CLI | "Zero actions" is shown only for the missing pass. "No Board frame with no member" is inferred from an unchanged board. |
| Reasons survive | The built child received five route codes from the real host and two genuine refusals with `hostCode` (A06, A09, A21, A22). The typed-error tests passed. T-868 rechecked the fixed texts at `H/server/member.rs:9,18` and `B/member_link/verify.rs:39` against the provider-refusal phrases: zero digits, and no match among 12 credit, 8 quota and 8 model phrases. With neither a provider code nor a status, `A/record.rs` yields no refusal, by inspection. | FC, CLI, SR | none further |
| One first attempt, no circular wait | A01 to A05, A07 and A17 with the child. Their 16 timing twins (§8) passed. | FC, IN | Real Codex MCP start timing (LU) |
| Pending versus confirmed | A05, A07 and A10. The 180 s boundary is held only by the twins, and `cancelled_line_is_held_for_person` gives `PromptHeld`. | FC, IN | none further |
| Blocked work stays as it is | A30 (§9), `no_unread_blame_while_held` with D3's forced hold, `held_steps_take_nothing` and `loss_freezes_in_flight_markers`. The twin's E controls assert no quota effect from the hold. | FC, IN | `B/dispatch.rs:143–150` is INF only (§10) |
| Recovery delivers once | A08 and A30 R/F/W with the child. `restored` ran 1 test, `link_restored_rearms_idle_head` (`E/telling.rs:822`). | FC, IN | none further |
| One notice per incident | A11, A12, A13, A24, and A30's N. Project Close and Resume keep the incident (T-840's cases). | FC, FH | none further |
| Safe relaunch, one executor | A14 to A16. `recovery` passed 125. Termination observed and unconfirmed results injected are recorded separately (§9). | FH, IN | A stop that fails by itself; a native descendant outliving its leader; Linux; Windows |
| Board in both modes | A25, A27 and A30 on the host, the CLI (`render` 44, `board_link_words` at `C/render.rs:2821`) and the window (147 focused, 756 full) | FH, CLI, UI | Pixels, a browser, assistive technology, the window against a real host |
| Proof | This file: every row passed offline with the commands recorded above, including the T-711 sequences with the built child. The `check.sh` components passed. The independent source review (T-868, r1) and runtime rerun (T-869, t1) were made by the board's review and test roles, not by the BC-14 and BC-15 writers. | all | The literal `check.sh` was not invoked (§2.2) |

## 6. Builds, hooks and binaries

- **The test-only hook is absent from a normal build.** All 8 injection sites in `H/server.rs` (lines 186, 190, 198, 241, 254, 260, 442 and 445) are `cfg(all(unix, feature = "fault-inject"))`. `crates/cf4/Cargo.toml:34–36` enables the feature only as a dev-dependency (T-868). On the runtime side (T-869), the normal `cargo build -p cf4` linked `libcf_host-ef064cdb6db2010c`, whose normal feature tree has no `fault-inject`. That rlib has 0 `OpenLines` symbols, against 9 in the dev rlib `libcf_host-47d89d9b3e8314e5`.
- **dead_code.** None of the plan's temporary allowances is left in `B/mod.rs`, `B/member_link.rs` or `B/member_link/`, `StopState`'s included. Only two unrelated uptime allowances remain, at `B/mod.rs:94` and `:99` (T-868; this record found the same).
- **Binary SHA-256 values,** recorded before cleanup. They identify this run's build artifacts only and are not expected to reproduce elsewhere.

| Artifact | SHA-256 |
|---|---|
| `debug/cf4` | `41296fa0712077c01c625e3b75cf485a5604f508fa9886c3f5d7acd36004843a` |
| `board_link` test | `1e396f6a938df03f86a4263e624b3ee38258557932d4597a37650b4241311fea` |
| `cf_host` lib tests, default build (`host`, `required`, `default_host`) | `6f9885b48e0042ee477b8ce4359081cace4679b614bf37e46effde8bb85ddcf6` |
| `cf_host` lib tests, `fault-inject` build (`fault`, `workspace`) | `77f7a6e2174bda8b1dac34191ac4f134342ec7ffb992befdeea2f81e22a266fb` |
| `cf4` lib tests | `0ea4acec9dd6276a82f285f9f8c90393d0ccfb2ae0f04d4c3309d05f473b87c0` |
| `delivery` tests (`crates/cf4/tests/delivery.rs`) | `e47159deda51c60aa8478a793ef81eeebe5bcbe7a35c3ae50b84ce0045252823` |
| `auth_and_scope` tests | `ed9a508c798b52126d4818fc250ea7b813e52885b84fe130102616e252df0c6b` |
| `chief_centric` tests | `49e1cc8afe26d12dfbc08fe2051b09453344afc04ac6cf782b5924efe999588a` |
| `phase3_workflows` tests | `f9b0ddcd23258c341fb64a3b4efffccb30663d0b2d2c4559b838d8d07383ac8c` |
| `libcf_host` rlib, normal (`ef064cdb6db2010c`) | `bb4bb08af05cfd163810e74b01312eadbc352fa15b18cb4c5a536362ece7f03d` |
| `libcf_host` rlib, dev (`47d89d9b3e8314e5`) | `7f80d0066aa56f71b5da55b5a90814db16c905334e6e3c00bcb7e4b7243a988f` |

## 7. The source review (T-868)

T-868 answered "land", with notes: no reachable product blocker on the enabled tree. It signs off the source only.

- **Checks.** Both captures had 4050 lines and were byte-identical with each other and with T-866. An independent inventory of 59 source files matched 59 of 59. It read the shortstat, the untracked split and the whitespace result in §1.
- **The matrix.** 57 of 57 references from T-865, plus the 3 of BC-A26, are present. `BL` has 31 tests, and `B/tests/delivery.rs` has the 16 twins.
- **The findings, rechecked on the settled tree.**
  - T-838: findings 1 to 6, fixed.
  - The fixes for T-847 and T-855. They cover later registrations, effective arguments, the parked incident and the retained allowance, a paused linked Switch, Ready before receipt, and guard priority.
  - T-860: its first finding, fixed.
  - **T-860's second finding is excluded:** a typed guard beside an older host's bare Start is a synthetic mixed payload that no supported host sends. By the Chief's ruling, no parsing was added for it, and T-863's change for it was removed.
- **Its notes.**
  - The exact timing belongs to the host twins.
  - `B/tests/teardown.rs` and `B/tests/recovery.rs` simulate an unconfirmed or delayed result after real cleanup. They do not prove that a repeated Stop recovers a genuinely failed tree.
  - The CLI coding check covers Board calls after connection, not legacy startup diagnostics.
  - TI-11, the confirmed safety stop, remains conditional.

## 8. BC-A01 to BC-A30, with their tests

The 60 Rust references (55 distinct names over 30 rows) all passed under the labels shown, and every one also passed under `workspace`.

- "host*" means `host` and `default_host`, which run every `board::` test.
- Tests in `B/tests/delivery.rs` and `B/tests/terminals.rs` also ran under `required`, and tests in `B/tests/recovery.rs` under `recovery`.
- "server labels" means `required`, `fault` (the `fault-inject` build) and `default_host`, for tests in `H/server/tests.rs`.
- A "twin" is the row's `_ms` test in `B/tests/delivery.rs`, which ran under host* and `required`.
- A bare `(:N)` is a line in `B/tests/delivery.rs`, unless the row named another file just before it.

**The 16 timing twins.** Each twin uses injected uptime and owns the exact milliseconds of its `BL` test.

| Twin, in `B/tests/delivery.rs` | Line | Its `BL` test |
|---|---|---|
| `early_start_delivers_once_ms` | 2325 | 1497 |
| `second_assignment_after_acceptance_ms` | 2346 | 1524 |
| `on_demand_start_delivers_once_ms` | 2385 | 1569 |
| `on_demand_known_session_one_run_ms` | 2429 | 1640 |
| `never_binds_unverified_once_ms` | 2470 | 2453 |
| `missing_member_context_under_pane_ms` | 2531 | 1038 |
| `bad_context_never_person_ms` | 2543 | 1087 |
| `loss_after_line_no_enter_no_retry_ms` | 2563 | 1696 |
| `reconnect_delivers_once_in_order_ms` | 2654 | 1820 |
| `genuine_refusals_keep_link_ms` | 2700 | 1201 |
| `host_unreachable_or_old_host_ms` | 2724 | 1298 |
| `eof_while_idle_holds_with_one_notice_ms` | 2741 | 1862 |
| `bind_and_ready_change_nothing_ms` | 2760 | 1004 |
| `standing_seat_first_attempt_once_ms` | 2803 | 1988 |
| `verified_idle_delivery_ordinary_ms` | 2861 | 2027 |
| `failed_second_read_holds_then_delivers_once_ms` | 3299 | 2246 |

BC-A06's two twins cover only case a. `host_unreachable_or_old_host_ms` covers case b's silence and BC-A10.

| Row | Decisive assertions | Tests (line), labels | Class |
|---|---|---|---|
| A01 | Early MCP start. The handshake changes no read, marker, session or receipt. Then one pointer, one Enter, Working, Inbox, Done. The twin pins zero writes at 1499 ms, the pointer at 1500 and the Enter at 1800. | `BL early_start_delivers_once` (1497) link; twin :2325 | FC, IN |
| A02 | A second assignment after acceptance gets a new pane, grant and fresh Pending, with one fresh attempt. The old child is rejected, and its late EOF changes nothing. | `BL second_assignment_after_acceptance` (1524) link; `H/server/tests.rs old_child_eof_after_new_run` (423) server labels; twin :2346 | FC, FH, IN |
| A03 | On-demand start: one line, one Enter, then bind, Ready and Inbox, with no extra write on a new head, a note, a clear or renewed proof. A restriction survives resends, ambiguous writes and callbacks. | `BL on_demand_start_delivers_once` (1569) link; `restriction_survives_resend_ambiguous_write_callbacks` (`B/tests/delivery.rs:1295`) host*; twin :2385 | FC, FH, IN |
| A04 | A known session gets exactly one `codex queue` Run and zero PTY bytes. | `BL on_demand_known_session_one_run` (1640) link; twin :2429 | FC, IN |
| A05 | Never binds, or initializes only. One attempt, the person's own Enter included. Still Pending at 179 999 ms, then Unverified at 180 000 ms with one notice. No blame, fallback or restart. Late proof sends nothing. | `BL never_binds_unverified_once` (2453) link; `person_enter_submits_first_attempt` (:1405) and `deadline_gives_unverified_and_one_notice` (:1636) host*; twin :2470 | FC, FH, IN |
| A06 | **a**: a missing pass or a bad context under the pane is a typed failure, never the person, Lost on that pane only, with one notice. **b**: with no socket, `cf4` answers `MEMBER_CONTEXT_MISSING` by itself, and the host sees only silence (`no_socket_is_silence_to_the_host`, called from `BL:1141`). | `BL missing_member_context_under_pane` (1038), `bad_context_never_person` (1087) link; `member_mode_fails_closed` (`C/member_mcp.rs:686`) cli; twins :2531 and :2543 (case a) | FC, CLI, IN |
| A07 | A loss between line and Enter: no Enter, not even an owed one, and no retry. A cancelled line is `PromptHeld`. The person's Enter on the original line submits the attempt. | `BL loss_after_line_no_enter_no_retry` (1696) link; `loss_blocks_owed_enter` (:1971), `cancelled_line_is_held_for_person` (:1325) and `person_enter_submits_first_attempt` host*; twin :2563 | FC, FH, IN |
| A08 | A reconnect gives `link_restored`, and each message once, in order, with one receipt each. An owed Enter gets only that Enter. | `BL reconnect_delivers_once_in_order` (1820) link; `loss_blocks_owed_enter` host*; twin :2654 | FC, FH, IN |
| A09 | Genuine refusals give `BOARD_REFUSED` with `hostCode`. The link stays Ready, with no incident. A sibling's turn is simulated on the host. | `BL genuine_refusals_keep_link` (1201) link; `ordinary_refusal_opens_nothing` (:1699) and `inbox_on_member_line_requires_bound_grant` (:517) host*; twin :2700 | FC, FH, IN |
| A10 | An unreachable or old host gives `HOST_UNAVAILABLE` or `HOST_UNSUPPORTED`. The run stays Pending, then turns Unverified at 180 s with one notice. | `BL host_unreachable_or_old_host` (1298) link; `deadline_gives_unverified_and_one_notice` host*; twin :2724 | FC, FH, IN |
| A11 | A natural EOF while idle, after a fresh read with 3 waiting, held at once. One notice after the settle. IDs, order and task kept. Bind and Ready change no unread, receipt, session, marker, brief or quota field. | `BL eof_while_idle_holds_with_one_notice` (1862), `bind_and_ready_change_nothing` (1004) link; twins :2741 and :2760. Detail in §9. | FC, IN |
| A12 | Flaps before a fresh read give one notice. | `one_notice_across_flaps` (:1814) host* | FH |
| A13 | A fresh read, then a new loss, gives a second incident and a second notice. | `new_incident_after_fresh_read` (:1858) host* | FH |
| A14 | One relaunch: same task and order, `failed_starts` unchanged, no backup move, the known conversation taken up. | `relaunch_once_same_task_order_kept` (`B/tests/recovery.rs:1968`) host*, recovery | FH |
| A15 | Each guard blocks a relaunch, with NeedsPerson. Close and Resume give no second relaunch. | `each_guard_blocks_relaunch` (recovery.rs:2037) host*, recovery | FH, IN |
| A16 | **Observed:** a controlled pane is genuinely terminated, the guard clears on the matching end, eligibility is rechecked, and one start follows. **Injected:** an unconfirmed result after real reaping gives `EndUnconfirmed`. There is no start, and stale or sibling ends change nothing. | `relaunch_end_observed` (recovery.rs:2365), `relaunch_end_injected` (:2403), `restart_rechecks_eligibility_observed` (:2479) host*, recovery; `stop_guard_blocks_every_start` (`B/tests/terminals.rs:1821`), `stop_guard_ignores_stale_and_sibling_ends_injected` (:2020) host* | FH (observed), IN (injected) |
| A17 | An unverified run never restarts. A seat with no demand never times out. A held terminal keeps its first chance. A standing seat gets one first attempt. | `unverified_never_restarts` (:1712), `no_demand_seat_never_times_out` (:1668), `held_terminal_keeps_first_chance` (:1457) host*; `BL standing_seat_first_attempt_once` (1988) link; twin :2803 | FH, FC, IN |
| A18 | A sibling key's delivery, `told_unread`, `told_kind` and incident are untouched. | `sibling_untouched_by_link` (:1936) host* | FH |
| A19 | Launches that do not opt in are unchanged, and the existing suites pass. | `not_opted_in_launch_is_unchanged` (terminals.rs:850) host*; workspace | FH |
| A20 | The person's CLI and plain `cf4 mcp` are unchanged. Member mode never degrades to the person. | `mcp_member_parses_before_mcp` (`C/args.rs:2052`) cli; `member_mcp_never_person` (`crates/cf4/tests/auth_and_scope.rs:1377`) auth | CLI, FH |
| A21 | A superseding connection gives no announce and no wake. The old `prior` gets `connection-replaced`. A refused or half-open newer connection keeps the current one Ready. | `BL newer_connection_supersedes` (1338) link; `H/server/tests.rs old_prior_is_replaced` (331) server labels; `refused_or_half_open_keeps_current` (`B/tests/terminals.rs:2551` host*, and `H/server/tests.rs:398` server labels) | FC, FH |
| A22 | An external peer with a valid grant gets `peer-unverified`. A sibling's grant under pane A gives `grant-invalid` and Lost on A only. B is unchanged. | `BL external_peer_with_valid_grant` (1409) link, and `H/server/tests.rs:210` server labels; `sibling_grant_under_other_pane` (`H/server/tests.rs:222`) server labels | FC, FH |
| A23 | An Ask racing a replacement is refused once, with nothing recorded twice. | `ask_on_replaced_run_is_refused_once` (:722) host* | FH, IN |
| A24 | The notice goes to the owning lead, the Chief, the person with no Chief, the Chief's own terminal, or a standing lead. | `notice_recipient_matrix` (`B/tests/counsel.rs:478`) host, default_host | FH |
| A25 | Typed entries for a key with no unread, a non-first sibling and a key with no pane. Words on every surface and in the CLI. With no screen, no screen command. | `board_links_cover_every_key` (terminals.rs:1299) host*; `board_link_words` (`C/render.rs:2821`) render; the `board link` cases in `U/words.test.ts`, `U/lanes.test.ts` and `U/terminals.test.tsx` ui | FH, CLI, UI |
| A26 | Only Codex opts in, and the other five are unchanged. | `codex_launch_opts_in` (`A/codex/mod.rs:795`) codex; `all_six_adapters_satisfy_uniform_registry_contract` (`A/lib.rs:1005`) registry; `not_opted_in_launch_is_unchanged` host* | FH |
| A27 | The newer child exits while the older one stays open. The run is Lost and the older child is not promoted. A fresh bind restores Ready once. The older child's `prior` gets `connection-replaced`. | `newer_child_exit_with_older_open` (terminals.rs:2500) host*; `old_prior_is_replaced` server labels; the `board link lost` UI cases | FH, UI |
| A28 | Ordinary idle delivery after verification, on both healthy paths, with one read and one receipt each. | `BL verified_idle_delivery_ordinary` (2027) link; twin :2861 | FC, IN |
| A29 | Only a fresh, verified, committed Inbox read completes the first attempt. A replay, proof or ordinary refusal changes nothing. | `only_fresh_verified_read_completes_first` (:1484) host* | FH |
| A30 | The joint release case (§9) | `BL failed_second_read_holds_then_delivers_once` (2246) link; twin `failed_second_read_holds_then_delivers_once_ms` (:3299) host*; the UI cases (§9) | FC, IN, UI |

## 9. Detail: BC-A11, BC-A30, recovery and the window

- **BC-A11, natural EOF (`BL:1862–1982`, two tests).**
  - `eof_while_idle_holds_with_one_notice`: three messages are already queued under Settling. Their ordered IDs and task are kept through one notice to whoever gave the task. The healthy peer advances. Pointer totals: 1 and 2.
  - `eof_while_idle_holds_what_comes_after` (1939): messages arrive after the loss. The peer advances before the notice, then one notice, then the bodies in order. Totals: 2 and 3. Only the first test compares those IDs.
  - Neither test looks at a relaunch.
- **BC-A30 with the built child.** The counts are pointers / Inbox calls / distinct fresh reads / link notices / NotReached. The `BL` tests sit at 2246 to 2452.
  - **R**, with first words (`failed_second_read_holds_then_delivers_once`, 2246) and without them (`failed_second_read_leaves_no_words`, 2253): 6/7/5/0/0. The failed Inbox and Ask each answer `HOST_UNAVAILABLE`. After the reconnect, messages 2 to 5 arrive in order, once each.
    - The 7 Inbox calls are the failed one, one same-turn replay and 5 distinct fresh reads, one receipt each.
    - That a replay returns the identical message and acknowledges nothing is the host's receipt rule (§11). These counts do not assert it; `only_fresh_verified_read_completes_first` (A29) does.
  - **N** (`failed_second_read_still_lost_is_told_of_once`, 2261): 2/2/1/1/0 through the settle. One notice goes to whoever gave the task. What BC-11 does afterwards is not looked at.
  - **F** (`failed_second_read_connects_again_by_itself`, 2280): 2/3/2/0/0, then 3/4/3/0/0 a turn later.
  - **W** (`failed_second_read_and_a_note_while_lost`, 2421): 7/7/6/0/0. Nothing is typed while the run is held.
  - **H** and **S**, two misses (`two_misses_are_told_of_once`, 2386; `two_misses_of_a_replaced_child_are_told_of_once`, 2393): 3/1/1/0/1 each. In S the stale calls get `CONNECTION_REPLACED`, with no hold, re-arm, wake or new notice.
  - **H** and **S**, read in time (`a_second_read_in_time_is_told_of_to_nobody`, 2399): 3/2/2/0/0 and 3/3/3/0/0.
  - **M**, the recovered-miss control (`failed_second_read_is_no_miss`, 2380): 4/2/1/0/1.
  - The repeated `op_id` and `prior` are covered by a `cf4` unit test with a mock host, under `cli`. They are not observed on the wire.
- **BC-A30's host twin** (`B/tests/delivery.rs:3299`) owns everything timed. It runs R twice, then N, F, M, S, L, W, E and H, plus the replacement cases: `swap_before_close`, a stale close, a current against a replaced read, L's late healthy turn end inside the new Lost (its Nudge kept), and both E controls. In E, a route-only failure or the hold gives no quota effect, rest, backup move, harness-trouble notice or reminder, while a genuine independent error keeps its own handling. This injected time is the only place L and E are covered.
- **No repeated wake while held.** Unverified gives no self-wake, retry or restart (A05, A10, A17). A superseding connection gives no announce or wake (A21). S's stale calls wake nothing.
- **D3's forced hold.** `no_unread_blame_while_held` (`B/tests/delivery.rs:2203`, through `held_write` at :2158) forces a close between the ledger lookup and the second guard in `more_may_have_arrived` (`B/delivery_loop.rs:777–783`). `newest_seen`, `told_unread` and the telling are kept until Ready. A nested later write is the control. It also covers D1's record-only branch.
- **Baseline controls, today's behaviour and not release evidence.** These passed under `baseline` (10) and `chief` (4).
  - `telling::tests::`: `a_line_that_was_told_and_not_read_is_told_once_more_and_then_shown`, `a_member_told_once_more_is_not_given_up_on_while_that_turn_is_under_way` and `a_miss_is_not_hidden_by_a_turn_that_begins_right_after_it`.
  - `board::tests::messages::`: `a_worker_with_more_waiting_is_not_reminded_until_it_has_read_it_all`, `a_worker_silent_after_its_reminder_is_told_of_once_and_its_task_stays_open` and `a_worker_written_to_again_and_silent_again_is_told_of_once_more`.
  - `board::tests::tasks::a_turn_that_ends_without_the_task_finished_is_nudged_once`.
  - `board::tests::delivery::`: `a_task_that_did_not_reach_its_worker_is_told_of_once_with_what_went_wrong`, `read_after_all_is_said_of_the_message_that_had_not_arrived_and_of_no_other` and `a_worker_that_reads_after_it_was_written_to_again_is_said_to_have_read`.
  - In `crates/cf4/tests/delivery.rs`: `a_chief_that_does_not_read_what_its_worker_reported_is_told_of_to_the_person_once`, `a_chief_that_reads_in_the_turn_it_was_told_once_more_for_is_never_said_not_to_have_read`, `a_chief_whose_turn_it_was_told_once_more_for_ends_unread_is_said_so_then_and_once` and `a_chief_that_did_not_read_is_said_so_though_the_persons_turn_began_at_once`.
- **Recovery, real termination against injected results.**
  - Observed: a controlled test process is really terminated and reaped (`relaunch_end_observed`, `restart_rechecks_eligibility_observed` and `stop_guard_clears_on_matching_end_observed`, `B/tests/terminals.rs:1988`).
  - Injected: an unconfirmed or delayed result replaces the real one only after real reaping (`relaunch_end_injected`, the `*_injected` stop-guard tests, `B/tests/teardown.rs` `inject_unconfirmed` (:500) and `with_delayed_result` (:33), and the `delayed_cleanup_*` (7) and `pending_tree_*` (4) cases).
  - Also passed: the `leftover_cleanup_*` (3) and `public_switch_*` (2) cases, `member_guard_priority_on_public_start` (`B/tests/terminals.rs:1745`), the pinned record and its leftovers, project close, a linked Switch with its history choices, first receipt against Ready, notice and public Start priority, the Counsel screens and sibling retention.
  - **There is no proof of a native failed tree:** no stop that fails by itself, and no native descendant outliving its leader.
  - No test process remained under the private folder at completion.
- **The window and the CLI.** These passed among the focused 147:
  - `U/lanes.test.ts:156` and `U/terminals.test.tsx:660`, "board link lost after a failed second read";
  - the three "keeps T-2 … still awaits acceptance" cases (live with a lost link, live without a link, and retained after a failed restart, `:959`);
  - "uses the summary once when only the first pane remains or it was the only task" (`:1031`);
  - "keeps first-task startup guidance and member stop controls beside a later terminal" (`:1049`).

  They show both Board modes, collapsed, folded and sibling surfaces, Lost and cleared states, and a later lone T-2. Real controls for older hosts are kept. The CLI's later-alone and no-screen cases passed in `render`. No mixed-payload probe was run (§7).

## 10. Known gaps and limits

- **Live unknowns (LU), none claimed:**
  - the cause of the originally reported live symptom;
  - Codex TUI MCP timing;
  - whether Codex respawns a dead child, and whether one session holds two children;
  - peer-PID availability on every platform;
  - a hung but open child, which cannot be detected (no heartbeat, by design).
- **Platform.** Darwin arm64 only. No Linux, native Windows, signed-in TUI, installed harness, real provider, browser pixels or assistive technology.
- **Source inference only.** A close between Inbox's last in-transaction check and the read's publication (`B/dispatch.rs:143–150`, which opens a new incident if the link is already Lost) was read, not forced.
- **Exact milliseconds** are proven only by the injected-uptime twins. `BL` proves order and counts.
- **The full gate** ran as `check.sh`'s components, not as the literal script (§2.2). The bindings check ran as its non-destructive equivalent.
- **The earlier intermittent timeout** was not reproduced, and its cause is not established (§3).
- **Release, rollout and approval** are not given by this record.

## 11. For callers (T-619, T-625)

The contract below is the one built through this snapshot.

- **Stop guard,** one per `PaneKey`:
  - `stop_guard_begin` (`B/lifecycle.rs:227`), under the turn and before `detach_pane`;
  - `start_blocked` (`B/lifecycle.rs:94` and `:288`), checked in the public `MemberStart`, `start_pane_with`, `can_start` and `start_by_the_person`;
  - `stop_guard_end` (`:240`), which clears only on the matching confirmed end;
  - `end_detached_run` (`:600`) and `seen_ended` (`:271`), so that one authoritative result covers the detached run's whole tree.

  Tests: `stop_guard_*` and `member_guard_priority_on_public_start` in `B/tests/terminals.rs`; `relaunch_end_*` and `restart_rechecks_eligibility_observed` in `B/tests/recovery.rs`; and the shared fixture `B/tests/teardown.rs`.

  **T-619** reuses these for `recover_after_quota_rest`, `change_at_rest` and the Lead's exchange with its backup. `switch_member_with` must check the guard itself before it commits or reports success, because `start_pane_with` stops only a launch. A board-connection problem never takes a quota route.
- **Delivery.**
  - `may_step` (`B/delivery_loop.rs:21`) runs before `telling.next()` in `step_at` (`:1033`). It also guards `tell_of_what_did_not_arrive` (`:905`) and `more_may_have_arrived` (`:751`).
  - `Telling::link_restored` (`E/telling.rs:310`) sends nothing and is never a receipt.
  - Tests: `held_steps_take_nothing`, `no_unread_blame_while_held`, `loss_freezes_in_flight_markers`, `loss_blocks_owed_enter`, `restriction_survives_resend_ambiguous_write_callbacks`, `link_restored_rearms_idle_head` (`E/telling.rs:822`) and both BC-A30 tests.
- **Receipt.** Only `InboxRead::committed(again = false)` on a verified line acknowledges (`B/dispatch.rs:134`). A same-turn replay returns the identical identity and content, so compare those and not `read_at_ms`. Receipts count distinct messages, not `operation_receipts` rows. Test: `only_fresh_verified_read_completes_first`.
- **Wire and codes.** Protocol 21 with capability `member-mcp` (`crates/cf-proto/src/host.rs:58–61`). The route codes and their `cf4` `_meta.errorCode` values are in the spec's Reason codes table. Only genuine refusals give `BOARD_REFUSED` with an allowlisted `hostCode`.
- **T-625** needs no composer change for this. Its overlap is `E/telling.rs` and `step_at`.

## 12. How this record was made (T-870)

T-870 recorded T-866, T-868, T-869 and lead2's check. It ran no build, test or check script, and reproduced nothing. It read their reports and the targeted, synthetic result lines they kept privately. It checked the test names and line pointers above against the current sources. Two ranges are quoted from the reviews: `BL:1862–1982` (T-869) and `crates/cf4/Cargo.toml:34–36` (T-868, rechecked). It found the manifest `543aa919…` with 4050 paths before writing this file, and found it again afterwards with this file excluded.

Everything above is stated in this file. No command or count here depends on an ignored `target/` log. No grant, personal path, account or live data was used or recorded.
