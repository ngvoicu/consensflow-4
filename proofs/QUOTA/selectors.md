# QUOTA — Complete Exact Test Selectors & Reproducible Hash Commands (QM-14, T-1004 & T-1010)

Exact, non-abbreviated test selections executed by **t2** in T-1004 (baseline `b01`–`b15b`, `ui01`–`ui05`) and T-1010 (final focused retest `r01`–`r06`), recovered directly from t2's own session invocations with zero placeholders or wildcards. Module prefixes are factored cleanly so every full Rust test identity is `<prefix>::<name>` (or `<name>` for integration test binaries).

---

## 1. Reproducible Environment & Execution Commands

### Rust Exact Two-Step Guard (Pinned 1.95.0 Offline)
In a fresh shell before isolating `HOME`:
```sh
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
B="$RUSTUP_HOME/toolchains/1.95.0-aarch64-apple-darwin/bin"
D="$(pwd)/target/<UNIQUE_FRESH_SUBDIR>"   # verified non-symlink target/ and git check-ignore
mkdir -p "$D/t" "$D/h" "$D/x/c" "$D/x/d" "$D/x/k" "$D/x/s" "$D/ct" "$D/ts/<BATCH_ID>"
# Unset all CF4_*, CONSENSFLOW4*, RUSTC_WRAPPER, RUSTC_WORKSPACE_WRAPPER
export RUSTUP_HOME CARGO_HOME RUSTUP_AUTO_INSTALL=0 CARGO_NET_OFFLINE=true
export CARGO="$B/cargo" RUSTC="$B/rustc" RUSTDOC="$B/rustdoc" RUSTFMT="$B/rustfmt"
export PATH="$B:/usr/bin:/bin:/usr/sbin:/sbin"
export HOME="$D/h" XDG_CONFIG_HOME="$D/x/c" XDG_DATA_HOME="$D/x/d" XDG_CACHE_HOME="$D/x/k" XDG_STATE_HOME="$D/x/s"
export TMPDIR="$D/t" TMP="$D/t" TEMP="$D/t"
export CARGO_TARGET_DIR="$D/ct" TS_RS_EXPORT_DIR="$D/ts/<BATCH_ID>"

# Step 1 (verify exact set, positive count, uniqueness, rc=0):
"$B/cargo" test --locked --offline -p <CRATE> <--lib | --test <TARGET>> -- --list --exact <EXACT_NAMES...>
# Step 2 (run identical literal names serially):
"$B/cargo" test --locked --offline -p <CRATE> <--lib | --test <TARGET>> -- --exact --test-threads=1 <EXACT_NAMES...>
```

### UI Offline Commands (`apps/ui`, Local `node`, No Package Manager)
With `HOME`, `XDG_*`, `TMPDIR`/`TMP`/`TEMP`, `npm_config_cache` inside `$D` and `CF4_*`/`CONSENSFLOW4*` unset:
```sh
# Typecheck:
(cd apps/ui && node node_modules/typescript/bin/tsc --noEmit --incremental false)

# Vitest Step 1 (verify unique full identities and exact expected positive count):
(cd apps/ui && node node_modules/vitest/vitest.mjs list --no-static-parse \
  --configLoader runner --no-cache --no-fsModuleCache --fsModuleCachePath="$D/c/m" \
  --no-file-parallelism --maxWorkers=1 --no-passWithNoTests \
  --testNamePattern='<EXACT_PATTERN>' <EXACT_FILE>)

# Vitest Step 2 (run identical selection, dropping --no-static-parse):
(cd apps/ui && node node_modules/vitest/vitest.mjs run \
  --configLoader runner --no-cache --no-fsModuleCache --fsModuleCachePath="$D/c/m" \
  --no-file-parallelism --maxWorkers=1 --no-passWithNoTests \
  --testNamePattern='<EXACT_PATTERN>' <EXACT_FILE>)
```

### Reproducible Hash & Full Binding Parity Commands
```sh
# 1. Working-tree tracked diff hash (excluding .specs/ and proofs/):
git diff -- . ':!.specs' ':!proofs' | shasum -a 256

# 2. Untracked file manifest hash (excluding .specs/ and proofs/):
git ls-files --others --exclude-standard -- . ':!.specs' ':!proofs' | LC_ALL=C sort \
  | while IFS= read -r f; do printf '%s  %s\n' "$(shasum -a 256 "$f" | awk '{print $1}')" "$f"; done \
  | shasum -a 256

# 3. 17-path UI diff hash (matching proofs/QUOTA/display.md):
git diff --binary HEAD -- \
  apps/ui/src/app/words.ts apps/ui/src/app/hooks.ts apps/ui/src/app/Cooldowns.tsx \
  apps/ui/src/app/Board.tsx apps/ui/src/app/TaskDrawer.tsx apps/ui/src/app/TerminalCard.tsx \
  apps/ui/src/app/SlotGrid.tsx apps/ui/src/app/Dialogs.tsx apps/ui/src/app/dialogs/ProjectSettingsDialog.tsx \
  apps/ui/src/app/words.test.ts apps/ui/src/app/cooldown.test.tsx apps/ui/src/app/slots.test.tsx \
  apps/ui/src/app/taskDrawer.test.tsx apps/ui/src/app/terminals.test.tsx \
  apps/ui/src/styles/board.css apps/ui/src/styles/dialogs.css apps/ui/src/styles/dock.css \
  | shasum -a 256

# 4a. 68-file bindings POSIX shell pipe digest (standard):
LC_ALL=C shasum -a 256 apps/ui/src/bindings/*.ts | shasum -a 256

# 4b. Equivalent digest over private TS_RS_EXPORT_DIR output ($GEN = $D/ts/r06_proto_bindings):
(cd "$GEN" && LC_ALL=C shasum -a 256 *.ts | sed 's|  |  apps/ui/src/bindings/|') | shasum -a 256

# 4c. T-1004 custom Python binary digest formula (explains f3b5e6d2... vs 880ef86e...):
python3 -c '
import hashlib, pathlib
d = pathlib.Path("apps/ui/src/bindings")
h = hashlib.sha256()
for name in sorted(p.name for p in d.glob("*.ts")):
    b = (d / name).read_bytes()
    h.update(f"{name}:{len(b)}:".encode())
    h.update(hashlib.sha256(b).digest())
print(h.hexdigest())
'

# 5. Exact 68-file set and byte-for-byte parity check ($GEN vs apps/ui/src/bindings):
python3 -c '
import pathlib, sys
gen, repo = pathlib.Path(sys.argv[1]), pathlib.Path("apps/ui/src/bindings")
gf, rf = sorted(p.name for p in gen.glob("*.ts")), sorted(p.name for p in repo.glob("*.ts"))
og, orp = sorted(set(gf)-set(rf)), sorted(set(rf)-set(gf))
diffs = [n for n in sorted(set(gf)&set(rf)) if (gen/n).read_bytes() != (repo/n).read_bytes()]
print(f"gen={len(gf)} repo={len(rf)} only_gen={len(og)} only_repo={len(orp)} byte_diffs={len(diffs)}")
raise SystemExit(0 if (len(gf)==68 and not og and not orp and not diffs) else 1)
' "$D/ts/r06_proto_bindings"
```

