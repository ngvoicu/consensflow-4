# CF4-07 — What ConsensFlow 4 carries from ConsensFlow 3

Read-only audit of the ConsensFlow 3 repository `~/Projects/ngvoicu/consensflow`, commit `ddbf936b272a8bd8307ba7e3acebffac5ce283d6` (version `3.0.7-alpha.5`), for the chief and the owner. Nothing was built, run or cloned; no harness home, `~/.consensflow` or login was opened. First commit of this repository: **`06a8671`**.

Marks: **[doc]** a document (the spec, a role text, a web page); **[src]** the CF3 source at a file and line; **[probe]** something I ran offline (a census, a SQLite probe); **[inf]** my inference. Method and scripts: `proofs/CF4-07/method/` (re-run with `python3 -I`).

## 0. Decisions needed, and where "carry half" does not hold

**Short verdict.** By lines, about half of the Rust survives: **123,273 of 235,673 code lines (52%)** and **264,545 of 547,048 test lines (48%)** in the crates and tools [probe: census, one table in §1]. But only nine crates and tools carry *untouched*, which is **43,062 code lines (18%) and 81,788 test lines (15%)**. The rest of the "kept" half is cut open, rewired or must be rewritten around it. "Carry half" does not hold in these places:

1. **The engine's tests do not carry as code.** cf-engine has 91,939 test lines. Every dispatcher test is built on `cf_engine::testing::Context`, which holds the fake window (adapter 1,546 lines, window 601, context 583, host 554 and more: 5,559 lines in all) [src: `crates/cf-engine/src/testing/`]. By a token probe over the test functions: **26,210 lines test reader behaviour only (cut), 5,950 lines never touch a window (carry as they are), 54,220 lines are board rules written on the old fake (carry as the specification, rewrite onto a member-contract fake)** [probe: `method/enginetests.py`; the reader token list is generous, so 26,210 is an upper bound]. This is the largest single rewrite, larger than the page.
2. **The page is not carried.** `app/ui` 12,767 first-party lines (JS 10,918, CSS 1,403, HTML 446) and `app/tests` 26,040 lines of Playwright are left; that is CF4-08's work [probe]. The vendored xterm.js (345 KB) and mermaid are not counted.
3. **cf-engine, cf-daemon and `cf` are tied to cf-harness**, and cf-harness is 77% cut (25,931 of 33,873 code lines, 67,472 of 82,470 test lines). Its other 23% is what the carried crates import: `admin`, `detect`, `seams`, `prepare`, `records`, `role`, `token`, `launch_files`, `specmint`, the per-harness `models` and `paths` [src: `crates/cf-daemon` uses `cf_harness::{admin::HarnessAdmin, detect, seams, records, prepare, contract::{Adapter, Work}, bundled_specmint, sweep_launches, forget_kept, pi::PiAdapter, codex::computer_use}`; `cf` has 7 references to `cf_harness` and 1 to `cf_codex_session`]. So cf-harness is "carried with a cut, and the crate boundary redrawn", not "left".
4. **Board rules take reader outputs as inputs.** Eight engine modules (2,216 lines) are board rules whose input today is a screen or record reading: `never_began`, `at_work`, `resumed_at_work`, `taken_back`, `in_flight`, `background`, `ownership`, `stalls`. They carry only if the member contract gives the same fact as an event (§3 lists seven that it lacks today).
5. **Three pane-host parts are not screen reads** and need an owner's call (D2): `cf-panes/background` (1,464 lines) and `pty/turn` (401) read the process table, not a screen; `tcc` (703) reads macOS permission dialogs. They exist for the turn-end hold "a turn ends nothing it left running" [src: `crates/cf-engine/src/background.rs` head: the chief's decision of 2026-10-21]. Cutting them removes a rule the board has today.
6. **Windows has no in-app update in 3.0.7**, and its files carry no Authenticode signature, so the spec's "3.0.7 updates to 4 through the updater on the Mac and Windows" does not hold as written for Windows (§6).
7. **Releases of 4 must be published in `ngvoicu/consensflow`.** 3.0.7's updater refuses any download URL not on `github.com/ngvoicu/consensflow/releases/download/v{version}/…` [src: `app/src-tauri/src/updates.rs`, `validate_release`]; the new local repository has no remote (§6).
8. **The ledger opens in 4 with no migration, but any new one stops 3.0.7 from opening it**, and no backup code exists (§5).
9. **121,539 lines of plants** (mutation tests, `tests/plants/*.toml`): 6,639 lines are plants whose every run goes through the rig, and by edits about 47,463 lines edit left code; about 74,076 edit kept code [probe].
10. **The "22k" for cf-panes is by the file rule** and counts test lines that sit in code files; with tests apart cf-panes is 12,830 code and 22,599 test lines [probe]. The chief's other file-rule figures check out exactly (cf-engine 30,056 / 89,695, cf-ledger 24,562, cf-harness 41,146); cf-daemon is 16,344 by my count against 16,502, cf-panes 22,055 against 22,134; `cf-board` and `cf-portable` were not in the list.

