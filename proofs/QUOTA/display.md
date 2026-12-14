# QUOTA — display contracts and the QM-A27 visual check (QM-14)

**This file records Chief m-3320's two approved display contracts, traced in the current source, and the one bounded QM-A27 visual check. fe2 reported that check in T-1002 and lead1 examined it. This is not a QM-14 result or sign-off. Matrix outcomes, commands, counts and logs are t2's records in this folder. The author of this file ran, built or rendered nothing, and could not open the pictures.**

Written by w1 for T-1006 (lead1), 2026-12-13. Spec: `.specs/quota-management/SPEC.md`:

- task QM-14, under "Phase 5 — Proof"
- the QM-A27 and QM-A33 rows of the "Acceptance matrix"
- the "Decision Log" row of 2026-12-13, "Two wording and contract resolutions (Chief m-3320)"

Labels:

- **[source]**: read by w1 in the current tree.
- **[test source]**: an assertion in a test file that w1 read but did not run.
- **[reported]**: stated by fe2 (T-1002) and checked by lead1. w1 had no access to it.

## Revision

- Shared `HEAD` is `799c9c3`, plus uncommitted changes in the working tree. Those changes include other members' pending work, so not every edit belongs to T-619.
- The UI scope hash is `git diff --binary HEAD -- <17 paths> | shasum -a 256`, which gives `ec1cdbff5c1f4f5ed6a0133db178853751dfad489ff7a74e56dfb6266e564dea`. lead1 reported it stable. w1 recomputed it through a pipe on 2026-12-13 and got the same value. The 17 paths:
  - In `apps/ui/src/app/`: `words.ts`, `hooks.ts`, `Cooldowns.tsx`, `Board.tsx`, `TaskDrawer.tsx`, `TerminalCard.tsx`, `SlotGrid.tsx`, `Dialogs.tsx`, `dialogs/ProjectSettingsDialog.tsx`, `words.test.ts`, `cooldown.test.tsx`, `slots.test.tsx`, `taskDrawer.test.tsx` and `terminals.test.tsx`.
  - In `apps/ui/src/styles/`: `board.css`, `dialogs.css` and `dock.css`.

## Contract 1: the four unavailable-backup reasons name no backup (m-3320 (1))

`BackupLeft`, `BackupStopped`, `BackupBusy` and `BackupHeld` carry only the reason. They do not work out a backup from today's team. `MoveNotCommitted`, `Moving`, `Blocked` and `Moved` name the destination the host recorded.

- **Wire [source].** In `HeldWhy` (`crates/cf-proto/src/board.rs:797–816`):
  - `BackupLeft` and `BackupStopped` carry no fields.
  - `BackupBusy { task }` carries only the `T-<n>`.
  - `BackupHeld { hold }` carries only a `BackupHold` kind: `model`, `errors` or `other` (`:822`).
  - `MoveNotCommitted { to }` (`:813`) is the one held reason that names a member.
  - `Coverage::Moving`, `Blocked` and `Moved` (`:771–791`) carry `to` as recorded.
- **Engine [source].** In `coverage_shown` (`crates/cf-engine/src/board/views.rs:45–80`):
  - With no recorded `to_member_id`, `to` is empty (`:46–49`).
  - Otherwise the recorded destination ID becomes a name through `party_name` (`:252–258`), which reads `ledger.member` for that one ID. It is called for limits at `:292`, and for tasks at `:409` through `task_refusal_shown` (`:83–91`).
  - The four unavailable-backup reasons map without any member (`:54–63`), so nothing is worked out from today's team.
  - `MoveNotCommitted`, `Moving`, `Blocked` and `Moved` take the recorded `to` (`:66`, `:69–71`).
- **Words [source].** The UI and the CLI/MCP use identical phrases:
  - UI: `heldWhyWords` (`apps/ui/src/app/words.ts:144–165`, the four phrases at `:149–155`).
  - CLI and MCP: `held_why_words` (`crates/cf4/src/render.rs:186–204`).
  - The phrases: "backup left", "backup stopped", "backup busy with T-11", and "backup held: model unavailable" (or "repeated errors", or "on hold").
  - Coverage phrases name only the recorded `to`: `coverageWords` (`words.ts:173–192`) and `coverage_words` (`render.rs:208–224`).