---

## 2. T-1004 Baseline Rust Batches (`b01` – `b15b`)

### `b01_harness` — `cf-harness --lib` (28 tests)
- Prefix `record::tests::`:
  - `qm_rate_is_distinct_from_usage`
  - `a_refusal_is_credits_usage_rate_or_unavailable_model_and_nothing_else_is`
  - `a_quotas_reset_is_read_from_the_time_its_words_say_it_resets_in`
  - `a_refusal_of_words_says_a_quotas_reset_from_when_they_were_written_and_nothing_else_does`
- Prefix `claude::quota::tests::`:
  - `model_buckets_accept_picks_versions_and_efforts_but_not_guesses`
  - `a_weekly_limit_qualified_by_a_model_is_not_account_wide`
  - `a_named_api_limit_and_its_reset_survive_both_paths_without_reading_prompt_text`
- Prefix `claude::record::tests::`:
  - `qm_claude_refusal`
  - `qm_claude_multiline_heading_keeps_its_model`
  - `a_turn_claude_code_ended_on_an_api_refusal_for_rate_or_credit_is_that_refusal`
  - `a_usage_limit_that_says_when_it_resets_is_read_with_its_reset`
  - `a_spend_limit_that_says_its_reset_as_a_time_of_day_is_read_from_when_it_was_written`
- Prefix `claude::tests::`:
  - `only_managed_tasks_disable_continuation_at_the_usage_limit`
- Prefix `codex::record::tests::`:
  - `qm_codex_refusal`
  - `a_turn_codex_ended_for_its_usage_limit_is_a_quota_with_the_reset_of_its_fullest_window`
  - `an_error_event_for_a_usage_limit_is_a_quota_with_its_reset_and_a_spend_limit_is_credits`
- Prefix `pi::record::tests::`:
  - `qm_pi_omitted_attempt_is_not_a_final_error`
  - `a_turn_pi_ended_on_a_providers_refusal_for_rate_or_credit_is_that_refusal`
  - `an_abandoned_branchs_refusal_and_model_do_not_poison_the_active_branch`
- Prefix `agy::tests::`:
  - `qm_agy_refusal`
  - `qm_agy_structured_errors_need_no_prose`
  - `an_individual_quota_reached_is_a_quota_refusal_that_says_when_it_resets`
- Prefix `devin::record::tests::`:
  - `qm_devin_refusal`
  - `qm_devin_structured_errors_need_no_prose`
  - `refusal_reads_rate_and_credits_from_atif_export_and_clears_after_agent_reply`
- Prefix `muse::record::tests::`:
  - `qm_muse_refusal`
  - `a_quota_refusal_says_when_its_window_resets_and_a_credit_one_does_not`
  - `a_run_muse_code_ended_on_its_providers_billing_refusal_is_credits`

### `b02_ledger` — `cf-ledger --lib` (20 tests)
- Prefix `tests::`:
  - `quota_holds_legacy_upgrade_removes_only_manual_switches_across_reopens`
  - `quota_holds_legacy_38_and_operative_reads_preserve_all_other_state`
  - `quota_holds_mixed_wakes_expiry_and_exact_durations`
  - `quota_attempts_standing_uniqueness_notes_and_deletion`
  - `quota_ending_hold_replacement_and_receipts_are_one_atomic_change`
  - `quota_stop_proof_is_bound_to_the_run_and_retired_key_not_the_stage`
  - `quota_interrupted_reservation_reopens_blocked_with_or_without_proof`
  - `manual_after_turn_request_is_bound_to_its_run`
  - `manual_after_turn_request_is_made_on_its_runs_proof_only`
  - `quota_staged_move_supersession_and_prevented_commit`
  - `quota_after_turn_and_stage_cascades_do_not_grant_proof`
  - `quota_late_proof_releases_the_key_but_cannot_complete_a_blocked_operation`
  - `quota_automatic_move_interrupted_before_commit_never_moves_on_reopen`
  - `quota_blocked_target_deleted_after_proof`
  - `quota_blocked_target_deleted_before_proof`
  - `quota_blocked_target_deleted_lost_proof`
  - `every_kept_layout_brought_up_is_the_layout_a_new_store_has`
  - `every_foreign_key_is_the_leading_part_of_a_non_partial_index_or_the_primary_key`
  - `removing_a_project_and_deleting_a_task_scan_no_table_and_build_no_autoindex`
  - `operation_receipts_prune_deletes_only_what_is_older_than_the_cutoff`

