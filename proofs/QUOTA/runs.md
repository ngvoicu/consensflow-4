# QUOTA — Independent Offline Verification Run Log (QM-14, T-1004 & T-1010)

Executed by **t2** on 2026-12-13/14 under Chief offline & toolchain rules (m-2589, m-2625, m-2641, m-2851, m-3191, m-3245, m-3320):
- **Baseline run (T-1004):** full targeted offline QM-14 sweep (`527` tests run: `524` passed, `3` failed in `b15_cf4_tasks_roles_quota`, `0` ignored; plus `156` filtered UI tests, `tsc` `rc=0`, `68/68` bindings byte-identical).
- **Final focused retest (T-1010):** executed after **T-1008** (duplicate default-timing manual-move coordinator note fix traced by r3 in T-1005) and **T-1009** (updating the 3 stale `cf4 --test tasks_and_roles` quota tests caught by T-1004 `b15`). `142` focused retest cases run: **`142` passed, `0` failed, `0` ignored** (all `rc=0`), kept strictly separate from T-1004 raw totals.

Every exact literal Rust test name, every exact UI Vitest `--testNamePattern`, and every reproducible hash/parity command is enumerated in **`proofs/QUOTA/selectors.md`** (zero wildcards or abbreviations). No production, test, spec, registry, generated binding, script, `display.md`, or git/staging file was edited by t2.

---

## 1. Revision, Fingerprints & Source Delta (T-1004 Baseline -> T-1010 Final Tree)

### Pre-Run vs Post-Run Fingerprints (Zero Drift Within Each Session)

| Check (Exact command in `selectors.md`) | T-1004 Baseline (Pre = Post) | T-1010 Final Tree (Pre = Post) | Change Between Runs |
|---|---|---|---|
| `git rev-parse HEAD` | `799c9c3da28dfb49112927173519245ddd770326` | `799c9c3da28dfb49112927173519245ddd770326` | Unchanged |
| `git diff -- . ':!.specs' ':!proofs' \| shasum -a 256` | `68bdd0a058ea577c1fb3ee93b735f00c95b0d9c7fc06d5af71e9572c60d002d9` | `553a92c91279bd3d95256e452680cb38732cc146861fbb5fa85bb45c1a0204ad` | Updated solely by T-1008 (`failover.rs`) & T-1009 (`tasks_and_roles.rs`) |
| `git diff -- . ':!.specs' ':!proofs'` excluding the 3 T-1008/T-1009 files | — | `c5e2555649a5e9f7c451dd6fb4f1add2e87578a05def7095bf321e1104a914aa` | Zero unrelated tracked drift |
| `git diff --cached \| shasum -a 256` | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` (empty) | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` (empty) | Unchanged |
| Untracked manifest (26 files excl. `.specs/`, `proofs/`) | `fe72b41eca240562a5ecd6350602cc8e94732df0abadca5cde8313b5d225f432` | `8be8229075af46c6b3584cffc7978bd6ea000141745f37065b0bef6f3a6d8ed5` | Updated solely by T-1008 (`crates/cf-host/src/board/manual.rs`, untracked); other 25 untracked files digest `44d7db9b125e4194e7b6fd183bd66abf0a7fc23565e461cfd8f10511438685c3` |
| 17-path UI diff hash (matching `proofs/QUOTA/display.md`) | `ec1cdbff5c1f4f5ed6a0133db178853751dfad489ff7a74e56dfb6266e564dea` | `ec1cdbff5c1f4f5ed6a0133db178853751dfad489ff7a74e56dfb6266e564dea` | Unchanged; exact match with `display.md` |
| 68-file bindings POSIX pipe (`LC_ALL=C shasum -a 256 apps/ui/src/bindings/*.ts \| shasum -a 256`) | *(not recorded as POSIX pipe in T-1004)* | `880ef86edda0053d55e510d807d682859f626f21100e1e5593672e43eb43d28e` | Matches lead1 (`880ef86e...`) and private export `r06_proto_bindings` identically |
| 68-file bindings T-1004 custom Python binary digest (`selectors.md` §1 cmd 4c) | `f3b5e6d26f8906531a89fe37aff7e173f112dfcdf6efb4242f86fb0a0d8fbadc` | `f3b5e6d26f8906531a89fe37aff7e173f112dfcdf6efb4242f86fb0a0d8fbadc` | Unchanged; explains T-1004 `f3b5e6d2...` vs lead1 `880ef86e...` as digest-format difference only |
| Separate evidence `proofs/QUOTA/display.md` (w1 T-1006, read-only) | `a8fb1f5f8dba60f2033171bfbc2386904d9a76367cb7c6caf4b206eb1ab1bc31` | `a8fb1f5f8dba60f2033171bfbc2386904d9a76367cb7c6caf4b206eb1ab1bc31` | Untouched by t2 |