- **Move replies keep the assignee separate [source].** `MoveView` (`board.rs:865–874`) carries `to` and the ledger's `assignee` as separate fields. Its documentation says "neither is worked out from the other".
- **Tests [test source].**
  - `words.test.ts:337–353`: one phrase for each coverage, including the four reasons with no backup name.
  - `views.rs:773`: `held_and_blocked_tasks_keep_their_slot_waiting_and_say_why`, which maps each kept reason.
  - `board.rs:2272`: `quota_facts_are_additive_and_every_shape_round_trips`.

## Contract 2: a blocked `task assign` returns the typed task (m-3320 (2))

When a held task's `task assign` cannot confirm the stop, the reply is the durable `BoardReply::Task` with the task as recorded. The assignee stays @w3, and `refusal.coverage` is `Blocked { to: "w4" }`. The reply reads "Move of T-9 to @w4 blocked: its terminal did not confirm its stop". It claims no success and no transfer.

- **Host [source].** `crates/cf-host/src/board/held_assignment.rs:1–17` names three cases and says every outcome answers with `BoardReply::Task`.
  - Case 3, at `:264–275`, is one ledger transaction. It stages the move, calls `block_held_move`, builds `BoardReply::Task { task: task_view(recorded) }` and stores the `op_id` receipt (`:273`).
  - A joined request, whose stop was still `Ending`, finishes the same way under the turn (`:424–443`).
- **Engine [source].** `block_held_move` (`crates/cf-engine/src/board/handover.rs:1273–1294`):
  - It refuses if the stop is proven.
  - Otherwise it ends the stage with `HandoffOutcome::Blocked` and re-reads the task.
- **Ledger [source].** `write_outcome` (`crates/cf-ledger/src/tasks.rs:603–642`) handles a blocked outcome as follows:
  - It requires no stop proof.
  - It sets the refusal's coverage to `blocked`, with `to_member_id` set to the staged target.
  - It freezes the pending row (`blocked = 1`).
  - It does not change the task's assignee, so the reply's assignee is still @w3.
- **Replay [source].** In `crates/cf-host/src/board/dispatch.rs:405–455` and `replay_receipt` (`:220–239`), a receipt is keyed by the caller's scope, the `op_id` and the request's digest. The caller's checks still apply.
  - A valid retry by the same caller, in the same scope, with the same `op_id` and a matching digest, returns the completed blocked receipt. The assignment is not repeated.
  - A changed request under that `op_id` is rejected (`:229–230`).
  - A reservation still pending is answered as still under way (`:234–235`).
- **CLI and MCP [source, test source].**
  - `task_refusal_words` (`render.rs:331–348`) puts the recorded refusal after the task line. That line's assignee column shows w3.
  - Test `a_task_assigns_reply_says_moved_in_line_or_blocked_as_the_host_sent_it` (`render.rs:4860`) builds a fixture at `:4886–4890`: assignee `w3`, `Blocked { to: "w4" }`.
  - For both `Channel::Cli` and `Channel::Mcp`, it expects `T-9  queued  w3  Fix  (Usage limit reached · refused 14:02 UTC on @w3 / Move of T-9 to @w4 blocked: its terminal did not confirm its stop)` (`:4914–4917`).
  - For the person, the same test expects the line to offer `cf4 task assign T-9 <member>`.
- **UI [source, test source].**
  - The drawer's give handler (`apps/ui/src/app/TaskDrawer.tsx:141–153`) reports a move as done only when the recorded assignee is the member chosen.
  - Otherwise it shows the recorded coverage through `coverageWords` as an alert. With `Blocked { to: "w4" }` on T-9, that gives "Move of T-9 to @w4 blocked: its terminal did not confirm its stop." This exact @w4 string in the UI is traced from source only.
  - The UI test exercises the same path with @w5 (`taskDrawer.test.tsx:1167`, `:1188–1190`).