### `b03_engine_failover` — `cf-engine --lib` (25 tests)
- Prefix `board::tests::delivery::`:
  - `a_refusal_for_quota_or_credit_is_told_of_once_with_why_and_what_its_harness_said`
- Prefix `board::tests::failover::`:
  - `a_task_its_member_cannot_run_starts_over_with_its_backup_finishes_there_and_its_giver_is_told_once`
  - `a_task_sent_back_and_then_moved_carries_what_sent_it_back_to_the_backup`
  - `a_question_waiting_when_its_task_moves_is_answered_to_the_backup`
  - `an_answer_its_member_never_read_goes_to_the_backup_with_the_task`
  - `every_question_of_the_task_goes_to_the_backup_with_its_answer_read_or_not`
  - `a_task_given_by_name_or_whose_member_has_no_backup_free_is_not_moved`
  - `failover_candidate_and_blocked_notice_keep_task_on_original_owner_until_stop_confirmed`
  - `manual_failover_candidate_allows_a_stopped_primary_worker_and_named_tasks`
  - `lead_backup_exchange_preserves_member_id_given_by_and_enforces_cooldown_and_auth`
  - `slot_wait_resting_when_primary_and_backup_rest_and_when_primary_rests_alone`
  - `slot_wait_resting_says_the_earliest_end_among_the_rests_that_hold_the_slot_back`
  - `qm04_accept_ends_the_origin_refusal_and_continues_on_the_backup`
  - `qm04_cancel_discards_the_joined_stage_and_reservation_but_preserves_the_stop`
  - `qm05_a_task_moved_on_again_from_a_backup_shows_only_its_latest_origin`
  - `qm05_a_task_moved_by_hand_after_its_backup_keeps_every_decision_and_its_questions_reach_its_holder`
  - `qm05_a_task_moved_by_hand_to_a_resting_worker_waits_for_it_and_never_goes_to_its_backup`
  - `qm05_a_task_moved_by_hand_to_a_resting_worker_shows_that_workers_own_rest_in_both_views`
  - `qm05_a_moved_task_given_on_in_the_ordinary_way_shows_the_ordinary_wait_in_both_views`
  - `qm05_a_task_given_back_to_its_member_across_a_move_is_not_read_as_sent_back`
  - `qm05_a_task_moved_back_to_its_resting_primary_gives_the_slots_next_task_at_once`
  - `qm05_a_task_moved_back_to_its_primary_needing_unfinished_work_gives_the_slots_next_task_at_once`
  - `qm05_a_task_moved_back_to_its_resting_primary_is_never_given_back_to_its_backup`
  - `qm05_a_task_moved_back_to_its_free_primary_is_given_at_once_and_its_slot_stays_busy`
  - `qm05_a_task_given_back_from_the_line_to_the_member_it_was_moved_from_is_told_it_is_given_back`

### `b04_engine_routing_tasks` — `cf-engine --lib` (17 tests)
- Prefix `board::tests::routing::`:
  - `a_task_in_line_moved_to_a_free_worker_waits_there_for_what_it_needs_and_is_given_once`
  - `qm04_a_fresh_routed_task_waits_for_the_one_slot_holding_a_held_task_and_never_spills_to_a_free_tier`
  - `qm04_a_free_second_holder_of_the_tier_takes_only_the_fresh_routed_task_never_the_held_one`
  - `qm12_a31_old_usage_and_credit_rows_hold_nothing_while_other_holds_and_stops_still_do`
- Prefix `board::tests::tasks::`:
  - `qm05_no_ordinary_path_gives_a_held_task_to_another_member`
  - `qm05_a_held_task_is_validated_for_its_owner_or_the_person_to_a_free_or_busy_worker`
  - `qm05_a_held_task_stays_eligible_while_its_stop_is_ending_staged_or_blocked`
  - `qm05_held_assignment_refuses_other_callers_and_targets_and_says_what_to_use`
  - `qm05_only_the_assignees_own_hold_on_the_task_makes_it_eligible`
  - `qm05_a_held_task_given_to_a_free_worker_moves_once_with_its_decisions_after_its_proven_stop`
  - `qm05_a_held_task_given_to_a_busy_worker_waits_at_the_end_of_its_line_and_is_given_the_re_brief_once`
  - `qm05_a_held_task_needing_unfinished_work_waits_in_the_free_workers_line_and_is_given_once`
  - `qm05_a_stale_replaced_or_unproven_held_move_writes_nothing_and_only_the_current_one_commits`
  - `qm05_a_blocked_held_move_commits_only_under_a_new_stage_after_the_proof`
  - `qm05_the_slot_a_held_task_leaves_gives_its_own_next_task_and_nothing_spills_to_another_tier`
  - `qm05_a_held_move_of_the_persons_own_work_tells_nobody_and_its_history_keeps_it`
  - `qm05_a_moved_task_given_on_from_the_line_ends_its_move_and_is_given_its_re_brief_once`

### `b04b_engine_views` — `cf-engine --lib` (6 tests)
- Prefix `board::views::tests::`:
  - `an_automatic_move_shows_on_its_origin_and_its_task_and_never_on_the_backup`
  - `held_and_blocked_tasks_keep_their_slot_waiting_and_say_why`
  - `a_seat_a_rate_limit_and_a_pause_each_say_only_their_own`
  - `a_current_indication_on_new_work_comes_before_an_older_move`
  - `a_refusals_heading_is_one_of_the_hosts_fixed_words`
  - `a_moves_assignee_is_read_from_the_ledger_and_never_from_its_target`