### Exact Changed Files Between T-1004 and T-1010 (No Other Non-Spec/Non-Proof Files Changed)

| File | T-1004 Baseline SHA-256 | T-1010 Final SHA-256 | Task & Scope of Change |
|---|---|---|---|
| `crates/cf-host/src/board/manual.rs` (untracked) | `48f5289310733fe22440da56c0ddf4bce882c8d62b6d1f31c3bac1ffa039a39c` | `fc0b2c705a55b5b133d51fc515fff31956ad14ad9d99460bdda097e305242170` | **T-1008:** sets `quiet: (owner == Party::Person \|\| owner == by).then_some(owner)` in `take_worker_moves` so any move completing during the caller's request (whether `now=true` or default `now=false` when idle/paused) suppresses duplicate echo to the requesting coordinator, while `quiet_after_turn` preserves the single deferred notice for member coordinators when a truly deferred move commits later. |
| `crates/cf-host/src/board/tests/failover.rs` | `d2ea4620b2214f7dc34d1d8655962bf2e1d0fd4eff368c1785c58e4a4f0ac635` | `f4bbc825ef5421c1b69f08d3fe86b7fbe0c754e80a80004a657dad5bcec0601b` | **T-1008:** +14 lines (`:207–220`) in `a_coordinators_immediate_use_backup_is_not_echoed_back_to_it` adding the Chief default-timing (`now=false`) idle-worker regression (`Moved`, no duplicate note back to Chief), beside the existing truly-deferred `AfterTurn` real-child observed check (`:229–248`). |
| `crates/cf4/tests/tasks_and_roles.rs` | `56cd25f4f5eb5114a476a8d243fe9a6053fe61ba9d6869a8edb93614bad797f7` | `654d2da2fff65b24255501f6966bd389df7bf09c242bed18fb37c9d9b42f2dd3` | **T-1009:** updates only the 3 stale quota failover tests/comments (`:1212`, `:1265`, `:1316`) to use genuine usage refusal input, verify read/unread Q&A transfer + assignee + single result with no person move note or raw provider leak, and verify credit move -> backup usage hold with one actionable board note and `Held(AlreadyMoved)`. Leaves T-928's earlier prompt edit near `:787` intact. |

**Why unchanged T-1004 baseline evidence remains reusable:** Only the 3 files above changed between T-1004 and T-1010 (`cf-harness`, `cf-ledger`, `cf-engine`, `cf-proto`, `apps/ui/src/bindings`, `apps/ui`, `cf4/src`, `cf4/tests/switch_and_history.rs`, and all other `cf-host` modules are byte-identical to T-1004, verified by `diff_excl_t1008_t1009_sha256`, `ui_17path_diff_sha256`, fixed fixture hashes, and `r06_proto_bindings` full 68-file byte parity). Every test affected by `manual.rs`, `failover.rs`, `tasks_and_roles.rs`, and `cf-proto` bindings digest reconciliation was rerun directly in T-1010.

### Fixed Synthetic Fixture Fingerprints (Unchanged Across T-1004 & T-1010)

| File | SHA-256 |
|---|---|
| `crates/cf-harness/tests/fixtures/records/quota/agy.jsonl` | `bb31be6149d8469355a9d22a7a0d2f5277c0be1a0c27a9e47cf8d5c3bc35c950` |
| `crates/cf-harness/tests/fixtures/records/quota/claude.jsonl` | `fb1cf0a808b5c8750393f5dba7ca4da7705bb603dfef0b4e6655ed21d73be14b` |
| `crates/cf-harness/tests/fixtures/records/quota/codex.jsonl` | `fa7427983f4744009fa56d5923cb5f42df4e31917c4d4f2d7d9847fb7f1d7999` |
| `crates/cf-harness/tests/fixtures/records/quota/devin.json` | `fb78e01c4527f08807c8b947eb020509847aae2dc530c5b15b820f1cdfdc9e65` |
| `crates/cf-harness/tests/fixtures/records/quota/muse.jsonl` | `7d30f7e8fd38bfdf96f25ccc2d68fd750b0d506a699ded0ad7c995a4c29c893f` |
| `crates/cf-harness/tests/fixtures/records/quota/pi.jsonl` | `ef2bbb94843e944a14587a7aa341e5f7ed7e1918c050125d156f50d83fd44c99` |
| `crates/cf-ledger/tests/fixtures/quota-holds.json` | `5df841401843ac13a17913aeaf64c4382dd96d9c6a546a99cf2afcfc023ca1db` |

