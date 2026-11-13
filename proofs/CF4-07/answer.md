# CF4-07 — What ConsensFlow 4 carries from ConsensFlow 3

Read-only audit of the ConsensFlow 3 repository `~/Projects/ngvoicu/consensflow`, commit `ddbf936b272a8bd8307ba7e3acebffac5ce283d6` (version `3.0.7-alpha.5`), for the chief and the owner. Nothing was built, run or cloned; no harness home, `~/.consensflow` or login was opened. First commit of this repository: **`06a8671`**.

Marks: **[doc]** a document (the spec, a role text, a web page); **[src]** the CF3 source at a file and line; **[probe]** something I ran offline (a census, a SQLite probe); **[inf]** my inference. Method and scripts: `proofs/CF4-07/method/` (re-run with `python3 -I`).

## 0. Decisions needed, and where "carry half" does not hold

**Short verdict.** By lines, about half of the Rust survives the cut: **123,273 of 235,673 code lines (52%)** and **263,387 of 547,048 test lines (48%)** in the crates and tools [probe: census, one table in §1]. Two things shrink that. Only nine crates and tools carry *untouched*: **43,062 code lines (18%) and 81,788 test lines (15%)**. And of the kept tests, **60,968 lines stand on a fake or on the window contract and must be rewired** (54,220 in cf-engine, by a token probe; 6,385 in cf-daemon and 363 in `cf`, counted by file, so an upper bound), which leaves **202,419 test lines (37%)** that survive as they are. "Carry half" does not hold in these places:

