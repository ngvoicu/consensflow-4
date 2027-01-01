# Codex inbox delivery: the offline record of CID-M01 to CID-M23

**Outcome.** Every row of the matrix has a named offline test that passes on this tree (CID-M23 is this record). Building the rows and the subsequent independent review (`T-1118`, `T-1119`, fixed in `T-1126`) found and resolved defects documented in §3.

**This is synthetic evidence.** No row ran against Codex, an account, a live board or a person's terminal. `codex queue` was never run. The spec's independent check, by a reviewer who did not write the change, has not run, and nothing here counts it as passed.

Plan: `.specs/codex-inbox-delivery/SPEC.md` (Independent offline test matrix, Testing Strategy, Limits that stay). Path shorthands: `G/` = `crates/cf-engine/src/`, `B/` = `crates/cf-host/src/board/`, `L/` = `crates/cf-ledger/src/`, `BL` = `crates/cf4/tests/board_link.rs`.

## 1. Snapshot

| Item | Value |
|---|---|
| Revision | HEAD `cc5d32af8170fe52698875bc491b33990f66f13e` with the team's uncommitted working changes, CID-01 to CID-12 among them |
| Manifest | `git ls-files -co --exclude-standard -z -- crates \| xargs -0 shasum -a 256 2>/dev/null \| shasum -a 256`: `1fdbcce11e9c226ddd839ac0a0ef2f49ff4358616040bf1151b6acd16e526baf` |
| System | `uname -s -m`: `Darwin arm64`; rustc 1.95.0. No other system was run. |
| Environment | `HOME`, `TMPDIR`, `TMP` and `TEMP` in one ignored folder under `target/`, removed afterwards; `CARGO_NET_OFFLINE=true` |

## 2. The matrix

### What each kind of test observes, and what is put in

| Kind | Real, and observed | Put in by the test |
|---|---|---|
| **E** engine (`G/telling.rs`, `G/unsent.rs`) | The state machine's own decisions | Every event and every time |
| **H** host (`B/tests/`) | The ledger and its `reminders` row, the pane (a `/bin/cat` or `/bin/sh` child), the person's keys through the input gate, the board link's bind and loss, inbox reads, whole delivery steps | The time of a step. The harness's reports. Each command's outcome. What the board would type or run is **recorded where it is reserved and goes no further**, so "ran a command" here means that the board committed to exactly that one. In `delivery.rs`, also the proof of the conversation; in `sessions.rs` that comes from real calls and rollout files. |
| **S** host, real start | As H, and the host's own thread looks the program up and tries to start it | As H, but not the outcome |
| **BL** end to end | `HostServer`, its socket, the clock, built `cf4 mcp member` children, the built `cf4` run in the terminals, every byte typed into a terminal, and the queue command run as a process | The harness is a shell script. Its queue command is a script too, which exits as the test says. The rollout file is written by the test. |

Each H and BL row checks both the bytes typed and the commands run, not only the hold that is shown.

### Rows

Host tests named `cid_m…` in `delivery.rs` are in `links::cid_matrix`; those in `sessions.rs` are in `codex_thread_proof`, and those in `recovery.rs` in `cid08_reminder_lifecycle`.