### `b05_host_records_streaks` — `cf-host --lib` (26 tests)
- Prefix `board::tests::quota_records::`:
  - `qm_a01_six_native_quota_records_move_the_task_to_an_eligible_backup_observed`
  - `qm_a03_a09_six_native_quota_records_hold_once_past_every_stated_reset_observed`
  - `qm_a05_a06_native_fable_and_pi_records_leave_the_other_member_free_observed`
  - `qm_a07_native_devin_rate_record_without_a_backup_is_one_note_and_no_fact_observed`
- Prefix `board::tests::error_streaks::`:
  - `an_error_on_a_first_turn_is_told_with_what_the_record_found_by_its_launch_says`
  - `a_second_error_in_a_row_on_a_new_task_rests_the_member_alone_for_fifteen_minutes`
  - `a_turn_that_ended_well_or_a_start_by_the_person_starts_the_count_again`
  - `an_error_after_its_task_was_reported_done_counts_toward_no_rest`
  - `what_a_terminal_said_of_its_error_is_told_as_it_was_said`
  - `a_refusal_or_a_member_that_takes_no_tasks_is_no_error_in_a_row`
  - `a_long_quota_reset_rests_no_one_and_keeps_the_worker_held_past_it`
  - `an_error_on_a_first_turn_is_told_with_what_the_thread_found_among_its_sessions_says`
  - `a_second_error_on_the_same_task_in_the_same_round_rests_the_member_and_tells_no_one_again`
  - `agy_quota_reached_said_only_in_its_terminal_holds_a_worker_with_no_backup_and_rests_no_one`
  - `agy_quota_reached_said_only_in_its_terminal_holds_only_the_lead`
  - `a_quota_said_in_a_terminal_with_no_reset_asks_its_harnesss_own_command_when_it_resets`
  - `claude_status_only_limit_uses_the_named_family_keeps_the_provider_reset_and_rests_no_one`
  - `qm_rate_neither_moves_nor_counts_as_an_error`
  - `qm_completed_turn_with_a_rate_refusal_stays_on_its_worker`
  - `qm_pi_status_cannot_revive_a_discarded_attempt`
  - `qm_record_only_rate_never_falls_through_to_an_ordinary_error`
  - `qmfix_pi_retry_error_observed`
  - `qmfix_pi_retry_done_observed`
  - `qmfix_reset_metadata_does_not_choose_a_worker_observed`
- Prefix `board::tests::projects::`:
  - `reassigning_a_lined_task_starts_it_once_when_its_needs_are_met`
- Prefix `board::tests::delivery::`:
  - `a11_06_a_rest_holding_work_back_wakes_delivery_when_it_ends_and_the_work_is_given`

### `b06_host_failover_lead` — `cf-host --lib` (27 tests)
- Prefix `board::tests::failover::`:
  - `stop_confirmed_failover_moves_task_to_backup_and_revokes_old_grant`
  - `unavailable_model_refusal_records_cooldown_shown_in_member_view_and_cleared_on_start`
  - `an_unavailable_model_rests_its_member_alone_and_the_persons_use_backup_rests_no_one`
  - `a_lead_exchanged_onto_its_backup_passes_on_a_longer_operative_hold_and_never_history`
  - `a_coordinators_immediate_use_backup_is_not_echoed_back_to_it`
- Prefix `board::tests::failover::qm04::`:
  - `qm_a12_standing_attention_observed`
  - `qm_a13_a29_lead_swap_and_second_refusal_observed`
  - `qm_lead_three_paths_injected`
  - `qm_a12_only_fresh_messages_retry_observed`
  - `qm_a28_no_effect_and_stale_done_observed`
  - `qm_lead_recheck_before_commit_observed`
  - `qm_lead_unproven_reopen_without_pane`
  - `qm_lead_rate_and_operative_hold_observed`
  - `qm_a12_held_reopen_and_clean_turn`
  - `qm_lead_pending_credit_eof_observed`
  - `qm_exchange_interruption_keeps_target_observed`
  - `qm_exchange_close_records_proof_before_waiter_observed`
  - `qm_exchange_proven_by_its_watcher_before_its_owner_looks_is_made_once_observed`
  - `qm_exchange_assignment_during_stop_observed`
  - `qm_exchange_assignment_while_blocked_injected`
  - `qm_exchange_backup_stopped_observed`
  - `qm_exchange_backup_stopped_after_block_injected`
  - `qm_exchange_replaced_backup_observed`
  - `qm_exchange_model_reasons_observed`
  - `qm_exchange_clear_after_proof_injected`
  - `qm_exchange_superseded_keeps_new_actor_observed`
  - `qm_exchange_effort_or_args_clear_after_proof_injected`