1. **The engine's tests do not carry as code.** cf-engine has 91,939 test lines. Every dispatcher test is built on `cf_engine::testing::Context`, which holds the fake window (adapter 1,546 lines, window 601, context 583, host 554 and more: 5,559 lines in all) [src: `crates/cf-engine/src/testing/`]. By a token probe over the test functions: **26,210 lines test reader behaviour only (cut), 5,950 lines never touch a window (carry as they are), 54,220 lines are board rules written on the old fake (carry as the specification, rewrite onto a member-contract fake)** [probe: `method/enginetests.py`; the reader token list is generous, so 26,210 is an upper bound]. `tests/dispatcher/main.rs:1-5` says the ported tests are each held to the Node trace of the same test, so a further point is whether 4 keeps comparing with Node-era traces (D1). This is the largest single rewrite, larger than the page.
2. **The page is not carried.** `app/ui` 12,767 first-party lines (JS 10,918, CSS 1,403, HTML 446) and `app/tests` 26,040 lines of Playwright are left; that is CF4-08's work [probe]. The vendored xterm.js (345 KB) and mermaid are not counted.
3. **cf-engine, cf-daemon and `cf` are tied to cf-harness**, and cf-harness is 77% cut (25,931 of 33,873 code lines, 67,472 of 82,470 test lines). Its other 23% is what the carried crates import: `admin`, `detect`, `seams`, `prepare`, `role`, `token`, `launch_files`, `specmint`, the per-harness `models` and `paths`, and **the launch-preparation half of `contract.rs`** (`Adapter`, `Launch`, `LaunchId`, `Skill`, `Specs`, `Work`, `NoDefault`), which the kept modules import [probe: grep of `contract::` in `admin.rs`, `seams/`, `shared/{role,net,launch_files,child,specmint}`, the `models` files]; they also import `Records`, `PaneHost` and `NOT_ADMITTED`, which are on the cut side, so the "kept 23%" is itself rewired. cf-daemon imports cut modules too: `records`, `pi::PiAdapter`, `sweep_launches`, `forget_kept`, `contract::{Records, Pane, PaneHost}`; 47 of its files use `cf_engine`, 16 `cf_harness::contract`, 9 `cf_harness::testing`, 5 `cf_engine::testing` [probe: grep], so the "467 cut lines" understate its rewiring. `cf` has 7 references to `cf_harness` and 1 to `cf_codex_session` [src]. So cf-harness is "carried with a cut, and the crate boundary redrawn", not "left".
4. **Board rules take reader outputs as inputs.** Thirteen engine modules (4,899 lines) are board rules whose input today is a reading or the adapter seam: `scheduler` (imports `Observed`), `resume` (`Opening`, `TurnLeft`), `chief_switch` (`Observed`, record `Role`), `transcripts` (`Observed`, `Over`, record `Item`, `Kind`, `Reading`, `Settlement`), `seams` (`Adapter`, `Pane`, `Records`, `Work`), `never_began`, `at_work`, `resumed_at_work`, `taken_back`, `in_flight`, `background` (all by their head comments and imports). They carry only if the member contract gives the same fact as an event (§3 lists seven that it lacks today).
5. **Three pane-host parts are not screen reads** and need an owner's call (D2): `cf-panes/background` (1,464 lines) and `pty/turn` (401) read the process table, not a screen; `tcc` (703) reads macOS permission dialogs. They exist for the turn-end hold "a turn ends nothing it left running" [src: `crates/cf-engine/src/background.rs` head: the chief's decision of 2026-10-21]. Cutting them removes a rule the board has today. The connection proofs give the signal only in part: Claude Code's stream has `system` events `task_started|updated|notification` [doc: CF4-02 row 2]; Codex marks background-terminal operations experimental and does not establish that stopping a parent stops background commands [doc: CF4-01 rows 4, 13]; Muse has an experimental `subagent/workStop` and Devin subagent events [doc: CF4-04 rows 13, 15]; I read nothing on it for Pi.
6. **Windows has no in-app update in 3.0.7**, and its files carry no Authenticode signature, so the spec's "3.0.7 updates to 4 through the updater on the Mac and Windows" does not hold as written for Windows (§6).
7. **Releases of 4 must be published in `ngvoicu/consensflow`.** 3.0.7's updater refuses any download URL not on `github.com/ngvoicu/consensflow/releases/download/v{version}/…` [src: `app/src-tauri/src/updates.rs`, `validate_release`]; the new local repository has no remote (§6).
8. **The ledger opens in 4 with no migration, but any new one stops 3.0.7 from opening it**, and no backup code exists (§5). The ledger already reads a `delivering` row with no `handed_at` as pending; the rows with `handed_at` set were settled by readers that 4 does not have (§5).
9. **Plants: 121,539 lines, 9,457 plants in 265 files.** 5,798 plants edit only kept code (61%), 3,653 only left code (39%), 6 both. By what each file runs (its `-p` crates): 5,375 lines are files whose every run is on cf-e2e, cf-evals or cf-codex-session; 36,372 are on kept crates only; 79,792 are mixed or name no crate [probe: `method/plants.py`; a plant that edits a mixed module counts as kept, so the left share is a floor].
10. **The "22k" for cf-panes is by the file rule** and counts test lines that sit in code files; with tests apart cf-panes is 12,830 code and 22,599 test lines [probe]. The chief's other file-rule figures check out exactly (cf-engine 30,056 / 89,695, cf-ledger 24,562, cf-harness 41,146); cf-daemon is 16,344 by my count against 16,502, cf-panes 22,055 against 22,134; `cf-board` and `cf-portable` were not in the list.

**Decisions for the chief or owner**