| Row | Tests | Kind |
|---|---|---|
| CID-M01 | `B/tests/delivery.rs`: `cid_m01_a_pasted_path_two_deletions_may_have_emptied_is_told_of_once_after_enter`<br>`G/telling.rs`: `a_pasted_path_two_deletions_may_have_emptied_is_held_until_enter_alone_and_opens_no_screen`<br>`G/unsent.rs`: `a_deletion_that_reaches_a_pasted_path_leaves_an_unsure_draft_that_enter_alone_sends_as_no_command` | H, E |
| CID-M02 | `B/tests/delivery.rs`: `cid_m02_an_image_one_deletion_left_is_told_of_only_after_the_turn_it_is_sent_in`<br>`G/telling.rs`: `a_pasted_path_one_deletion_left_an_image_of_is_held_until_enter_and_told_after_that_turn` | H, E |
| CID-M03 | `B/tests/delivery.rs`: `cid_m03_a_typed_draft_is_left_as_it_is_for_hours`<br>`G/telling.rs`: `a_draft_typed_key_by_key_is_held_unchanged_for_hours_and_told_after_its_turn` | H, E |
| CID-M04 | `B/tests/delivery.rs`: `cid_m04_the_person_typing_is_never_crossed_and_a_key_under_the_gate_wins` | H |
| CID-M05 | `G/telling.rs`: `a_sent_path_opens_no_screen_and_a_sent_command_does_until_esc_on_every_door`<br>`G/unsent.rs`: `a_sent_path_is_a_message_and_no_command`, `a_sent_line_whose_first_word_holds_no_second_slash_is_still_a_command` | E |
| CID-M06 | `BL`: `cid_m06_a_fresh_run_is_typed_its_first_line_and_then_told_by_command`<br>`B/tests/delivery.rs`: `cid_m06_a_first_line_is_typed_once_and_never_entered_after_a_key`, `cid_m06_typed_first_line_turn_unread_holds_unresolved_and_notifies_owner`, `cid_m06_retired_untaken_first_line_delivers_natively_after_persons_turn_proves_thread`, `links::cid07_first_line_guard_and_dispatch_outcome_rules`, `links::cid07_step_at_skips_pass_without_latching_reminder_on_ledger_read_error`<br>`G/telling.rs`: `command_door_never_types_or_presses_enter_after_first_person_key`, `command_door_typed_first_line_turn_unread_holds_reminder_unresolved`, `command_door_retired_untaken_first_line_forgets_told_and_delivers_natively_once_proved` | BL, H, E |
| CID-M07 | `BL`: `cid_m07_five_senders_five_reminders_five_reads` (5, 4, 3, 2, 1, 0)<br>`B/tests/delivery.rs`: `cid_m07_five_senders_are_told_of_one_turn_each_in_queue_order` | BL, H |
| CID-M07, brought together (T-415) | `BL`: `cid_m07_a_note_and_its_result_take_one_reminder` (5, 3, 1, 0 with three reminders)<br>`B/tests/delivery.rs`: `cid_m07_a_coordinator_is_told_three_times_of_five_brought_two_two_and_one` | BL, H |
| CID-M08 | `B/tests/sessions.rs`: `cid06_a_b_a_and_late_callback_keep_reminder_until_read`<br>`G/telling.rs`: `command_door_a_b_a_voids_proof_until_proved_again` | H, E |
| CID-M09 | `B/tests/delivery.rs`: `cid_m09_a_command_stopped_at_its_limit_is_never_run_again`<br>`BL`: `on_demand_known_session_one_run` (a command that hangs, stopped by the host)<br>`G/telling.rs`: `a_command_stopped_at_its_limit_waits_once_and_holds_until_read` | H, BL, E |
| CID-M10 | `B/tests/delivery.rs`: `cid_m10_a_command_that_failed_is_never_run_again_nor_typed`<br>`BL`: `on_demand_known_session_one_run` (a command that exits 1) | H, BL |
| CID-M11 | `B/tests/delivery.rs`: `cid_m11_a_command_taken_that_began_no_turn_is_never_run_again`<br>`G/telling.rs`: `a_queued_line_that_started_no_turn_holds_as_unresolved_and_never_types` | H, E |
| CID-M12 | `B/tests/delivery.rs`: `cid_m12_a_turn_that_read_nothing_leaves_one_reminder_and_one_note`<br>`G/telling.rs`: `command_door_turn_during_wait_without_read_holds_unresolved_and_new_holds_are_never_exhausted`, `command_door_reminder_is_unresolved_only_once_its_command_is_over` | H, E |
| CID-M13 | `B/tests/delivery.rs`: `cid_m13_a_callback_of_a_replaced_pane_or_a_foreign_token_changes_nothing`, `links::cid07_first_line_guard_and_dispatch_outcome_rules` | H |
| CID-M14 | `B/tests/recovery.rs`: `started_again::cid_m14_a_run_started_again_for_its_link_is_told_nothing_until_it_reads` (a real end and a real start, by the host's own passes), `cid08_verified_inbox_clears_while_replay_and_unverified_and_lost_link_relaunch_keep_it` | H |
| CID-M15 | `B/tests/recovery.rs`: `started_again::cid_m15_a_reopened_host_tells_nothing_until_the_persons_stop_and_start` (a host on a store file, dropped and opened again), `cid08_six_non_removals_and_refused_start_keep_reminder_standing` | H |
| CID-M16 | `B/tests/delivery.rs`: `cid_m16_a_command_that_cannot_start_is_tried_again_on_the_next_message_alone` (a program that is not there, and a file the system will not run)<br>`crates/cf-process/src/lib.rs`: `a_program_that_is_not_there_or_has_no_folder_to_run_in_is_said_never_to_have_started`<br>`G/telling.rs`: `command_door_door_failed_ends_only_on_events_never_by_timer` | S, E |
| CID-M17 | `B/tests/sessions.rs`: `cid_m17_after_a_key_or_a_sent_command_only_a_proving_call_has_it_told`, `cid06_turn_end_hook_proves_and_only_hears_after_sent_command`<br>`G/telling.rs`: `command_door_turn_end_proof_refused_during_turn_and_after_sent_command` | H, E |
| CID-M18 | `B/tests/sessions.rs`: `cid06_non_proving_sources_only_hear_and_never_authorize_run` (a saved name, a taken-up name, a launch-time call, a sub-agent's call), `cid_m18_a_scanned_rollout_names_the_conversation_and_proves_nothing` | H |
| CID-M19 | `B/tests/delivery.rs`: `cid_m19_nothing_is_run_in_a_turn_a_question_or_before_it_settles_and_the_queue_keeps_its_order` | H |
| CID-M20 | `B/tests/delivery.rs`: `cid_m20_a_link_that_is_not_ready_is_the_only_hold` | H |
| CID-M21 | `B/tests/recovery.rs`: `cid08_task_leaving_member_and_explicit_member_start_clear_reminder`, `cid08_six_non_removals_and_refused_start_keep_reminder_standing`, `cid08_verified_inbox_clears_while_replay_and_unverified_and_lost_link_relaunch_keep_it`, `cid08_relaunch_held_clears_reminder_in_end_hold_transaction`, `cid08_member_start_while_command_running_keeps_reminder_row`<br>`B/tests/failover.rs`: `qm06_live::codex_seat_refused_with_standing_reminder_clears_row_and_is_told_on_fresh_message`<br>`L/tests.rs`: `one_reminder_stands_for_a_member_and_task_until_it_is_cleared`, `a_deleted_members_reminders_go_with_it_and_no_others`, `member_leave_and_task_delete_clear_their_reminders_and_no_others` | H |
| CID-M22 | The existing suites. Typed line: `G/telling.rs`: `a_line_is_typed_then_enter_after_the_pause_and_the_turn_is_the_end_of_it`, `suppress_error_retry_prevents_ordinary_retry_after_error_to_idle`; `B/tests/delivery.rs`: `links::error_retry::no_retry_after_refusal_or_rest_followed_by_error_to_idle`; `crates/cf4/tests/delivery.rs`: `a_chief_and_a_worker_finish_a_task_through_a_typed_line`, `a_typed_line_whose_enter_was_not_taken_gets_its_enter_again_and_not_the_line`.<br>File: `G/telling.rs`: `a_file_door_hands_in_once_and_waits_for_the_file_to_be_taken`, `a_file_that_is_never_taken_is_shown_as_held`; `crates/cf4/tests/delivery.rs`: `a_chief_and_a_worker_finish_a_task_through_the_harnesss_own_door`.<br>Every door: the `G/telling.rs` tests of CID-M01, M02, M03 and M05 | E, end to end |
| CID-M23 | This record (§1, §5) | |

CID-M22's "unchanged" was checked against HEAD, test by test, in `G/telling.rs`, `G/unsent.rs`, `B/tests/delivery.rs` and `crates/cf4/tests/delivery.rs`. For the typed-line and file doors, what a test expects differs only in `DraftUnsure` (CID-M01, CID-M02). One more test no longer sets a field that is gone (`link_restored_rearms_idle_head`). The tests whose expectations changed otherwise are the command door's; three of those were replaced, because they expected the typed fallback that is gone.

CID-M19's "never `turn/start`" holds because the only things the board can do to this door are to type, to press Enter and to run the one queue command, and none was done.

## 3. What the rows found

**A false "not confirmed" note with every native reminder (fixed).** One delivery pass starts the queue command and then looks for what did not arrive. The reminder already stood by then, so the pass took it to be unresolved while its command was still running. Whoever leads the member was told that it "has not read the last message", and that it must be stopped and started. When the member read a moment later, they were sent a second note that the alert was over.

`Telling::held` now calls a reminder unresolved only once its command is over. With that one condition taken out, these fail: `cid_m12_…` and `cid_m07_five_senders_…` in `delivery.rs`, and both `cid_m07_…` tests in `BL`, where the note came from the real host.

**One stale test (corrected).** `crates/cf4/tests/delivery.rs`: `a_door_that_is_the_harnesss_own_command_is_used_once_the_board_knows_the_session` expected a plain `cf4` call to be enough for the command to be used. Since CID-06 such a call only names the conversation. The test now has the harness's turn-end hook prove it, with a root rollout on disk, under the terminal's own grant. What it checks of the door is unchanged. No other `cf4` suite was affected.

> **Note, 2027-01-01 (`T-3533`, `T-3545`).** The turn-end hook named here and in the rows above (`cf4 session-role --notify`, `Proof::TurnEnd`) no longer exists. Codex's prompt hooks (`SessionStart`, `UserPromptSubmit`) replaced it as proof of the conversation (`Proof::Prompt`), and are accepted only in a turn under way in which the person sent no command of Codex's. `notify` is the person's alone. The rest of this record is as it was written.

**Review and gate fixes (`T-1118`, `T-1119`, fixed in `T-1126`).**
- **Typed first line unread hold & untaken-line retirement (`G/telling.rs`):** When a Codex typed first line starts a turn that ends unread (no `reminders` row), `Telling::held` now returns `Some(Hold::ReminderUnresolved)` once settled (surfacing the Stop/Start exit and `GaveUp::Unconfirmed` notice instead of silently returning `None`). When the person touches the terminal and retires an untaken `LineInPrompt` or `Entered` first line, `Telling` calls `forget_told()` so once their own turn proves the thread, `Step::Run` delivers the waiting message.
- **Quota retry on fresh message clears standing `reminders` row (`B/delivery_loop.rs`):** `retry_taken_seat` clears any standing `reminders` row after `finish_seat_retry` succeeds so a refused Codex seat restarted on a fresh message is told cleanly (`SPEC.md` Decisions #2).
- **`CID-M17` PTY fixture stability (`B/member_link/fixture.rs`):** The fixture's `/bin/sh` loop now keeps reading on non-`child` lines so writing `"/new\r"` does not exit `/bin/sh` and race with `"\x1b"`.
- **Additional guards (`G/telling.rs`, `B/watchers.rs`, `B/lifecycle.rs`, `B/delivery_loop.rs`):** `error_stood_at` calls `suppress_error_retry()` after a refusal or error-streak rest so `Error -> Idle` never falls back to `TOLD_AGAIN`; `start_by_the_person` keeps the `reminders` row while `live.command_running()`; `step_at` skips the delivery pass rather than latching `ReminderUnresolved` if `reminder_of` returns an error.

## 4. Final offline verification

Run on the tree of §1, from the repository root:

| Command | Result |
|---|---|
| `cargo test --locked --offline --workspace` | **2143 passed, 0 failed**, 85 ignored. Among them `cf-engine` 399, `cf-host` 769 (lib) + 9 (`remote_transport`), `cf-ledger` 66, `BL` 34 and `cf4` `delivery` 56. |
| 10x isolated `cargo test --locked --offline -p cf-host --lib -- --exact board::tests::sessions::codex_thread_proof::cid_m17_after_a_key_or_a_sent_command_only_a_proving_call_has_it_told` | **10/10 passed**, 0 failed |
| `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` | exit 0, no warning |
| `cargo fmt --check` | exit 0 |
| `./scripts/check-bindings.sh` | exit 0: the bindings are as the code writes them |

The ignored tests are those that need a real harness, account or remote machine, and the bodies that other tests start as a process of their own. `scripts/check.sh` was not run: the desktop window's own checks and the pages' tests are not part of this record.

## 5. Limits

- **Offline and synthetic only.** Whether `codex queue` on 0.177.x leaves an input with a draft or an image as it is has not been shown. It rests on `proofs/CF4-13` (0.172.0, text only). That is why the native door is still held by a draft.
- **Unix only, host rows included.** The spec calls the engine and host rows OS-neutral. That is so of the engine rows, the ledger rows and the product's code. But the host tests above that use a real pane or the board link are `#[cfg(unix)]`, as `BL` is: their panes run `/bin/cat` or `/bin/sh`. Of the host rows, only `cid08_task_leaving_…`, `cid08_six_non_removals_…` and `cid08_relaunch_held_…` are built for every system.
- **Nothing is verified on native Windows, or on Linux.** Nothing was built for either here.
- **The owner's live hold is not explained.** Only T-624's sequence of keys is covered (CID-M01, CID-M02).
- **The path rule is an assumption.** It takes it that no harness names a command with a second `/` in its first word. That was not checked against the harnesses.