### `b07_host_failover_worker` — `cf-host --lib` (32 tests)
- Prefix `board::tests::failover::qm04::`:
  - `named_continuation_observed`
  - `held_without_backup_observed`
  - `a_move_whose_leftovers_are_not_confirmed_gone_starts_nothing_until_they_are_injected`
  - `credit_on_critical_done_moves_once_and_backup_refusal_stays_observed`
  - `backup_eligibility_and_safe_note_observed`
  - `stale_paused_or_stopped_does_nothing`
  - `hold_visible_during_stop_cancel_retains_original_protection_observed`
  - `interrupted_proven_move_waits_for_explicit_recovery_observed`
  - `unconfirmed_move_keeps_stage_until_explicit_recovery_injected`
  - `same_target_replacement_keeps_its_stage_observed`
  - `person_owned_named_move_has_history_and_no_person_notice_observed`
  - `rate_is_one_note_and_exit_is_not_a_second_failure_observed`
  - `missing_handle_is_neither_proof_nor_a_generic_move_observed`
  - `reopened_unproven_key_blocks_even_when_retired_but_not_a_fresh_key`
  - `protected_rollback_and_orderly_close_observed`
  - `qmfix_reviewed_eof_counts_unread_start_observed`
  - `qmfix_reviewed_eof_after_read_tells_once_observed`
  - `qmfix_pending_error_preserves_failed_link_restart_observed`
  - `qmfix_verified_inbox_is_free_after_usage_observed`
  - `qmfix_sibling_ordinary_move_is_independent_injected`
  - `qmfix_legacy_stage_explicit_start_observed`
  - `qmfix_stopping_only_backup_holds_with_one_note_observed`
  - `qmfix_invalid_grant_cannot_become_ordinary_exit_observed`
  - `qmfix_new_error_retires_pending_done_observed`
  - `qmfix_explicit_operations_preserve_after_turn_stage_observed`
  - `eof_after_reported_error_holds_usage_observed`
  - `eof_after_reported_done_holds_pi_usage_observed`
  - `eof_credit_moves_after_original_tree_proof_observed`
  - `eof_credit_unconfirmed_remains_blocked_injected`
  - `eof_cannot_authorize_dead_or_revoked_report_observed`
  - `qm12_a08_a14_a18_the_next_task_tries_the_worker_and_a_new_refusal_is_a_new_incident_observed`
  - `qm12_a28_a33_a_blocked_automatic_move_is_made_once_on_request_after_its_end_is_confirmed_injected`

### `b08_host_failover_qm05_qm06` — `cf-host --lib` (32 tests)
- Prefix `board::tests::failover::qm05::`:
  - `an_idle_workers_use_backup_changes_nothing_observed`
  - `a_lead_moves_only_its_own_tasks_and_others_are_refused_observed`
  - `an_after_turn_move_waits_in_the_ledger_and_is_made_once_at_rest_observed`
  - `a_replaced_or_stale_after_turn_move_is_made_once_or_not_at_all_observed`
  - `a_stop_or_pause_while_an_after_turn_move_waits_observed`
  - `an_unconfirmed_stop_while_an_after_turn_move_waits_blocks_it_injected`
  - `a_waiting_moves_run_that_ends_by_itself_is_its_stop_observed`
  - `a_waiting_moves_run_that_ends_by_itself_unconfirmed_blocks_it_injected`
  - `a_waiting_moves_run_whose_exit_is_held_for_review_is_its_stop_observed`
  - `a_waiting_moves_run_whose_exit_is_held_for_review_unconfirmed_blocks_it_injected`
  - `a_waiting_moves_run_whose_handle_is_gone_blocks_it_observed`
  - `a_waiting_move_whose_lead_was_removed_is_not_made_observed`
  - `a_lead_removed_while_its_moves_stop_is_awaited_moves_nothing_observed`
  - `a_cancelled_task_is_not_moved_after_its_turn_observed`
  - `a_task_given_while_a_move_waits_waits_in_line_and_the_move_is_made_observed`
  - `an_after_turn_move_whose_backup_is_busy_at_rest_is_withdrawn_seeded`
  - `an_orderly_close_proves_a_waiting_moves_run_and_the_next_host_makes_it_first_observed`
  - `an_orderly_close_without_proof_leaves_a_waiting_move_blocked_injected`
  - `a_waiting_move_left_by_a_host_that_did_not_close_stays_blocked_observed`
  - `qm12_a10_a_held_task_is_not_started_by_a_restart_or_resume_and_told_once_observed`
  - `a_proven_waiting_move_leaves_an_unrelated_unresolved_stop_unconfirmed_seeded`
  - `a_held_task_with_a_proven_stop_moves_on_an_explicit_request_once_observed`
  - `qm12_pair9_a_close_during_an_automatic_moves_stop_leaves_one_explicit_recovery_to_the_next_host`
  - `qm12_a15_a_named_tasks_after_turn_move_by_the_chief_or_its_lead_is_made_once_observed`
  - `qm12_a31_old_rows_let_lined_work_start_once_while_holds_stops_and_pauses_still_hold_observed`
  - `a_late_proof_is_waited_for_and_the_terminal_is_never_stopped_twice_observed`
  - `a_blocked_manual_move_waits_for_proof_and_one_explicit_request_injected`
  - `a_blocked_manual_move_starts_nothing_after_a_reopen_seeded`
- Prefix `board::tests::failover::qm06_live::`:
  - `a_retry_whose_run_its_watcher_proved_first_starts_once_observed`
  - `qm_a20_live_retry_starts_once_observed`
  - `qm_a20_live_retry_unconfirmed_stop_injected`
  - `qm_a20_live_retry_failed_launch_injected`

### `b09_host_held_assign_receipts` — `cf-host --lib` (31 tests)
- Prefix `board::tests::held_assignment::`:
  - `proven_hold_is_given_on_once_in_one_transaction_observed`
  - `proven_hold_to_a_busy_member_waits_at_the_end_of_its_line_observed`
  - `unconfirmed_hold_blocks_at_once_and_a_fresh_request_after_its_proof_commits_once_injected`
  - `ending_hold_joins_its_one_stop_replacement_and_replay_observed`
  - `ending_hold_joins_its_one_stop_and_blocks_injected`
  - `ending_hold_without_op_ids_by_the_person_observed`
  - `ending_hold_interrupted_commits_nothing_observed`
  - `a_stop_before_a_fresh_request_spends_only_the_waiting_one_observed`
  - `a_stop_before_a_fresh_request_spends_only_the_waiting_one_injected`
  - `ending_hold_not_confirmed_blocks_its_request_though_a_proof_came_late_injected_seeded`
  - `a_held_request_whose_pass_is_revoked_is_refused_not_answered_observed`
  - `waiting_held_assignment_is_never_settled_as_a_manual_move_seeded`
  - `held_assignment_keeps_every_refusal_observed`
  - `rate_stopped_task_is_still_already_given_out_observed`
  - `reopened_hold_blocks_without_proof_and_commits_once_with_it_seeded`