- **Error path kept [source].** `held_assignment.rs:166–167` covers a hold with no recorded stop. It returns a refusal error, "T-9 was not moved: @w3's terminal did not confirm its stop", not a typed receipt. The Decision Log leaves such outright error paths unchanged. The UI shows the host's words (`taskDrawer.test.tsx:1198–1201`).

## QM-A27 visual check (fe2 T-1002, examined by lead1) [reported]

Chief m-3320 approved one bounded check: a single isolated, nonpersistent offline render of a synthetic fixture. It covers the compact Board at 679 px, the collapsed rail, the folded band and Settings.

### Renderer

- macOS WebKit, driven by a fixture driver that fe2 compiled with the system `swiftc`.
- Dark theme, with a fixed clock of 13 Jan 2027 15:00 local.
- The current App, words, styles and bundled fonts were served from memory by a local Vite with no source map. That bundle was never saved; the four PNGs below were.
- The page used only `fixture://localhost`. Resource, connection and navigation policies turned external requests off, and fe2 saw no other requests.
- The data was nonpersistent.

### OS framework boundary

These are outside this attestation:

- WebKit's OS-managed helper processes and sandboxes
- the AppKit window server
- the system compiler launcher

There is no packet capture.

### Runs

- The first driver runs exited 72 (a wrapper mistake) and 75 (fixture link mistakes) and made no pictures.
- The final build and driver exited 0 and made four PNGs, after several in-memory page loads for sizing.
- No live app or host was involved.

### Pictures

The pictures are kept privately in the ignored folder `target/t1002-fe2-48b628e2/png/` until T-974 finishes. They are not tracked, and they are not copied here.

| File | Pixels | Bytes | SHA-256 |
|---|---|---|---|
| `t1002-qm-a27-rail.png` | 116×1744 | 33553 | `883f3e6a4cd07f0db1682249ce1bc28d2d465ff463f5fa25ab458dd6ec85fc62` |
| `t1002-qm-a27-folded-band.png` | 719×811 | 117409 | `0ee3fdf7076ac8a52da672b08a54e5b5ebd58f958697d632aa4ade309896e988` |
| `t1002-qm-a27-compact-board-679.png` | 719×1378 | 158887 | `0ecb2035bcc67bfc3f645e10850211dacd260af25b79409126ce05e57cdf1a30` |
| `t1002-qm-a27-settings.png` | 1400×2186 | 338315 | `69c6ef0f8ab1dbd2ef845d1da283156f7bc85a8470e3c9493b9429d40b263703` |

### What lead1 checked

- **Files:** all four pictures by eye, plus their sizes, headers and hashes, and the 17-path UI hash above.
- **Collapsed rail:** 3 on hold, 1 limit.
- **Frontend band:** 1 hold and 1 limit, alongside "needs attention".
- **Words:** the full words in titles and read text were checked through a mounted test (`apps/ui/src/app/cooldown.test.tsx:982`).
- **Narrow rules:** `cooldown.test.tsx:1510` checks mounted markup against the `board.css` rules for under 680 px. It does no actual layout.
- **Related Settings test source:** `apps/ui/src/app/slots.test.tsx:527` words each limit on its own card in Settings, for the Chief, a Counsel, a Lead and backups.
- **Compact Board:** no clipping or overlap was evident. The window is 719 px wide; minus 20 px on each side, the content is 679 CSS px.
- **Settings:** no clipping or overlap was evident. It shows the same Chief, Counsel, primary and backup list, with the applicable actions, strings and wrapping. The primary, fe2, has no extra hold, and the backup, fe2-b, holds T-21.

### Limits

- Nothing is approved at 358 px or narrower.
- There is no proof for assistive technology, hover or focus, OS-drawn tooltips, or motion.
- No further rendering was done.
- w1 did not open, re-render or verify the pictures.