**Decisions for the chief or owner**

- **D1. Engine tests.** Rewrite the 54,220 board-rule test lines onto a new fake that implements the member contract (recommended: the lines are the specification of the board; the Node-trace comparisons in `tests/dispatcher` 71,351 lines and `tests/traces` 24,642 golden lines were not read). Alternative: keep the old fake and an adapter over it, which keeps a window contract alive in the test tree against the CI rule.
- **D2. `background`, `tcc`, process-table reading.** Carry as board facilities (the turn-end hold needs "background work pending" as a member-contract signal, which no connection proof so far reports as an event), or cut with the hold rule and say the rule is gone.
- **D3. Where 4 publishes and how Windows updates.** Same repository `ngvoicu/consensflow` with `4.0.0-alpha.N` tags (3.0.7-alpha.5 accepts `alpha` and plain versions); and either accept that Windows users install 4 by hand (the page shows the release), or build in-app install for Windows in 3.0.8 first.
- **D4. Ledger.** Copy the ledger beside itself before 4's first migration, or say there is no way back to 3.0.7.
- **D5. Terminal drawing.** Option A in §4 (the vendored xterm.js behind a thin Rust binding) needs a page that runs as wasm in the webview, not a native renderer.
- **D6. cf-harness's new boundary** (a crate of the kept modules with no `Window`), and whether `cf-codex-session` (3,971 / 8,155 lines; the spec calls it the starting point of CF4-01) is lifted into the new Codex connection.
- **D7. `skill/core/*.md` rewording** (window, screen, typed): the role texts are the staff's whole instructions.

## 1. Q1 — The carry table

One table. Code and tests apart; every Rust row's kept + cut + left equals its census (asserted in `method/assemble.py`). "Left" = exists to read a screen, type or paste into one, read a harness's record files in place of a connection, or test those on live terminals. Cut figures for cf-proto, the mixed engine modules, cf-panes' `pty.rs` and handlers, cf-daemon, `cf` and app/src-tauri are **[inf]** (by item and function, not by counted line); the pure-module cuts are counted.