- Prefix `board::tests::move_receipts::`:
  - `a_retry_while_a_manual_move_awaits_its_late_proof_does_nothing_and_replays_the_move_observed`
  - `a_retry_while_a_manual_move_awaits_its_proof_replays_the_blocked_reply_injected`
  - `a_retry_while_a_move_of_two_tasks_awaits_its_proof_waits_for_the_whole_reply_observed`
  - `a_failed_call_leaves_no_claim_and_after_turn_keeps_its_replay_observed`
  - `a_pending_reservation_in_the_ledger_is_in_progress_until_its_owner_finishes_seeded`
  - `a_retry_while_the_first_call_keeps_the_turn_waits_for_its_reply_observed`
  - `an_accept_retried_with_its_op_id_replays_its_reply_once_over_observed`
  - `a_refusal_whose_backup_a_sibling_took_first_is_held_busy_at_its_commit_observed`
  - `a_pass_leaves_a_leads_manual_move_to_it_after_another_look_confirmed_its_end_observed`
  - `a_pass_leaves_the_persons_manual_move_to_it_after_another_look_confirmed_its_end_observed`
  - `a_pass_makes_a_manual_move_its_operation_let_go_unfinished_observed`
  - `a_leads_manual_move_proven_by_its_watcher_before_the_lead_looks_is_made_once_observed`
  - `the_persons_manual_move_proven_by_its_watcher_before_it_looks_is_made_once_observed`
  - `a_manual_move_whose_run_exits_by_itself_and_is_proven_before_its_owner_looks_is_made_once_observed`
  - `a_manual_moves_own_unconfirmed_end_stays_blocked_whatever_its_watcher_proves_later_injected`
  - `only_its_own_runs_proof_ends_a_protected_run_nothing_of_which_is_left_seeded`

### `b10_host_recovery` — `cf-host --lib` (32 tests)
- Prefix `board::tests::recovery::`:
  - `no_refusal_but_an_unavailable_model_holds_its_member_and_none_sets_a_time`
  - `a_terminal_left_in_its_error_never_wakes_the_delivery_loop_by_a_clock`
  - `try_again_recovers_a_terminal_in_its_error_once_only_where_work_waits_and_no_clock_does`
  - `a_report_other_than_an_error_forgets_a_try_again_and_try_again_takes_only_its_own_member`
  - `try_again_now_starts_again_a_terminal_left_in_a_credit_refusal_and_no_terminal_that_is_well`
  - `try_again_after_an_ordinary_error_ends_its_run_for_real_and_starts_it_once_on_its_conversation_observed`
  - `try_again_after_an_ordinary_error_whose_end_is_not_confirmed_starts_nothing_injected`
  - `a_coordinator_tried_again_with_nothing_to_read_is_recovered_by_the_first_message_that_comes`
- Prefix `board::tests::recovery::held_restart::`:
  - `a_fresh_message_from_the_person_after_the_proven_stop_starts_the_held_task_once_observed`
  - `a_fresh_message_from_its_lead_after_the_proven_stop_starts_the_held_task_once_observed`
  - `qm12_a11_a_held_task_started_again_and_refused_again_is_held_with_one_new_note_observed`
  - `an_unconfirmed_hold_refuses_start_first_until_its_proof_then_starts_once_injected`
  - `a_fresh_message_wakes_no_interrupted_transfer_or_blocked_assignment`
  - `a_fresh_message_whose_launch_fails_keeps_its_receipt_order_and_hold_and_tries_no_more_observed`
  - `a_fresh_message_to_stopped_or_paused_work_or_from_no_coordinator_wakes_nothing_later_observed`
  - `try_again_gives_up_a_blocked_move_once_its_end_is_proven_and_starts_the_task_on_its_member_injected`
  - `a_task_held_on_the_backup_it_was_moved_to_starts_there_and_keeps_where_it_came_from_observed`
  - `a_reopened_hold_starts_once_on_try_again_with_its_proof_and_not_without_it_seeded`
  - `an_answer_from_its_lead_after_the_proven_stop_starts_the_held_task_once_observed`
  - `an_answer_from_the_person_after_the_proven_stop_starts_the_held_task_once_observed`
  - `an_answer_too_early_or_to_stopped_or_paused_work_wakes_nothing_later_observed`
  - `a_start_whose_hold_cannot_be_ended_takes_its_run_back_and_keeps_the_hold_observed`
  - `a_run_taken_back_whose_end_is_not_confirmed_holds_all_until_its_proof_injected`
  - `an_answer_rolled_back_with_its_receipt_starts_nothing_and_once_kept_starts_the_task_once_injected`
- Prefix `board::tests::recovery::change_stop::`:
  - `change_restarts_once_after_its_own_end_observed`
  - `change_waits_for_its_own_end_injected`
  - `change_interrupted_during_its_stop_observed`
  - `change_start_failure_after_proof_observed`
  - `change_reopened_with_protection_injected`
  - `change_keeps_an_unfinished_early_read_for_its_start_observed`
  - `change_keeps_an_unfinished_early_read_through_an_unconfirmed_stop_injected`
  - `change_keeps_an_early_read_past_an_unanswered_pointer_observed`