- **D1. Engine tests.** Rewrite the 54,220 board-rule test lines onto a new fake that implements the member contract (recommended: the lines are the specification of the board). Alternative: keep the old fake behind an adapter, which keeps a window contract alive in the test tree against the CI rule. Also decide whether the new tests are still held to the Node traces (`tests/traces`: 181 files, 24,642 golden lines; `tests/dispatcher`: 142 files, 71,351 lines) or to new ones.
- **D2. `background`, `tcc`, process-table reading.** Carry as board facilities, or cut with the hold rule and say the rule is gone. The member contract has no one signal for "background work pending"; what each connection gives is for the connection proofs' own live runs, not this task's three.
- **D3. Where 4 publishes and how Windows updates.** Same repository `ngvoicu/consensflow` with `4.0.0-alpha.N` tags (3.0.7-alpha.5 accepts `alpha` and plain versions); and either accept that Windows users install 4 by hand (the page shows the release), or build in-app install for Windows in 3.0.8 first.
- **D4. Ledger.** Copy the ledger beside itself before 4's first migration, or say there is no way back to 3.0.7; and the settle rule for `delivering` rows with `handed_at` set (§5).
- **D5. Terminal drawing.** The spec lists "the widget that draws the chief's terminal" as one of three permitted JavaScript pieces and names xterm.js as the candidate (SPEC lines 88, 94, 116); option A in §4 keeps it as that one listed piece behind a Rust binding. That needs a page that runs as wasm in a web view or browser, which excludes Rune (SPEC line 97: a canvas, no web view) and leaves it only option C.
- **D6. cf-harness's new boundary** (a crate of the kept modules with no `Window`), and whether `cf-codex-session` (3,971 / 8,155 lines; the spec calls it the starting point of CF4-01) is lifted into the new Codex connection.
- **D7. `skill/core/*.md` rewording** (window, screen, typed): the role texts are the staff's whole instructions.
- **D8. A task's branch.** The spec's member contract returns work "as a branch" and makes the host own the per-task worktree and branch (SPEC lines 70-71). CF3's ledger has no branch or worktree column and a result is a message [probe], so this is new ledger and board work, not a carry; its place in the new migration (§5) is the owner's call.

## 1. Q1 — The carry table

One table. Code and tests apart; every Rust row's kept + cut + left equals its census (asserted in `method/assemble.py`). "Left" = exists to read a screen, type or paste into one, read a harness's record files in place of a connection, or test those on live terminals. Cut figures for cf-proto, the mixed engine modules, cf-panes' `pty.rs` and handlers, cf-daemon, `cf` and app/src-tauri are **[inf]** (by item and function, not by counted line); the pure-module cuts are counted.