### Scoped `git diff --check` (Identical in T-1004 & T-1010)
- `git diff --check -- . ':!.specs' ':!proofs'`: **`rc=2`** solely on 5 ts-rs generated trailing-whitespace lines (`apps/ui/src/bindings/BoardReply.ts:35,41`, `MemberView.ts:110`, `TaskView.ts:55`, `TerminalView.ts:23`), preserved as generated.
- `git diff --check -- . ':!.specs' ':!proofs' ':!apps/ui/src/bindings'`: **`rc=0`**.

### Shared-Tree Overlap Accounting
Outside `.specs/` and `proofs/`, the shared tree carries `106 M`, `1 D`, `26 ??`. Concurrent edits from other work (not claimed or verified by t2; notably T-928 per Chief m-3092 / lead1 m-3341 and global rules / role-brief updates):
- `apps/ui/src/app/{appSettings.test.tsx,counsel.test.tsx,newProject.test.tsx,screens.test.tsx,dialogs/GlobalRulesSection.tsx}`
- `crates/cf-engine/roles/*.md` (11 modified, `one-folder.md` deleted), `crates/cf-engine/src/{telling.rs,unsent.rs,text/brief.rs,text/mod.rs,board/messages.rs,board/tests/projects.rs}`
- `crates/cf-host/src/board/{member_link/fixture.rs,tests/global_rules.rs}`
- `crates/cf4/src/{demo.rs,lib.rs}`, `crates/cf4/tests/{auth_and_scope.rs,concurrency_and_leases.rs,delivery.rs,phase3_workflows.rs,role_matrix.rs}` (plus T-928's prompt assertion near `tasks_and_roles.rs:787`).

---

## 2. Isolated Offline Environment & Fixture Audit

- **Private ignored scratch:** T-1004 used `<REPO>/target/t2q14`; T-1010 used a brand-new fresh `<REPO>/target/t2q14b` (each verified ignored via `git check-ignore`, created via `mkdir`, with zero inspection of `target/` siblings or `target/test-scratch`).
- **Isolation:** Unset all `CF4_*`, `CONSENSFLOW4*`, `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`; isolated `HOME`, `XDG_*`, `TMPDIR`/`TMP`/`TEMP` (short socket path), `CARGO_TARGET_DIR`, fresh empty `TS_RS_EXPORT_DIR` even on `--list`, and `npm_config_cache` inside the private scratch folder. Direct pinned Rust 1.95.0 `"$B/cargo"` (`RUSTUP_AUTO_INSTALL=0`, `CARGO_NET_OFFLINE=true`, `--locked --offline`; no proxies or version probes) and local offline `node` (no package manager).
- **Safe fixture audit:** `teardown::Ends` honors `CARGO_TARGET_DIR` inside canonical `target/`; `Team::private()` (`cf-host/src/board/views.rs:1041`) uses `std::env::temp_dir()`; `Scene::new`/`Scene::apart` (`cf4/tests/common/mod.rs`) use `tempfile::tempdir()` with `<tmpdir>/host.sock`. All hardcoded `../../target/test-scratch` helpers (`B/tests/delivery.rs:462,828`, `B/tests/terminals.rs:636`, `B/views.rs:549`, `B/tests/counsel.rs:480`, `cf-host/src/proxy.rs:501`, `cf-host/src/server/tests.rs:46`, `cf4/src/member_mcp.rs:505`) were avoided.

---

## 3. T-1004 Raw Baseline Results (Preserved Unchanged)

Complete exact literal selections for every batch below are listed in `proofs/QUOTA/selectors.md` §§2–3.

### T-1004 Rust Batches (`b01` – `b15b`)

| Batch ID | Crate / Target | Expected | Listed | Ran | Passed | Failed | Ignored | Filtered Out | Exit | Duration |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `b01_harness` | `cf-harness` `--lib` | 28 | 28 | 28 | 28 | 0 | 0 | 255 | 0 | 0.02s |
| `b02_ledger` | `cf-ledger` `--lib` | 20 | 20 | 20 | 20 | 0 | 0 | 39 | 0 | 0.65s |
| `b03_engine_failover` | `cf-engine` `--lib` | 25 | 25 | 25 | 25 | 0 | 0 | 325 | 0 | 0.20s |
| `b04_engine_routing_tasks` | `cf-engine` `--lib` | 17 | 17 | 17 | 17 | 0 | 0 | 333 | 0 | 0.15s |
| `b04b_engine_views` | `cf-engine` `--lib` | 6 | 6 | 6 | 6 | 0 | 0 | 344 | 0 | 0.04s |
| `b05_host_records_streaks` | `cf-host` `--lib` | 26 | 26 | 26 | 26 | 0 | 0 | 667 | 0 | 30.12s |
| `b06_host_failover_lead` | `cf-host` `--lib` | 27 | 27 | 27 | 27 | 0 | 0 | 666 | 0 | 18.20s |
| `b07_host_failover_worker` | `cf-host` `--lib` | 32 | 32 | 32 | 32 | 0 | 0 | 661 | 0 | 32.48s |
| `b08_host_failover_qm05_qm06` | `cf-host` `--lib` | 32 | 32 | 32 | 32 | 0 | 0 | 661 | 0 | 56.84s |
| `b09_host_held_assign_receipts` | `cf-host` `--lib` | 31 | 31 | 31 | 31 | 0 | 0 | 662 | 0 | 22.31s |
| `b10_host_recovery` | `cf-host` `--lib` | 32 | 32 | 32 | 32 | 0 | 0 | 661 | 0 | 32.33s |
| `b11_host_terminals_wire` | `cf-host` `--lib` | 12 | 12 | 12 | 12 | 0 | 0 | 681 | 0 | 4.12s |
| `b11b_host_views` | `cf-host` `--lib` | 1 | 1 | 1 | 1 | 0 | 0 | 692 | 0 | 0.27s |
| `b12_proto_bindings` | `cf-proto` `--lib` | 68 | 68 | 68 | 68 | 0 | 0 | 37 | 0 | 0.32s |
| `b12b_proto_wire_tests` | `cf-proto` `--lib` | 2 | 2 | 2 | 2 | 0 | 0 | 103 | 0 | 0.01s |
| `b13_cf4_cli_mcp` | `cf4` `--lib` | 17 | 17 | 17 | 17 | 0 | 0 | 100 | 0 | 0.02s |
| `b14_cf4_switch_history` | `cf4` `--test switch_and_history` | 2 | 2 | 2 | 2 | 0 | 0 | 25 | 0 | 23.45s |
| `b15b_cf4_tasks_roles_ordinary` | `cf4` `--test tasks_and_roles` | 2 | 2 | 2 | 2 | 0 | 0 | 32 | 0 | 6.27s |
| **`b15_cf4_tasks_roles_quota`** | `cf4` `--test tasks_and_roles` | **3** | **3** | **3** | **0** | **3** | **0** | **31** | **101** | **99.34s** |

### T-1004 UI Offline Checks (`apps/ui`, Unchanged in T-1010)

| Batch ID | Tool / File | Expected | Listed (Unique) | Passed | Failed | Filtered (Vitest `skipped`) | Exit |
|---|---|---:|---:|---:|---:|---:|---:|
| `ui_tsc` | `tsc --noEmit --incremental false` | — | — | ok | 0 | — | 0 |
| `ui01_words` | `vitest` `src/app/words.test.ts` | 55 | 55 (55) | 55 | 0 | 47 | 0 |
| `ui02_cooldown` | `vitest` `src/app/cooldown.test.tsx` | 52 | 52 (52) | 52 | 0 | 0 | 0 |
| `ui03_slots` | `vitest` `src/app/slots.test.tsx` | 15 | 15 (15) | 15 | 0 | 17 | 0 |
| `ui04_taskDrawer` | `vitest` `src/app/taskDrawer.test.tsx` | 12 | 12 (12) | 12 | 0 | 42 | 0 |
| `ui05_terminals` | `vitest` `src/app/terminals.test.tsx` | 10 | 10 (10) | 10 | 0 | 50 | 0 |

**T-1004 Raw Baseline Totals:** `527` tests run (`383` Rust + `144` UI Vitest) -> **`524` passed, `3` failed (`b15`), `0` ignored**, plus separately **`156` filtered UI tests** (`47+0+17+42+50`), `tsc` `rc=0`, and `68/68` `cf-proto` bindings byte-identical.

### Original T-1004 Failures Preserved (`b15_cf4_tasks_roles_quota`, `rc=101` — Pre-T-1009)
1. `a_worker_out_of_quota_after_reading_your_answer_hands_the_task_and_the_answer_to_its_backup` (`tasks_and_roles.rs:1209` pre-T-1009): timed out at `common/mod.rs:1202` because `:1211` injected `"429 Rate limit reached for requests"` (now `Refused::Rate`, no move per QM-A07), and `:1251` asserted the removed person inbox move notice.
2. `a_worker_refused_before_it_reads_your_answer_hands_the_task_and_the_answer_to_its_backup` (`tasks_and_roles.rs:1259` pre-T-1009): panicked at `:1296` because the move succeeded with Q&A (`:1294` passed) and person inbox received only the task result (no move note per m-2789 / QM-A01).
3. `a_worker_out_of_credit_goes_to_its_backup_and_a_backup_out_of_quota_is_told_of_once` (`tasks_and_roles.rs:1305` pre-T-1009): panicked at `:1329` (`left: 0, right: 1`) expecting the removed person inbox move note, and `:1320` injected `"429 Rate limit reached"` on `@w1-backup` (now `temporary rate limit` instead of `:1330`'s old `"quota reached"`).

---

## 4. T-1010 Final-Tree Focused Retest Results (Strictly Separate From T-1004)

Complete exact literal selections for `r01`–`r06` are enumerated in `proofs/QUOTA/selectors.md` §4. Do not add these counts to T-1004's raw totals.

| Batch ID | Crate / Target | Expected | Listed | Ran | Passed | Failed | Ignored | Filtered Out | Exit | Duration | Purpose / What Changed |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `r01_cf4_tasks_roles_quota` | `cf4` `--test tasks_and_roles` | 3 | 3 | 3 | 3 | 0 | 0 | 31 | 0 | 15.23s | Retests T-1004 `b15` (was 0/3 pass, 3 fail, `rc=101`) after T-1009; verifies read & unread Q&A transfer, assignee, single result, no person move note or raw provider leak, credit -> backup `Held(AlreadyMoved)` with one actionable board note |
| `r02_cf4_tasks_roles_ordinary` | `cf4` `--test tasks_and_roles` | 2 | 2 | 2 | 2 | 0 | 0 | 32 | 0 | 6.18s | Adjacent ordinary startup/error/auth failover controls (`b15b` rerun) |
| `r03_host_a01_a07_controls` | `cf-host` `--lib` | 17 | 17 | 17 | 17 | 0 | 0 | 676 | 0 | 34.12s | A01/A07 native 6-record fixtures, rate non-move/non-streak, Pi retry controls, named/continuation, backup eligibility, person-owned no person note, fresh task & renewed refusal |
| `r04_host_manual_moves_group5` | `cf-host` `--lib` | 36 | 36 | 36 | 36 | 0 | 0 | 657 | 0 | 21.61s | T-1008 default-timing no-echo regression (`a_coordinators_immediate_use_backup_is_not_echoed_back_to_it`), deferred Chief/Lead at-rest & restart notes (`qm12_a15`), all 28 `qm05` tests incl. QM-12 Group 5 observed/injected & `qm12_pair9`, blocked auto-move recovery, and 5 `terminals` manual-move reply controls |
| `r05_host_manual_receipts` | `cf-host` `--lib` | 16 | 16 | 16 | 16 | 0 | 0 | 677 | 0 | 7.38s | All 16 `move_receipts` tests (in-progress refusal, blocked/committed replay, multi-task reply wait, watcher-first proof, sibling backup busy, run-bound proof) |
| `r06_proto_bindings` | `cf-proto` `--lib` | 68 | 68 | 68 | 68 | 0 | 0 | 37 | 0 | 0.37s | Full 68-file private export (`gen=68, repo=68, only_gen=0, only_repo=0, byte_diffs=0`) & digest reconciliation (`880ef86e...` POSIX pipe and `f3b5e6d2...` T-1004 Python digest both verified identical between private export and `apps/ui/src/bindings/*.ts`) |

**T-1010 Focused Retest Raw Totals (Separate From T-1004):**
- `cf4 --test tasks_and_roles` (`r01`, `r02`): `5` run — `5` passed, `0` failed, `0` ignored.
- `cf-host --lib` (`r03`, `r04`, `r05`): `69` run — `69` passed, `0` failed, `0` ignored.
- `cf-proto --lib` (`r06`): `68` run — `68` passed, `0` failed, `0` ignored (+ 68/68 byte-parity check `rc=0`).
- **T-1010 combined:** **`142` run — `142` passed, `0` failed, `0` ignored** (all `rc=0`).

---

## 5. Supplied Separate Review Context & Source-Traced Notes (Not a Second r3 Review)

- **r3 independent read-only review (T-1005, supplied separately via lead1):** verdict reported **no blockers**, and traced one real follow-up defect — a duplicate coordinator success note when a coordinator used default timing (`now=false`) and the move completed during the request itself (no running turn to wait for). **T-1008** fixed this in `crates/cf-host/src/board/manual.rs` and added regression coverage in `crates/cf-host/src/board/tests/failover.rs:207–220`, which t2 independently reran and passed in `r04_host_manual_moves_group5`. **t2's T-1010 retest is independent testing only and is not a second review by r3.**
- **CLI blocked Try-again hint vs UI difference (source-traced):** In `crates/cf4/src/render.rs:316–326`, `try_again_words` prints a `cf4 team start` hint only for `Coverage::Held { .. }` and live `Rate` (`coverage: None`), omitting it for `Coverage::Blocked` (where CLI displays the blocked coverage and, for held task assign replies, `cf4 task assign`), whereas UI `apps/ui/src/app/words.ts` (`words.test.ts:382,422`) computes a `Try again` label for `Coverage::Blocked` too while withholding the button while `endUnconfirmed` / guard is active (`slots.test.tsx:616`, `terminals.test.tsx:1310`).
- **Shared per-task `told` bit (source-traced):** The ledger stores one durable `tasks.told` flag per task (reset only on coordinator/person action per SPEC:473), shared across refusal-held notifications for that task rather than per-coverage-transition bits.
- **Process cleanup boundary:** t2 claims process cleanup **only** from observed test assertions and fixture guarantees (`ControlledPane::assert_ended()` verifying `tree::end` returns `Ending::Nothing` + `wait_reaped()`, `Ends::drop` checking zero surviving spawned children, and `Scene::drop` stopping scripted test hosts), and infers nothing beyond those observed checks.

---

## 6. Unverified Items, Explicit Gaps & Cleanup

1. **Excluded gates (per board rules):** `sh scripts/check.sh`, `sh scripts/check-bindings.sh` (deletes tracked files and runs unfiltered), unfiltered `cargo test`, and `cf4/tests/role_matrix.rs` (general board roles; carries T-928 changes per Chief m-3092 / lead1 m-3341; integrated coverage deferred to T-975). Separate review **T-974 (r3)** and integrated offline suite **T-975 (t1)** are post-T-619 and not claimed here.
2. **Avoided hardcoded `../../target/test-scratch` tests:** `B/tests/delivery.rs` (`mod member_calls`, `mod links`), `B/tests/terminals.rs:636` callers, `B/views.rs:549`, `B/tests/counsel.rs:480`, `cf-host/src/proxy.rs:501`, `cf-host/src/server/tests.rs:46`, `cf4/src/member_mcp.rs:505`.
3. **No live provider, real harness, or Windows evidence:** All six harness checks use reduced synthetic fixtures (`fixture`). Live Pi retry timing vs `ERROR_STANDS = 2 s`, Claude Code honoring `autoContinueAtUsageLimit: false`, Codex live `codexErrorInfo`, `agy usage --json` live schema, Muse `muse usage`, and Windows stop/relaunch gating remain unverified.
4. **TI-11 safety-stop slot:** Comment-only placeholder at `crates/cf-host/src/board/failover.rs:509–513` (deferred to alpha.31); not implemented or certified.
5. **QM-A27 visual render:** Supplied separately in `proofs/QUOTA/display.md` (fe2 T-1002 macOS WebKit render, examined by lead1); t2 verified mounted functional/CSS-rule tests and matching 17-path UI hash only, without rendering or viewing PNGs.
6. **Exceptional DB cleanup/rollback failure risks & non-Unix relaunch gating:** Source-traced only per SPEC.
7. **Cleanup:**
   - T-1004 private scratch `<REPO>/target/t2q14` was removed (`rm -rf target/t2q14`) and verified absent.
   - T-1010 private scratch `<REPO>/target/t2q14b` was removed (`rm -rf target/t2q14b`) and verified absent (`[ ! -e target/t2q14b ]`). No other `target/` entries or siblings were inspected or touched.