### `b11_host_terminals_wire` — `cf-host --lib` (12 tests)
- Prefix `board::tests::terminals::`:
  - `stop_guard_clears_on_matching_end_observed`
  - `stop_guard_ignores_stale_and_sibling_ends_injected`
  - `stop_guard_keeps_slot_marker_order_injected`
  - `qm12_a34_automatic_move_then_acceptance_wire_injected`
  - `qm12_a34_backup_refused_too_keeps_the_origin_moved_wire_injected`
  - `qm12_a34_held_and_blocked_keep_target_and_assignee_apart_wire_injected`
  - `qm12_a34_lead_swapped_and_live_rate_wire_injected`
  - `a_use_backup_reply_keeps_each_target_apart_from_the_assignee_read_back`
  - `each_moves_reply_reads_its_assignee_back_whatever_its_outcome`
  - `a_use_backup_after_a_confirmed_stop_replies_moved_to_the_backup_observed`
  - `a_leads_use_backup_replies_with_no_moves_observed`
  - `a_use_backup_whose_stop_is_not_confirmed_replies_blocked_with_the_worker_injected`

### `b11b_host_views` — `cf-host --lib` (1 test)
- Prefix `board::views::tests::`:
  - `a_members_limit_and_its_terminals_waiting_move_are_the_hosts_own`

### `b12_proto_bindings` (and T-1010 `r06_proto_bindings`) — `cf-proto --lib` (68 tests)
- Prefix `board::export_bindings_`: `memberrole`, `tier`, `taskstate`, `withheld`, `messagekind`, `historyitemkind`, `historyitemmeta`, `historyitemview`, `projectview`, `memberspec`, `harnessreadiness`, `harnessview`, `memberview`, `boardlinkview`, `boardlinkstate`, `boardlinkaction`, `off`, `terminalview`, `taskview`, `limitkind`, `limitview`, `coverage`, `heldwhy`, `backuphold`, `nexttry`, `taskrefusalview`, `moveview`, `moveoutcome`, `slotwait`, `routeview`, `kepttask`, `checkview`, `messageview`, `boardview`, `notstarted`, `boardcall`, `boardreply` (37)
- Prefix `host::export_bindings_`: `sessionmode`, `hosterrorcode`, `fsentry`, `fsroot`, `updateblocker`, `panesummary`, `hostrequest`, `hostresponse`, `hostevent` (9)
- Prefix `lease::export_bindings_`: `desktopleaseholder`, `desktopleasewaiter`, `desktopleasesnapshot` (3)
- Prefix `models::export_bindings_`: `modelchoice`, `modellisting`, `freshness` (3)
- Prefix `osc7501::export_bindings_`: `programstate`, `blockedkind`, `osc7501record` (3)
- Prefix `rules::export_bindings_`: `rolerules`, `globalrules`, `globalrulesview` (3)
- Prefix `specs::export_bindings_`: `specvariant`, `specsoverride`, `appspecs`, `effectivespecs`, `bundledspecvariant`, `bundledspecmint`, `specssettingsview`, `specentry`, `specstreeview`, `specsfileview` (10)

### `b12b_proto_wire_tests` — `cf-proto --lib` (2 tests)
- Prefix `board::tests::`:
  - `quota_facts_are_additive_and_every_shape_round_trips`
  - `a_switch_reply_carries_each_move_and_an_older_one_reads_as_none`

### `b13_cf4_cli_mcp` — `cf4 --lib` (17 tests)
- Prefix `render::tests::`:
  - `the_board_shows_each_members_status_what_it_holds_and_why_it_is_held`
  - `member_status_names_paused_error_and_held_holders_not_busy`
  - `an_older_hosts_hold_is_its_kind_and_when_its_board_pause_ends_and_nothing_more`
  - `board_link_words_leave_held_its_own_reason`
  - `a_held_tasks_try_again_is_not_said_while_an_end_is_awaited`
  - `a_limit_is_worded_from_the_hosts_facts_alone`
  - `the_board_says_each_members_own_limit_once_and_each_tasks_refusal`
  - `each_refused_members_row_says_its_own_limit_once_whatever_its_role`
  - `a_task_assigns_reply_says_moved_in_line_or_blocked_as_the_host_sent_it`
  - `a_workers_use_backup_reply_is_each_move_as_the_host_did_it`
  - `a_leads_use_backup_reply_is_its_seat_as_the_host_replied`
- Prefix `catalog::tests::`:
  - `every_role_has_accurate_descriptions_without_stale_wording`
- Prefix `mcp::tests::`:
  - `assignment_and_backup_help_say_what_the_board_accepts_on_cli_and_mcp`
  - `a_use_backup_an_assign_and_the_board_over_mcp_say_what_the_command_line_says`
  - `a_refusal_and_a_bad_call_come_back_as_structured_tool_errors`
  - `each_role_is_offered_its_own_tools_and_no_others`
- Prefix `args::tests::`:
  - `the_help_says_where_a_task_takers_notes_go`

### `b14_cf4_switch_history` — `cf4 --test switch_and_history` (2 tests)
- `a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_a_crash`
- `a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_it_was_stopped`

### `b15_cf4_tasks_roles_quota` (and T-1010 `r01_cf4_tasks_roles_quota`) — `cf4 --test tasks_and_roles` (3 tests)
- `a_worker_out_of_quota_after_reading_your_answer_hands_the_task_and_the_answer_to_its_backup`
- `a_worker_refused_before_it_reads_your_answer_hands_the_task_and_the_answer_to_its_backup`
- `a_worker_out_of_credit_goes_to_its_backup_and_a_backup_out_of_quota_is_told_of_once`