| row | verdict | code kept | code cut | code left | tests kept | tests cut | tests left |
|---|---|--:|--:|--:|--:|--:|--:|
| cf-base | carried as is | 4,672 | 0 | 0 | 4,390 | 0 | 0 |
| cf-board | carried as is | 597 | 0 | 0 | 643 | 0 | 0 |
| cf-bridge | carried as is | 2,774 | 0 | 0 | 5,431 | 0 | 0 |
| cf-process | carried as is | 4,586 | 0 | 0 | 6,684 | 0 | 0 |
| cf-launcher | carried as is | 1,234 | 0 | 0 | 3,333 | 0 | 0 |
| cf-portable | carried as is | 403 | 0 | 0 | 1,085 | 0 | 0 |
| cf-ledger | carried as is | 22,625 | 0 | 0 | 43,176 | 0 | 0 |
| cf-proto | carried, cut | 2,503 | 715 | 0 | 1,356 | 579 | 0 |
| cf-harness | carried, cut (77% cut) | 7,942 | 25,931 | 0 | 14,998 | 67,472 | 0 |
| cf-engine | carried, cut | 19,964 | 7,848 | 0 | 60,170 | 31,769 | 0 |
| cf-panes | carried, cut | 7,110 | 5,720 | 0 | 10,761 | 11,838 | 0 |
| cf-daemon | carried, cut | 11,348 | 467 | 0 | 33,392 | 3,845 | 0 |
| cf | carried, cut | 3,147 | 104 | 0 | 10,456 | 118 | 0 |
| cf-codex-session | left (start of CF4-01) | 0 | 0 | 3,971 | 0 | 0 | 8,155 |
| cf-e2e | left | 0 | 0 | 44,350 | 0 | 0 | 129,835 |
| cf-evals | left | 0 | 0 | 21,711 | 0 | 0 | 25,504 |
| cf-publish | carried as is | 2,860 | 0 | 0 | 10,035 | 0 | 0 |
| cf-release | carried as is | 3,311 | 0 | 0 | 7,011 | 0 | 0 |
| xtask | carried, cut | 22,776 | 1,333 | 0 | 43,222 | 2,988 | 0 |
| app/src-tauri | carried, cut | 5,421 | 250 | 0 | 8,402 | 400 | 0 |
| app/ui (page: JS 10,918, CSS 1,403, HTML 446) | left (rewritten as a Rust page, CF4-08) | 0 | 0 | 12,767 | 0 | 0 | 0 |
| app/tests (Playwright, JS) | left | 0 | 0 | 0 | 0 | 0 | 26,040 |
| app/scripts | left [not read] | 0 | 0 | 693 | 0 | 0 | 0 |
| app/feeds.json, tauri*.conf.json, brand/ | carried as is | 0 | 0 | 0 | 0 | 0 | 0 |
| tests/plants (TOML) | carried where it edits kept code (74,076); left where it edits left code (47,463) | 0 | 0 | 0 | 74,076 | 0 | 47,463 |
| tests/*.mjs (install, signature, to-site, specs folder, selftests, helpers) | carried as is | 0 | 0 | 0 | 4,875 | 0 | 0 |
| tests/*.mjs (pi-extension, pi-message, board-ui, file-drop, windows-smoke-page) | left | 0 | 0 | 0 | 0 | 0 | 2,203 |
| tests/fixtures (ledgers 4,650, install 1,959, other 56) | carried (ledger rows feed the ledger-opening probe) | 0 | 0 | 0 | 6,665 | 0 | 0 |
| tests/engine (fixtures) | left with the engine traces [not read] | 0 | 0 | 0 | 0 | 0 | 3,615 |
| install/ (install.sh, install.ps1, kit, check-signature, real-install, to-site) | carried as is | 2,551 | 0 | 0 | 0 | 0 | 0 |
| skill/ (core 592, specmint 11,354) | carried; core reworded (window words) | 11,946 | 0 | 0 | 0 | 0 | 0 |
| hosts/pi-extension | left (Pi delivery by extension folders) | 0 | 0 | 631 | 0 | 0 | 0 |
| evals/ (reports, fixtures, logs: data) | left [not read] | 0 | 0 | 716,453 | 0 | 0 | 0 |
| .github/workflows (ci, release, installers, windows-build) | carried; ci.yml shards name rig suites [not read in full] | 1,334 | 0 | 0 | 0 | 0 | 0 |
| tools/probes (Python, harness probes), tools/*.py goldens movers, under-load | left [not read] | 0 | 0 | 3,278 | 0 | 0 | 0 |
| **Rust crates and tools, total** | | **123,273** | **42,368** | **70,032** | **264,545** | **119,009** | **163,494** |
| **Everything counted (evals data excluded)** | | | | | | | |
| **all rows without the evals data** | | **139,104** | **42,368** | **87,401** | **350,161** | **119,009** | **242,815** |

Read the totals as follows. "Rust crates and tools" is the first 20 rows. Counted tests are every test line in those crates: files in `tests/` and `testing/`, `#[cfg(test)]` files, and inline test modules (`method/README.md`). The rows after xtask are not Rust. `evals/` (716,453 lines of real-run reports and logs) is data of past runs: left and not read. Totals "without the evals data" add the folders below xtask.

**What a carried crate depends on that is left** [src, grep of `Cargo.toml` and `use` lines]:

| Carried | Depends on (left or cut) |
|---|---|
| cf-base, cf-board, cf-bridge, cf-process, cf-launcher, cf-portable, cf-ledger, cf-publish, cf-release | nothing left [probe: no `cf_harness`, `cf_engine`, `cf_panes`, `cf_e2e`, `cf_evals`, `cf_codex_session` reference]. `cf-portable` names `conpty.dll`, `OpenConsole.exe` in its payload (`crates/cf-portable/src/pack.rs:15-21`): the showing half stays (§4). `cf-launcher/src/wiring.rs:129` names the shim `Contents/Resources/cli/bin/cf`: stays (§6). |
| cf-proto | 715 code lines of reader types (`panes.rs`: `SCREEN_QUIET_MS`, `HumanInput`, `HumanWrite`, `TAIL_LINES`, `word_tail`, `Servers`, `MarkRequest`, `BackgroundProcess`, `TccPrompt`, `SnapshotRequest`, `SilentPaste`; `codex.rs`: the 245-line broker wire) are cut; `PaneExit`, `CLOSE_GRACE` stay. |
| cf-harness | the kept modules need no `Window`; everything that implements or tests `contract.rs` (1,400 lines), the five adapters' records, dialog, trust, input-box, pane and compacting readers, wire logs, hooks and the `tests/launch` suite (15,224 lines) is cut. |
| cf-engine | `cf_harness::contract` (`Window`, `Adapter`, `Records`, `PaneHost`) in 28 of its 91 source files [probe: grep for `cf_harness::contract`; 32 with test files]; replaced by the member contract of §3. |
| cf-panes | its show half (`pty`, `conpty`, `close`, `output_end`, `owed`, `output_hub`, `input_queue`, `job_object`, `process_tree`, `ended`, `validation`, `headless`, `bin`, and the open / input / reply / ack / kill / list / exit pane handlers: 7,110 code lines, 10,761 test lines) depends on nothing left. |
| cf-daemon | `cf_harness` (list above) and `cf_engine::{runtime, seams::Adapters, Context}`; `host.rs` (467 lines) and its tests (1,251) and the Node-order executor tests (`contract`, 2,594) are cut [derived: file and module spans]. |
| `cf` | `hook.rs` (99 code, 118 test lines) and the `codex_session` entry (about 5 lines) are cut. |
| xtask | Cargo dependencies are only cf-base, cf-process, cf-portable, cf-release, cf-publish. But `smoke`, `suites` and `plants/runs` **name cf-e2e suites as strings**; the kept module `updater_smoke` (6,613 / 7,828) is mostly packaging and builds the old release from a tag. Cut: `live` 321, `screen` 73, `stops` 114, `scrub_transcript` 257, `scrub_muse_session` 266, `departures` 40, `unreachable_pub` 162, `evals` 100, plus `tests/live_app` 821 and `tests/drivers` 578 test lines. |
| app/src-tauri | `cf_panes` in `runtime.rs` (12 uses), `commands.rs` (13), `daemon.rs` (12), `updates.rs` (4): `InputArbiter`, privacy watch, headless wiring, `InputQueue`, `OutputHub`, `PaneTable`, `register_fenced_pane_handlers`. Only the arbiter and privacy uses go. |
| cf-evals | all of it runs on cf-e2e; `measure`, `ledger_file`, `plan`, `chiefs` (2,719 lines) read ledgers and could lift. |

`tests/fixtures/ledgers/*.sql` (27 files, 4,650 lines) are frozen ledger rows that `cf-evals/src/ledger_file.rs` loads into a fresh ledger [src]; they carry and feed the opening probe of §5. There is no real 3.0.7 ledger file in the repository.

## 2. Q2 — The engine, sorted

`crates/cf-engine/src` is 27,812 code lines in 91 source files (41 at the top). **Reader's = what exists to read a screen, type, paste or read a record file; board's = rules about tasks, messages, roles and people that stay true if the member is a connection.** A module's head comment decides it where I did not read every function [src: doc heads of `shown`, `arrival`, `never_began`, `at_work`, `resumed_at_work`, `taken_back`, `in_flight`, `unstarted`, `background`, `ownership`, `stalls`, `resume`].

| Group | Modules (code lines) | Total | Verdict |
|---|---|--:|---|
| Reader's, whole | `shown` + `shown/*` 2,216, `arrival` 1,214, `pacing` 523, `privacy` 432, `host` 88 | 4,473 | cut [src] |
| Mixed, line inside the module | `trust` 955, `dialogs` 511, `stops` 1,099, `deliveries` 2,174, `windows` 2,152, `dispatcher` 2,057, `turn_end` family 2,691, `delivery_text` 510, `unstarted` 401 | 12,550 | 3,375 cut [inf], 9,175 kept |
| Board rule, reader input rewired | `never_began` 380, `at_work` 232, `resumed_at_work` 272, `taken_back` 69, `in_flight` 465, `background` 385, `ownership` 271, `stalls` 142 | 2,216 | kept; input is an event (§3) |
| Board's, plain | `scheduler` 1,676, `role_change` 1,279, `handoff` 942, `runtime` 816, `roles` 607, `resume` 487, `chief_switch` 392, `seams` 375, `image_facts` 354, `role_news` 330, `chief_model` 327, `steps` 247, `transcripts` 166, `specs` 136, `computer_use` 129, `startup` 74, `lib` 70, `record` 69, `wake_ups` 60, `bin` 37 | 8,573 | kept |
| | | 27,812 | **7,848 cut, 19,964 kept** |

**Where the line runs in the mixed modules** [inf: by function, not counted line by line]:

- `trust` (≈815 of 955 cut): reading the "do you trust this folder" screen and answering it; the `tell_*` notes (≈140) are board notes and stay. In 4 trust is the connection's own permission/trust event.
- `dialogs` (≈450 of 511): recognising a dialog on screen and the safe decline; the note to the person stays.
- `stops` (≈415 of 1,099): the Escape rounds and "did it stop" screen reads; the stop sequence, the cancel rule and what the requester is told stay (stop becomes `turn/interrupt`-like, §3).
- `deliveries` (≈570 of 2,174): the paste, the admission wait, the arrival retry; the message state machine (queued, delivering, delivered, read, gated, failed, cancelled) stays.
- `windows` (≈175 of 2,152): the open and close handshake of a pane; the table of which window is whose stays and is named "sessions".
- `dispatcher` (≈100 of 2,057), `turn_end` (≈450 of its 2,691: the screen-based settle and "at prompt" checks; the asks, earlier-turns, finish and paused rules stay), `delivery_text` (≈150 of 510: the words about typing and pasting), `unstarted` (≈250 of 401: asks the pane host for the dead window's screen; the failure note stays and takes the connection's error text).

**Engine tests, three piles** [probe, over the 84,325 lines of test files; `src/testing` 5,559 and inline test modules 2,055 are counted apart]:

| Pile | Lines | Verdict |
|---|--:|---|
| Reader only (screen, paste, dialog, trust, input box, header, tcc, privacy tokens in the test) | 26,210 (upper bound) | cut with the reader |
| Board rule on the old fake, plus its shared helpers and fixtures | 31,146 + 21,019 + inline 2,055 = 54,220 | carry as specification, rewrite onto a member fake |
| No window at all | 5,950 | carry as is |
| The old fake (`src/testing`) | 5,559 | cut, replaced by the new fake |

Trace mentions in the test files (`trace`, `departure`, `golden`): reader 574, board 460, none 145 lines [probe]. `tests/dispatcher` (142 files, 71,351 lines) and `tests/traces` (181 files) compare against Node-era traces; I did not read their bodies, so D1 should be reconsidered after one is opened.

## 3. Q3 — The member contract against the CF3 `Window` contract

**CF3** (`crates/cf-harness/src/contract.rs`, 1,400 lines) [src]: `Adapter` (line 37: launch preparation, resumable, models, last used, model switch, model gone, interrupt keys, servers, `FirstMessage` Opened | Delivered at 290, `Input` Channel | Pasted at 305, `silent_paste`, specmint), `Window` (596: screen predicates `trusts`, `shows_prompt`, `box_read_empty`, `ready_sign`, `compacting`, `dialog_sign`, `dialog_identity`, `safe_decline`, `unsent_words`, `human_input`, `ready_while_drawing`, `idle_word`, `at_work`, `recheck`, `kept_commands`, `input_box`; `deliver` → `Admission` (981) Admitted{queued} | Refused | Busy | Uncertain; `observe` → `Observed` (1002) with `reading`, `settled`, `over`, `waiting`, `failed`, `quota`, `switched`, `unnamed`, `took_back`, `at_prompt`, `shared`, `begun`), `PaneHost` (859), `Records` (1275: `look`, `last_call`, `has_transcript`, `transcript_boundary`, `took`, `turn_cut`).

**The new contract** (what the board needs; connection facts are from the other proofs' tables CF4-01 to CF4-04, which I read only by their row lines, not whole):

| Operation | Gives | Replaces in CF3 | Connection facts |
|---|---|---|---|
| `start(role, model, folder, our MCP, cf env, resume id?)` → session | session id, resumable | `Adapter` launch prep, `first_message`, `input` kinds, `silent_paste` | Codex `thread/start`/`thread/resume`; Claude `--resume`; Pi `--session`; Muse `session/resume`; Devin ACP load [doc: CF4-01 to CF4-04] |
| `give(text, images, queue or steer)` → receipt (turn id, or queued) | proof the message was taken | `deliver` → `Admission` (Busy goes: we choose queue or steer; Uncertain becomes "connection died before the receipt") | Codex `turn/start`; Claude `SDKUserMessage`; Pi `prompt`; Muse `turn/start`; Devin ACP prompt [doc] |
| `steer(turn, text)` | stale-turn refusal | the typed-while-at-work path | Codex `turn/steer`; Claude `priority: next`; Pi `steer`; Muse `turn/steer`; Devin `midTurnPrompts` [doc] |
| `stop(turn)` → ends with an end-of-turn event "interrupted" | the still-queued list | `Interrupt` keys, Escape rounds, `took_back` | Codex `turn/interrupt`; Claude `interrupt` with `still_queued`; Muse `retract` [doc] |
| `answer(question id, answer)` | | the question door (`crates/cf-board/src/door.rs`, `GET/POST /api/questions`) and `cf hook` | Claude `can_use_tool`; Muse `approval/request`, `userInput/request` [doc] |
| `events` stream | `text`, `tool call`, `file change`, `question`, `permission`, `compaction`, `error`, `end of turn` | `Observed` and `Records` (all of `over`, `failed`, `quota`, `waiting`, `begun`, `took`, transcript copy) | all four expose streams [doc] |
| `close(session)` | | window close, `PaneHost` | |
| result = a branch | the task's branch / worktree | nothing: the ledger has no branch or worktree column [probe: grep of the migrations and `schema.rs`] | not a member's operation: the board holds it (spec) |

The screen predicates, `human_input`, `unsent_words`, `recheck`, `at_prompt`, `settled`, `reading`, `shared`, `unnamed` have no equivalent: they exist because a screen must be read.

**Seven things board rules need that the list above does not yet give** [src: the rules in §2 that read them; inf for the mapping]:

1. Proof that a message was taken into a turn (`took`; the ledger `receipt`, `never_began`, `taken_back`): needs a turn-start event naming the message (a receipt with turn id; for Claude Code that would need `--replay-user-messages`, which CF4-02 lists among its flags [inf]).
2. Background work pending at end of turn (monitors, commands, agents): `turn_end`, `ownership`, `background`. No proof so far reports it as an event.
3. Quota and refusal with a reset time, plus kinds busy, model gone, account unavailable (`Observed.quota`, `Held`, `NoDefault`).
4. Compaction events and the compaction-size setting (`CompactionWord`, `at_work`).
5. Model, effort, default, last-used and listing (`Used`, `models`, `last_used`, `model_switch`, `model_gone`, `model_list`).
6. Session id, resumable flag and resume-with-role (Codex keeps its first instructions) — `resume`, `stalls`, `cf task add --after`.
7. Transcript items as events for the ledger copy (§5's `transcript*` tables), a steer-capability flag per connection, images.

## 4. Q4 — Showing a terminal without reading one

**What is the showing half today** [src]: in cf-panes, `pty.rs` core (≈1,610 code lines), `pty/conpty` 1,135, `close`, `output_end`, `owed`, `output_hub`, `input_queue` 463, `job_object` 725, `process_tree` ≈1,438, `ended`, `validation`, `headless`, `bin`, `lib` (7,110 lines, 10,761 tests). Windows: `conpty.dll`, `OpenConsole.exe`, `OpenConsole-LICENSE.txt` in `app/src-tauri/tauri.windows.conf.json:14-16` and the portable payload (`cf-portable/src/pack.rs:15-21`, footer tag `CFPAYLD1`). The page: `app/ui/term.js` (300 lines: xterm `Terminal` + `FitAddon`, `attachCustomKeyEventHandler`, the Shift+Enter one-byte `\n` rule, `onData`, `onResize`, a ResizeObserver, a resize settle), `terminal-link.js` 177, `core/terminals.js` 562, and the vendored xterm.js (345,460 bytes) and `xterm.css`.

**What is cut:** `arbiter` (1,201: who types now), `screen` (1,087: `grid` 680 and `parser` 234, a readable screen of ours), `pty/turn`, `background`, `tcc`, `privacy`, `alerts`, `cygwin`, `pty/holding`, and the paste, snapshot, typed and mark handlers. The spec's CI rule is "no screen reader and no paste path" [doc: SPEC lines 90-91, 108-111]; the chief's terminal is "shown and never read" (SPEC lines 19-21).

**One internal API goes with the arbiter.** `term.js:127-132` uses xterm's internal `terminal._core.coreService.onUserInput` to tell human key presses from the terminal's own replies. That exists so that the arbiter can tell whether a person is typing before a board message is pasted. With no paste path, human keys and replies go to the pty unchanged, so the distinction is not needed and the page stops depending on an xterm internal [inf].

**Options for drawing the terminal in a Rust page** (the spec's open question: "what draws the chief's terminal without JavaScript of ours" [doc: SPEC]):

| Option | What it is | Against the CI rule and the needs | Verdict |
|---|---|---|---|
| **A. xterm.js, vendored unchanged, behind a thin `wasm-bindgen` binding of ours** | the 345 KB file stays; a Rust component creates it, writes pty bytes, receives `onData` and `onResize`, fits, sets the Shift+Enter handler (about 15 calls) | No screen reader of ours as long as the binding never touches `terminal.buffer` or a serialize addon (checkable by a grep in CI). Selection, IME, links and resize are xterm's known behaviours. We write the Shift+Enter and resize-settle rules in Rust (≈100-150 lines [inf]). | **recommended** |
| B. ghostty-web (`coder/ghostty-web`) behind the same binding | Ghostty's parser compiled to WASM with an xterm.js-compatible API; third-party reports of about 404 KB of WASM [web: search summaries, not the README] | same as A; the API claim, selection, IME and Windows conpty output are unproven | the swap if a live run shows A unsuitable |
| C. A Rust emulator (`wezterm-term`, `alacritty_terminal`, `vt100`) in wasm with our own renderer | native crates; no ready wasm terminal page found for Dioxus or Leptos [web: search summaries] | a terminal grid in our code **is** a readable screen, like the `screen/grid` being cut; selection, IME, links, scrollback to build | rejected |
| D. The host emulates and sends cell diffs | | a screen reader in the host | rejected |

`xterm-js-rs` (Rust bindings to xterm.js) was last updated 2021-11-15 [web: search summary]: stale, so the binding is ours. Others found and not assessed: `retroglyph-terminal-wasm`, `workflow-terminal`, `tui-lipan`, `AppCUI-rs`, Rio's `librio`, `wterm` (Vercel Labs). The web facts come from search results, not from the projects' READMEs or code.

**Dioxus or Leptos:** both can own a DOM node and call into JS through `web-sys` and `wasm-bindgen` [inf: not probed]; option A holds for either **if the page runs as wasm in the webview**. A native Dioxus renderer with no webview leaves only C and D. That is decision D5.

## 5. Q5 — The ledger

[src] `crates/cf-ledger/src/schema.rs`: `MIGRATIONS: [&str; 37]`, `SCHEMA_VERSION = MIGRATIONS.len()` (line 55) = 37; `PRAGMA user_version`; each migration runs in one transaction with `foreign_key_check`; each is pinned by a SHA-256; a file newer than the build is refused `ledger-newer` (`schema.rs:65,353`; `ledger.rs:71`). `migrations/dropped.json` lists three dropped columns (13 `project.resume_on_start`, 31 `participant.tier_chosen`, 34 `project.claude_compaction` → `compaction`). I built `ledger37.db` offline from the 37 files with sqlite3 3.54.0 and read its schema [probe].

**Opening a 3.0.7 ledger in 4.** If 4 keeps the same 37 migrations it opens a 3.0.7 ledger as it is. Any 0038 makes 3.0.7 refuse that ledger from then on. I found no backup code in `cf-ledger/src`. **Decision D4.**

**Reader- and pane-fed columns** [probe, with the migration that added each]:

| Column or table | Meaning today | In 4 |
|---|---|---|
| `message.state = 'delivering'`, `handed_at` (0022), `pasted_into` (0023), `attempts` | typed into a window and waiting for proof of arrival | no new rows; see the settle below. A trigger `message_pasted_into_settled` clears `pasted_into` when the state leaves `delivering` |
| `message.receipt` (0001, 0006) | arrival proof read from the screen or record | becomes the turn-start receipt |
| `message.carried_by`, `claimed_at`, `door_closed_at` | the question door | stays |
| `conversation.program_gone` (0024) | the host proved the last window's program gone | stays meaningful |
| `task.stop_seq` (0011) | stop sequence | stays |
| `transcript`, `transcript_head`, `transcript_part`, `transcript_diff`, `drawn_only` and `detail` (0032) | the copy filled by the record readers (kinds prompt, text, thinking, tool, compaction, notice) | filled from events: text, tool call, compaction map; `drawn_only` means "only on the screen" and loses its meaning |
| `participant.gone_model`, `launched_model`, `needs_edit`, `model_list` | model facts | stay; filled by connections |

`harness TEXT NOT NULL` has no enumeration, so a new connection kind fits with no migration (`UNIQUE (harness, native_session)`). CHECK constraints enumerate `message.kind` (task, result, question, answer, note), `message.state` (queued, delivering, delivered, read, gated, failed, cancelled), `participant.role` (11 roles), tier, `program_gone`, `needs_edit`, `compaction`, project state and `specs_variant`: **a new message state or kind needs a table rebuild** (the 0012 and 0037 pattern).

**What 4's start does with rows left `delivering` by a 3.0.7 process.** 3.0.7's own start settles them by reading the window's copy and the harness record (`arrival.rs`: `take_unproven`, `unproven_notes`; `in_flight.rs`) and the ledger already settles stranded rows on open (`release_stranded`, `reconcile_released`, `ledger.rs:102-103`) [src]. 4 has no reader for them. The rule I propose [inf]: a `delivering` row with `handed_at` set counts as taken, unproven (the requester gets the same kind of note as the "arrived unproven" case), and one without `handed_at` goes back to queued. That is the real content of an 0038, if there is one; other candidates (a per-task branch and worktree, a connection kind) add columns, nothing existing.

## 6. Q6 — The update path

**Lead: the macOS update works for 4; the Windows update does not exist today.** [src: `app/src-tauri/src/updates.rs`]

- **Feeds.** `Channel` is Alpha or Stable (`default_for`: a prerelease build is Alpha). The endpoint is `https://github.com/ngvoicu/consensflow/releases/download/{feed-alpha|feed-stable}/latest.json` (lines 24-30). `accepts()` (43-47): no build metadata; a plain version is accepted; the alpha channel also accepts a prerelease whose first part is `alpha`. So 3.0.7-alpha.5 accepts `4.0.0-alpha.N` and `4.0.0`; the stable channel only plain versions; `beta` and `rc` are refused.
- **`validate_release` (from line 721).** The version must be newer and canonical; notes at most 64 KiB; a `pub_date`; the URL must be https `github.com`, path `/ngvoicu/consensflow/releases/download/v{version}/<file>`, ending `.app.tar.gz`, the file name containing the version, characters `[A-Za-z0-9._-]`; a non-empty signature. The updater key is a minisign public key in `app/src-tauri/tauri.conf.json:64` (key id A69E4E8DC43AADE2), `createUpdaterArtifacts: false`, macOS minimum 13.5. 4 must be signed with the key whose public half is in 3.0.7.
- **Windows.** `INSTALLS_IN_APP = cfg!(target_os = "macos")` (`updates.rs:97`): Windows only finds the release and shows the page (`ui/updates.js:316`). The feed holds only `darwin-aarch64` (`tools/cf-release/src/update/feed.rs:64`), and `.github/workflows/release.yml:359` says the Windows files carry no Authenticode signature. The spec's "3.0.7 updates to 4 through the updater on the Mac and Windows" does not hold for Windows (D3).
- **The bundle path that stays.** `update_install.rs` requires `Contents/Resources/cli/bin/cf` in the new app (line 64) and cleans old Node files (199-202); `cf-launcher/src/wiring.rs:129` makes shims that name `…/X.app/Contents/Resources/cli/bin/cf`. 4 must keep that path or the existing shims break. The updater refuses to install while `runtime.panes.update_blockers()` is not empty.
- **Identity.** `tauri.conf.json`: `dev.ngvoicu.consensflow.local`; `tauri.release.conf.json`: `dev.ngvoicu.consensflow`. Keep the release identifier so that 4 is the same app to macOS.
- **Precedent.** `app/feeds.json` has a bridge release `3.0.0-alpha.81` and legacy feeds `update-alpha`, `update-stable` pinned for old apps: a one-time bridge release is how a past flip was done.
- **Pipeline.** `.github/workflows/release.yml` (macOS runner: `cf-publish feeds`, `cf-release sign-mac`, `tauri signer sign`, `cf-release prepare-update`, `cf-publish feeds plan/publish`) and `windows-build.yml` carry over unchanged to a repository that holds the same files; they are in `tools/cf-publish` and `tools/cf-release`, which carry as they are. `xtask updater_smoke` builds the installed old release from a tag with a run-specific key (never the product's) and updates it, macOS only: it is the offline test of this path.

## 7. Q7 — `cf` commands that assume a window, pane or screen

Verbs [src: `crates/cf/src/board/mod.rs:260-269`, `board/usage.txt`]: `task` (add, list, get, done, accept, cancel, reopen, edit, pause, resume, finish), `inbox`, `note`, `ask`, `tell`, `answer`, `staff`, `history`, `whoami`, `help`; standalone `setup`, `doctor`, `ui`, `version`; and `hook <harness>` (claude, devin, muse question hooks) and `codex-session`.

| Verb | Words in its usage | In 4 |
|---|---|---|
| `cf` as a whole | line 1: "cf inside a ConsensFlow window" | "inside a member's session"; identity comes from env `CONSENSFLOW_URL` and `CONSENSFLOW_TOKEN` (plus participant and project) that the window was opened with (`cf-board/src/door.rs:38-39`) |
| `task add --after` | "window that did T-3" | the session that did T-3 (resume by id, with role) |
| `task get --transcript` | "what its window did" | the event copy |
| `task pause` | "agent stops and its window waits" | stop the turn, keep the session |
| `task resume` | "same window" | same session |
| `tell` | "stop T-3 and put this to its window" | stop, then give |
| `ask` | "chief asks the human in its own terminal" | the chief's terminal app is still shown, so the words stay for the chief |
| `ui` | "open the harnesses screen"; refuses inside a window | rename to connections; refuse inside a session |
| `hook <harness>` | the question hooks (99 lines) | left: the question event replaces them |
| `codex-session` | the Codex window supervisor | left (CF4-01 starts from it) |
| `add, list, done, accept, cancel, reopen, edit, finish, inbox, note, answer, staff, history, whoami, help, version` | no window word | carried as is |

`cf` also refuses writes where the cwd is Codex's memories folder (`cf_harness::background::refusal`) [src]: it stays if Codex keeps the folder. The role texts carry the window vocabulary: `skill/core/chief.md` (window ×32, screen ×4, terminal ×4, typed ×1), `staff.md` (window ×3, screen ×4 [designer screens], terminal ×2, "message … typed into this terminal", "pasted text", "type into other windows"), `shells.md` (window ×4): D7.

**Open and live-run-only:** whether `cf` run by a connection-started member inherits `CONSENSFLOW_TOKEN` from its environment, for each of the five connections [inf].

## 8. Live runs that would settle open points (at most three)

1. A Rust page (Leptos CSR or Dioxus web) hosting the vendored xterm.js through a `wasm-bindgen` binding and carrying a real chief's terminal over the pane host on the Mac and on Windows: resize, Shift+Enter, IME, selection, links, no `terminal.buffer` use. Settles §4 option A and D5. Also, from a connection-started member, `cf whoami` to settle the env-token question of §7.
2. Opening a real 3.0.7 ledger copy (the owner or chief provides it; I may not read `~/.consensflow`) with 4's migration set, and the settle of in-flight `delivering` rows. Settles §5.
3. `cargo xtask smoke-updater` style: a 3.0.7 build updating to a 4 candidate on the Mac, and the Windows no-in-app-install gap on a Windows machine. Settles §6.

## 9. What I did not read

`~/.consensflow`, any harness home, any real ledger; `bin/cf` (a 20 MB Mach-O in `bin/`, not tracked in git, not examined); `tools/probes` content (3,278 lines of Python probes), `tools/*.py` goldens movers, `app/scripts` bodies (693 lines); most of cf-e2e, cf-evals and xtask beyond headers and module lists; the bodies of `tests/*.mjs`, `tests/dispatcher`, `tests/traces`, `tests/engine`; `evals/` data; `.github` workflows beyond `release.yml` around line 359 and the steps named in §6; the primary pages of xterm.js, ghostty-web and the other terminal projects (web facts are search summaries); the connection proofs CF4-01 to CF4-05 beyond their table rows. Mixed-module cuts are by function span and module head, not per line; the figures marked [inf] can be off by a few hundred lines per module. The census counts every line, blank and comment lines included.