| row | verdict | code kept | code cut | code left | tests kept | (of which on a fake or contract to rewire) | tests cut | tests left |
|---|---|--:|--:|--:|--:|--:|--:|--:|
| cf-base | carried as is | 4,672 | 0 | 0 | 4,390 |  | 0 | 0 |
| cf-board | carried as is | 597 | 0 | 0 | 643 |  | 0 | 0 |
| cf-bridge | carried as is | 2,774 | 0 | 0 | 5,431 |  | 0 | 0 |
| cf-process | carried as is | 4,586 | 0 | 0 | 6,684 |  | 0 | 0 |
| cf-launcher | carried as is | 1,234 | 0 | 0 | 3,333 |  | 0 | 0 |
| cf-portable | carried as is | 403 | 0 | 0 | 1,085 |  | 0 | 0 |
| cf-ledger | carried as is | 22,625 | 0 | 0 | 43,176 |  | 0 | 0 |
| cf-proto | carried, cut | 2,503 | 715 | 0 | 1,356 |  | 579 | 0 |
| cf-harness | carried, cut (77% cut) | 7,942 | 25,931 | 0 | 14,998 |  | 67,472 | 0 |
| cf-engine | carried, cut | 19,964 | 7,848 | 0 | 60,170 | 54,220 | 31,769 | 0 |
| cf-panes | carried, cut | 7,110 | 5,720 | 0 | 9,603 |  | 12,996 | 0 |
| cf-daemon | carried, cut | 11,348 | 467 | 0 | 33,392 | 6,385 | 3,845 | 0 |
| cf | carried, cut | 3,147 | 104 | 0 | 10,456 | 363 | 118 | 0 |
| cf-codex-session | left (start of CF4-01) | 0 | 0 | 3,971 | 0 |  | 0 | 8,155 |
| cf-e2e | left | 0 | 0 | 44,350 | 0 |  | 0 | 129,835 |
| cf-evals | left | 0 | 0 | 21,711 | 0 |  | 0 | 25,504 |
| cf-publish | carried as is | 2,860 | 0 | 0 | 10,035 |  | 0 | 0 |
| cf-release | carried as is | 3,311 | 0 | 0 | 7,011 |  | 0 | 0 |
| xtask | carried, cut | 22,776 | 1,333 | 0 | 43,222 |  | 2,988 | 0 |
| app/src-tauri | carried, cut | 5,421 | 250 | 0 | 8,402 |  | 400 | 0 |
| app/ui (page: JS 10,918, CSS 1,403, HTML 446) | left (rewritten as a Rust page, CF4-08) | 0 | 0 | 12,767 | 0 |  | 0 | 0 |
| app/tests (Playwright, JS) | left | 0 | 0 | 0 | 0 |  | 0 | 26,040 |
| app/scripts | left [not read] | 0 | 0 | 693 | 0 |  | 0 | 0 |
| app/feeds.json, tauri*.conf.json, brand/ | carried as is | 0 | 0 | 0 | 0 |  | 0 | 0 |
| tests/plants (TOML, 9,457 plants in 265 files) | carried where it edits kept code (61%); left where it edits left code (39%) | 0 | 0 | 0 | 74,590 |  | 0 | 46,949 |
| tests/*.mjs (install, signature, to-site, specs folder, selftests, helpers) | carried as is | 0 | 0 | 0 | 4,875 |  | 0 | 0 |
| tests/*.mjs (pi-extension, pi-message, board-ui, file-drop, windows-smoke-page) | left | 0 | 0 | 0 | 0 |  | 0 | 2,203 |
| tests/fixtures (ledgers 4,650, install 1,959, other 56) | carried (ledger rows feed the ledger-opening probe) | 0 | 0 | 0 | 6,665 |  | 0 | 0 |
| tests/engine (fixtures) | left with the engine traces [not read] | 0 | 0 | 0 | 0 |  | 0 | 3,615 |
| install/ (install.sh, install.ps1, kit, check-signature, real-install, to-site) | carried as is | 2,551 | 0 | 0 | 0 |  | 0 | 0 |
| skill/ (core 592, specmint 11,354) | carried; core reworded (window words) | 11,946 | 0 | 0 | 0 |  | 0 | 0 |
| hosts/pi-extension | left (Pi delivery by extension folders) | 0 | 0 | 631 | 0 |  | 0 | 0 |
| evals/ (reports, fixtures, logs: data) | left [not read] | 0 | 0 | 716,453 | 0 |  | 0 | 0 |
| .github/workflows (ci, release, installers, windows-build) | carried; ci.yml shards name rig suites [not read in full] | 1,334 | 0 | 0 | 0 |  | 0 | 0 |
| tools/probes (Python, harness probes), tools/*.py goldens movers, under-load | left [not read] | 0 | 0 | 3,278 | 0 |  | 0 | 0 |
| **Rust crates and tools, total** | | **123,273** | **42,368** | **70,032** | **263,387** | **60,968** | **120,167** | **163,494** |
| **all rows, evals data left out** | | **139,104** | **42,368** | **87,401** | **349,517** | **60,968** | **120,167** | **242,301** |

Read the table as follows. "Rust crates and tools" is the first 20 rows. Counted tests are every test line in those crates: files in `tests/` and `testing/`, `#[cfg(test)]` files, and inline test modules (`method/README.md`). The column "of which on a fake or contract to rewire" is part of "tests kept", not extra: cf-engine 54,220 (token probe), cf-daemon 6,385 and `cf` 363 (the kept-side files that import `cf_engine::testing`, `cf_harness::testing` or `cf_harness::contract`, counted whole). The rows after app/src-tauri are not Rust; the plants row is apportioned by plant count (`method/plants.py`). `evals/` (716,453 lines of real-run reports and logs) is data of past runs: left, not read, and left out of the second total. The kept test total (263,387) is 48% of 547,048; without the 60,968 to rewire it is 202,419 (37%).

**What a carried crate depends on that is left** [src, grep of `Cargo.toml` and `use` lines]:

| Carried | Depends on (left or cut) |
|---|---|
| cf-base, cf-board, cf-bridge, cf-process, cf-launcher, cf-portable, cf-ledger, cf-publish, cf-release | nothing left [probe: no `cf_harness`, `cf_engine`, `cf_panes`, `cf_e2e`, `cf_evals`, `cf_codex_session` reference]. `cf-portable` names `conpty.dll`, `OpenConsole.exe` in its payload (`crates/cf-portable/src/pack.rs:15-21`): the showing half stays (§4). `cf-launcher/src/wiring.rs:129` names the shim `Contents/Resources/cli/bin/cf`: stays (§6). |
| cf-proto | 715 code lines of reader types (`panes.rs`: `SCREEN_QUIET_MS`, `HumanInput`, `HumanWrite`, `TAIL_LINES`, `word_tail`, `Servers`, `MarkRequest`, `BackgroundProcess`, `TccPrompt`, `SnapshotRequest`, `SilentPaste`; `codex.rs`: the 245-line broker wire) are cut; `PaneExit`, `CLOSE_GRACE` stay. |
| cf-harness | the kept modules need no `Window`, but they import the launch-preparation half of `contract.rs` (`Adapter`, `Launch`, `LaunchId`, `Skill`, `Specs`, `Work`, `NoDefault`) and a few cut items (`Records`, `PaneHost`, `NOT_ADMITTED`) [probe: grep]: `contract.rs` (1,400 lines) is split, not cut whole. Cut: the five adapters' records, dialog, trust, input-box, pane and compacting readers, wire logs, hooks and the `tests/launch` suite (15,224 lines), `testing`, `tooling`. |
| cf-engine | `cf_harness::contract` (`Window`, `Adapter`, `Records`, `PaneHost`, `Observed`) in 28 of its 91 source files [probe: grep for `cf_harness::contract`; 32 with test files]; replaced by the member contract of §3. |
| cf-panes | its show half (`pty`, `conpty`, `close`, `output_end`, `owed`, `output_hub`, `input_queue`, `job_object`, `process_tree`, `ended`, `validation`, `headless`, `bin`, and the open / input / reply / ack / kill / list / exit pane handlers: 7,110 code lines, 9,603 test lines; `pty/keys`, 1,158 test lines, is cut) depends on nothing left. |
| cf-daemon | `cf_harness` (list above, with cut modules `records`, `pi::PiAdapter`, `sweep_launches`, `forget_kept`) and `cf_engine::{runtime, seams::Adapters, Context}`: 47 of its files use `cf_engine`, 16 `cf_harness::contract`, 9 `cf_harness::testing`, 5 `cf_engine::testing` [probe: grep]. `host.rs` (467 lines) and its tests (1,251) and the Node-order executor tests (`contract`, 2,594) are cut [derived: file and module spans]; 20 kept-side files with 6,385 test lines stand on a fake or the contract. |
| `cf` | `hook.rs` (99 code, 118 test lines) and the `codex_session` entry (about 5 lines) are cut; one test file (363 lines) imports `cf_harness::testing`. |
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
| Board rule whose input is a reading or the adapter seam (it imports `Observed`, `Opening`, `TurnLeft`, record items, or `Adapter`/`Pane`/`Records`/`Work`) | `scheduler` 1,676, `resume` 487, `chief_switch` 392, `transcripts` 166, `seams` 375, `never_began` 380, `at_work` 232, `resumed_at_work` 272, `taken_back` 69, `in_flight` 465, `background` 385 | 4,899 | kept; the input is rewired to events (§3) |
| Board's, plain (no reader import; `chief_model` and `specs` import only the launch-preparation half of the contract) | `role_change` 1,279, `handoff` 942, `runtime` 816, `roles` 607, `image_facts` 354, `role_news` 330, `chief_model` 327, `steps` 247, `ownership` 271, `stalls` 142, `specs` 136, `computer_use` 129, `startup` 74, `lib` 70, `record` 69, `wake_ups` 60, `bin` 37 | 5,890 | kept |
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

`tests/dispatcher/main.rs:1-5` says the ported tests are each held to the Node trace of the same test (`traces`); tests with no Node counterpart are held to none. A token probe finds `trace`, `departure` or `golden` in 1,179 lines of the test files (reader 574, board 460, no window 145) [probe]. I did not count how many test functions compare against a trace, and did not open the goldens (24,642 lines, 70 `departures` files in `tests/traces`).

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
| `result` = the work as a branch | branch name and head; the host makes and removes the per-task worktree and branch | nothing: the ledger has no branch or worktree column and a result is a message [probe: grep of the migrations and `schema.rs`; `message.kind` result] | [doc: SPEC lines 70-71]; new board and ledger work (D8) |

The screen predicates, `human_input`, `unsent_words`, `recheck`, `at_prompt`, `settled`, `reading`, `shared`, `unnamed` have no equivalent: they exist because a screen must be read.

**Seven things board rules need that the list above does not yet give** [src: the rules in §2 that read them; inf for the mapping]:

1. Proof that a message was taken into a turn (`took`; the ledger `receipt`, `never_began`, `taken_back`): needs a turn-start event naming the message (a receipt with turn id; for Claude Code that would need `--replay-user-messages`, which CF4-02 lists among its flags [inf]).
2. Background work pending at end of turn (monitors, commands, agents): `turn_end`, `ownership`, `background`. Given in part: Claude Code's stream has `system` `task_started|updated|notification` [doc: CF4-02 row 2]; Codex's background-terminal operations are experimental and stopping a parent is not established to stop them [doc: CF4-01 rows 4, 13]; Muse has experimental `subagent/workStop`, Devin subagent events [doc: CF4-04 rows 13, 15]; nothing read for Pi. No uniform signal; the meaning ("a job the harness will wake the agent for") must be matched against `background.rs` per connection (D2).
3. Quota and refusal with a reset time, plus kinds busy, model gone, account unavailable (`Observed.quota`, `Held`, `NoDefault`).
4. Compaction events and the compaction-size setting (`CompactionWord`, `at_work`).
5. Model, effort, default, last-used and listing (`Used`, `models`, `last_used`, `model_switch`, `model_gone`, `model_list`).
6. Session id, resumable flag and resume-with-role (Codex keeps its first instructions) — `resume`, `stalls`, `cf task add --after`.
7. Transcript items as events for the ledger copy (§5's `transcript*` tables), a steer-capability flag per connection, images.

## 4. Q4 — Showing a terminal without reading one

**What is the showing half today** [src: `crates/cf-panes/src/`]: in cf-panes, `pty.rs` core (≈1,610 code lines), `pty/conpty` 1,135, `close`, `output_end`, `owed`, `output_hub`, `input_queue` 463, `job_object` 725, `process_tree` ≈1,438, `ended`, `validation`, `headless`, `bin`, `lib` (7,110 lines, 9,603 tests). Windows: `conpty.dll`, `OpenConsole.exe`, `OpenConsole-LICENSE.txt` in `app/src-tauri/tauri.windows.conf.json:14-16` and the portable payload (`cf-portable/src/pack.rs:15-21`, footer tag `CFPAYLD1`). The page: `app/ui/term.js` (300 lines: xterm `Terminal` + `FitAddon`, `attachCustomKeyEventHandler`, the Shift+Enter one-byte `\n` rule, `onData`, `onResize`, a ResizeObserver, a resize settle), `terminal-link.js` 177, `core/terminals.js` 562, and the vendored xterm.js (345,460 bytes) and `xterm.css`.

**What is cut:** `arbiter` (1,201: who types now), `screen` (1,087: `grid` 680 and `parser` 234, a readable screen of ours), `pty/turn`, `background`, `tcc`, `privacy`, `alerts`, `cygwin`, `pty/holding`, `pty/keys` (test-only), and the paste, snapshot, typed and mark handlers. The spec's rule: "The repository holds no screen reader and no paste path: a terminal is shown, never read and never typed into by ConsensFlow, checked by a rule in CI" [doc: SPEC line 115; also lines 19, 76]. The rule's words must say what it lets through: the person's own keys and the emulator's own answers (cursor reports and the like) reach the pty in every terminal, and are the terminal working, not ConsensFlow typing [inf].

**One internal API goes with the arbiter.** `term.js:127-146` uses xterm's internal `terminal._core.coreService.onUserInput` to tell the person's key presses, pastes and IME from the emulator's replies: data after an `onUserInput` goes to the human listeners (`term.js:190`, the pane's `pane.input`), any other data is a reply (`onReply`, `core/terminals.js:112`, `pane.reply`). The host's `pane.reply` handler "goes past the human's keys held" (`crates/cf-panes/src/pane_handlers.rs:225,954`): the split exists so that the arbiter can hold the person's keys while a board message is pasted and still let replies through. With no paste path there is no hold, so the two paths differ in nothing; the page can drop the internal-API dependency (the code throws if it is missing, `term.js:128-131`) [inf: I found no other consumer of the human-typed signal in `app/ui`; in the engine it feeds `privacy`, `windows`' `human_input` and the typed handlers, all cut].

**Options for drawing the terminal in a Rust page.** The spec's open point is "what draws the chief's terminal (xterm.js, kept as one dependency, or a Rust emulation)" (SPEC line 94). It also lists "the widget that draws the chief's terminal" as one of three permitted JavaScript pieces, each listed in one file with its reason and checked by a rule in CI (lines 88, 116). So an xterm.js kept as one listed piece is allowed; what is not allowed is JavaScript of ours for the page or the host. The page must also be "compiled for the app's web view and, unchanged, for a browser" (line 94).

| Option | What it is | Against the CI rule and the needs | Verdict |
|---|---|---|---|
| **A. xterm.js, vendored unchanged, behind a thin `wasm-bindgen` binding of ours** | the 345 KB file stays as the listed "terminal widget"; a Rust component creates it, writes pty bytes, receives `onData` and `onResize`, fits, sets the Shift+Enter handler (about 15 calls) | **No screen reader of ours** as long as the binding never touches `terminal.buffer` or a serialize addon (a grep rule in CI can check it). **Page unchanged in a browser:** xterm.js is a web library, so the same component serves the web view and a browser. Selection, IME, links and resize are xterm's known behaviours. We write the Shift+Enter and resize-settle rules in Rust (≈100-150 lines [inf]); no JavaScript of ours beyond the listed piece. | **recommended** |
| B. ghostty-web (`coder/ghostty-web`) behind the same binding | Ghostty's parser compiled to WASM with an xterm.js-compatible API; third-party reports of about 404 KB of WASM [web: search summaries, not the README] | same as A; the API claim, selection, IME and Windows conpty output are unproven | the swap if a live run shows A unsuitable |
| C. A Rust emulator (`wezterm-term`, `alacritty_terminal`, `vt100`) in wasm with our own renderer | native crates; no ready wasm terminal page found for Dioxus or Leptos [web: search summaries] | a terminal grid in our code **is** a readable screen, like the `screen/grid` being cut; selection, IME, links, scrollback to build | rejected |
| D. The host emulates and sends cell diffs | | a screen reader in the host | rejected |

`xterm-js-rs` (Rust bindings to xterm.js) was last updated 2021-11-15 [web: search summary]: stale, so the binding is ours. Others found and not assessed: `retroglyph-terminal-wasm`, `workflow-terminal`, `tui-lipan`, `AppCUI-rs`, Rio's `librio`, `wterm` (Vercel Labs). The web facts come from search results, not from the projects' READMEs or code.

**Dioxus, Leptos or Rune:** Dioxus and Leptos can own a DOM node and call into JS through `web-sys` and `wasm-bindgen` [inf: not probed], so option A holds for either **if the page runs as wasm in a web view or browser**. Rune (SPEC line 97) is a canvas with no web view: there is no xterm.js there, so only a Rust emulation (C) is left, with selection, input methods and accessibility rebuilt by us, and the "no screen reader" rule then has to be met by a grid we draw ourselves. That is decision D5.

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

**What 4's start does with rows left `delivering` by a 3.0.7 process.** What the ledger itself does on every open (`ledger.rs:102-104`): `release_stranded` (`cf-ledger/src/messages/carrying.rs:268`) and `reconcile_released` (`carrying.rs:310`) act on *queued* messages carried by a continuation (the question door's `carried_by`) and on lets-go recorded by an earlier build; they do not touch `delivering` rows [src]. The ledger already counts a `delivering` row with no `handed_at` as pending, like a queued one (`tasks/outage.rs:54`, `messages/continuations.rs:214`) [src]. A `delivering` row **with** `handed_at` set was settled in 3.0.7 by the engine's readers, which read the window's copy and the harness record (`arrival.rs`: `take_unproven`, `unproven_notes`; `in_flight.rs`) [src], and 4 has none. The rule I propose [inf]: such a row counts as taken, unproven (the requester gets a note of the kind "arrived unproven"), and the rows without `handed_at` need nothing new. That is the real content of an 0038, if there is one; other candidates (a per-task branch and worktree, D8; a connection kind) add columns and change nothing existing.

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
| `cf` as a whole | `usage.txt:1`: "cf inside a ConsensFlow window" | "inside a member's session"; identity comes from env `CONSENSFLOW_URL` and `CONSENSFLOW_TOKEN` (plus participant and project) that the window was opened with (`cf-board/src/door.rs:38-39`) |
| `task add --after` | `usage.txt:24-26`: "window that did T-3" | the session that did T-3 (resume by id, with role) |
| `task get --transcript` | `usage.txt:33`: "what its window did" | the event copy |
| `task pause` | `usage.txt:42`: "agent stops and its window waits" | stop the turn, keep the session |
| `task resume` | `usage.txt:44`: "same window" | same session |
| `tell` | `usage.txt:49-51`: "stop T-3 and put this to its window" | stop, then give |
| `ask` | `usage.txt:54`: "chief asks the human in its own terminal" | the chief's terminal app is still shown, so the words stay for the chief |
| `ui` | `standalone/usage.txt:6`: "open the harnesses screen"; refuses where the member token is set (`crates/cf/src/lib.rs:60,122`) | rename to connections; refuse inside a session |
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

`~/.consensflow`, any harness home, any real ledger; `bin/cf` (a 20 MB Mach-O in `bin/`, not tracked in git, not examined); `tools/probes` content (3,278 lines of Python probes), `tools/*.py` goldens movers, `app/scripts` bodies (693 lines); most of cf-e2e, cf-evals and xtask beyond headers and module lists; the bodies of `tests/*.mjs` and `tests/engine`; `tests/dispatcher` and `tests/traces` only through the token probe and the head of `tests/dispatcher/main.rs`; `evals/` data; `.github` workflows beyond `release.yml` around line 359 and the steps named in §6; the primary pages of xterm.js, ghostty-web and the other terminal projects (web facts are search summaries); the connection proofs CF4-01 to CF4-05 beyond their table rows. Mixed-module cuts are by function span and module head, not per line; the figures marked [inf] can be off by a few hundred lines per module. The census counts every line, blank and comment lines included.