### `b15b_cf4_tasks_roles_ordinary` (and T-1010 `r02_cf4_tasks_roles_ordinary`) — `cf4 --test tasks_and_roles` (2 tests)
- `a_task_whose_member_cannot_start_starts_over_with_its_backup_and_its_giver_is_told_once`
- `a_task_whose_harness_errs_or_asks_to_sign_in_and_stays_so_goes_to_the_backup`

---

## 3. T-1004 Baseline UI Vitest Exact Selections (`ui01` – `ui05`, 144 run + 156 filtered)

| Batch ID | File | Expected (Unique) | Filtered Out | Exact `--testNamePattern` |
|---|---|---:|---:|---|
| `ui01_words` | `src/app/words.test.ts` | 55 | 47 | `says when a start failed\|leaves out a failed start\|QM-A\|credit does not reset\|has one phrase for the coverage\|keeps a .* hold as the board's pause\|standing seat with no task\|host's next try\|Try again\|names and words that agree\|older host\|reads the host's facts before\|board pauses ready\|task's limit on that task\|held task is on hold\|Lead's switch to backup\|slot's wait rests on` |
| `ui02_cooldown` | `src/app/cooldown.test.tsx` | 52 | 0 | `a member's limit on the board\|the Board column\|why a task is in line\|names and words that agree` |
| `ui03_slots` | `src/app/slots.test.tsx` | 15 | 17 | `shows the board's pause on a slot card\|words every limit from the host's facts\|keeps the refusal on its member's card\|withholds Try again after the person's Stop\|offers no Try again in Settings\|shows a Lead's swapped seat\|names and words that agree\|tells what Try again cleared\|claims no restart for a terminal\|names a refused seat's retry\|tells a Lead's switch to backup\|names a worker's move by its tasks\|counts a long move's tasks\|gives an idle worker no move control\|draws Settings again once as a board pause ends` |
| `ui04_taskDrawer` | `src/app/taskDrawer.test.tsx` | 12 | 42 | `a task's refused attempt in its drawer\|names and words that agree` |
| `ui05_terminals` | `src/app/terminals.test.tsx` | 10 | 50 | `shares the expand button with an independent limit count\|older host's hold stands on its own\|keeps the live sibling's hold\|keeps the hold with its task\|keeps the same member's limit\|keeps a task's limit on that task's own card\|names a refused Chief seat's retry\|shows a running Lead's swapped seat\|names and words that agree` |

---

## 4. T-1010 Focused Retest Rust Batches (`r01` – `r06`, 142 tests)

- **`r01_cf4_tasks_roles_quota`** (`cf4 --test tasks_and_roles`, 3 tests): identical exact list as `b15_cf4_tasks_roles_quota` above.
- **`r02_cf4_tasks_roles_ordinary`** (`cf4 --test tasks_and_roles`, 2 tests): identical exact list as `b15b_cf4_tasks_roles_ordinary` above.
- **`r03_host_a01_a07_controls`** (`cf-host --lib`, 17 tests):
  - Prefix `board::tests::quota_records::`: `qm_a01_six_native_quota_records_move_the_task_to_an_eligible_backup_observed`, `qm_a03_a09_six_native_quota_records_hold_once_past_every_stated_reset_observed`, `qm_a05_a06_native_fable_and_pi_records_leave_the_other_member_free_observed`, `qm_a07_native_devin_rate_record_without_a_backup_is_one_note_and_no_fact_observed`
  - Prefix `board::tests::error_streaks::`: `qm_rate_neither_moves_nor_counts_as_an_error`, `qm_completed_turn_with_a_rate_refusal_stays_on_its_worker`, `qm_pi_status_cannot_revive_a_discarded_attempt`, `qm_record_only_rate_never_falls_through_to_an_ordinary_error`, `qmfix_pi_retry_error_observed`, `qmfix_pi_retry_done_observed`, `qmfix_reset_metadata_does_not_choose_a_worker_observed`
  - Prefix `board::tests::failover::qm04::`: `named_continuation_observed`, `credit_on_critical_done_moves_once_and_backup_refusal_stays_observed`, `backup_eligibility_and_safe_note_observed`, `person_owned_named_move_has_history_and_no_person_notice_observed`, `rate_is_one_note_and_exit_is_not_a_second_failure_observed`, `qm12_a08_a14_a18_the_next_task_tries_the_worker_and_a_new_refusal_is_a_new_incident_observed`
- **`r04_host_manual_moves_group5`** (`cf-host --lib`, 36 tests):
  - Prefix `board::tests::failover::`: `a_coordinators_immediate_use_backup_is_not_echoed_back_to_it`, `an_unavailable_model_rests_its_member_alone_and_the_persons_use_backup_rests_no_one`
  - Prefix `board::tests::failover::qm04::`: `qm12_a28_a33_a_blocked_automatic_move_is_made_once_on_request_after_its_end_is_confirmed_injected`
  - Prefix `board::tests::failover::qm05::`: all 28 tests listed under `b08_host_failover_qm05_qm06` above
  - Prefix `board::tests::terminals::`: `a_use_backup_reply_keeps_each_target_apart_from_the_assignee_read_back`, `each_moves_reply_reads_its_assignee_back_whatever_its_outcome`, `a_use_backup_after_a_confirmed_stop_replies_moved_to_the_backup_observed`, `a_leads_use_backup_replies_with_no_moves_observed`, `a_use_backup_whose_stop_is_not_confirmed_replies_blocked_with_the_worker_injected`
- **`r05_host_manual_receipts`** (`cf-host --lib`, 16 tests):
  - Prefix `board::tests::move_receipts::`: all 16 tests listed under `b09_host_held_assign_receipts` above.
- **`r06_proto_bindings`** (`cf-proto --lib`, 68 tests): identical exact list as `b12_proto_bindings` above.
