# A Lead finishes A and starts B; the Chief checks A later and sends a defect back while B is under way (2026-12-01)

The owner, 2026-12-01: "The Lead owns finishing a feature. The Chief owns independent review." And: "Use Pi for the second Mac demo. In a plain folder, show the Lead finishing A and starting B while the Chief is offline. Bring the Chief back, show it receiving A exactly once, then have it check A and send a defect back while B is underway. With approvals off, I should never have to relay a message or click Accept." (`.specs/inputs/coordination/owner-2026-12-01-lead-finish-and-check.txt`)

## To run it

```sh
scripts/demo-lead.sh pi
```

The window opens. The Chief is stopped, and lead1's terminal is running (the eye on its row shows it). Type the brief the script prints into lead1's terminal and press Enter:

> Please build two features in this project, one after the other. Feature A: a file named hello.txt holding the single word hi. Feature B: a file named bye.txt holding the single word bye. For each: put it on the board, give the writing of its file to a worker, and when the worker reports, read the file yourself and check that it holds exactly its word before you accept the worker's task; then finish the feature and go straight on to the next. For B, before you finish it, also give the other worker a task to read bye.txt on its own and report its exact bytes, and accept that too. The Chief is away and will check your results when it is back.

B has one worker step more than A, so that it is still under way when the Chief is back (runs 4 and 5; runs 1 to 3 had a B as short as A, and the defect reached the lead one Lead turn before B's finish).

Nothing needs a click after that.

1. The script waits for A to be finished and B to be in the Lead's hand, with exactly one message waiting for the Chief: A's result.
2. It then changes `hello.txt` to `hi!`. This is a planted defect for the Chief to find on its own.
3. It starts the Chief and prints the verdict. Closing the window ends everything.

Without the window: `WINDOW=0 scripts/demo-lead.sh pi`. The script then writes the brief to lead1 itself.

## What the board does now

| | |
|---|---|
| **The Lead finishes** | `cf4 task finish` makes the feature **Finished by Lead** and queues its one result for the Chief in the same change. With no Chief, the result goes to the person. The Lead then holds nothing and can open its next feature at once. Routine worker reports stay with the Lead. |
| **The Chief checks** | The result tells the Chief that what it checks, and when, is its own decision. It records what it verified with `cf4 task check <T-n> "<what>"`. Only then does the board show **Checked by Chief**, and it writes the check to the person in the Chief's own words. `cf4 task accept` on a Lead's feature is refused, and the refusal says how to check. |
| **A defect** | `cf4 task rework` on a finished or checked feature makes it **Reopened**, removes its check, and writes the defect to the Lead. The feature in the Lead's hand and its workers' tasks are left exactly as they were. The Lead finishes the reopened feature again by naming it. A finish that names no feature is refused while another is reopened. |
| **The board asks once** | A Lead whose turn ends with these conditions is asked once, by the board, whether the feature is finished: a feature open, no task it gave still out, no question of its own waiting, and nothing to read. Only the Lead's own explicit finish queues the result. |

## What ran

On this Mac, at `6248b8f` and later. Every team member was Pi 1.7.0 with `openai/gpt-5.6-luna` and `--thinking low`: a Chief, lead1, and workers w1 and w2. Each run had a new plain folder with no git.

| Run | Verdict | Brief to the Lead | Time | What the Chief recorded it verified |
|---|---|---|---|---|
| `runs/pi-1-passed.log` | **DEMO PASSED** | `cf4 say lead1` (`WINDOW=0`) | about 80 s | A: "Verified independently with Python: hello.txt raw bytes are exactly b'hi' (2 bytes)…"; B: the same for bye.txt |
| `runs/pi-2-passed-script-edited-mid-run.log` | **DEMO PASSED** | `cf4 say lead1` (`WINDOW=0`) | about 70 s | A: "Verified independently with wc -c and xxd: hello.txt is exactly 2 bytes, hex 68 69…"; B: the same for bye.txt. Afterwards the script exited 1, because I edited it while it ran (`sh` reads a script as it goes). The verdict line above that is the run's own |
| `runs/pi-4-app-passed.log` | **DEMO PASSED** | one board message (`cf4 say lead1`), with `scripts/demo-lead.sh pi` and the built app open | about 2.5 min | A: "Verified hello.txt directly with `wc -c` (2 bytes) and `xxd -p` (6869)…"; B: the same for bye.txt (627965). The defect (m-9) went back long before B's result (m-16). Afterwards I ended the app with a signal and the script stopped before printing the verdict (exit 143); it now prints it however the app ends |
| `runs/pi-5-passed.log` | **DEMO PASSED**, exit 0 | `cf4 say lead1` (`WINDOW=0`), the final script | about 2 min | A: "Verified hello.txt directly: read shows `hi`; `wc -c` reports 2 bytes…". The defect (m-8) reached lead1 before B's first worker had reported |
| `runs/codex-1-passed.log` | **DEMO PASSED**, exit 0, on **Codex** (`gpt-5.6-luna`, low) | `cf4 say lead1` (`WINDOW=0`), the final script | about 6 min | A: "Independently ran `od -An -t x1c hello.txt`; it reports exactly 68 69 0a…"; B: the same for bye.txt. The defect (m-9) went back before B's result (m-16) |
| `runs/pi-3-window-pages-passed.log` | **DEMO PASSED** | typed into lead1's terminal in the window's pages (`WINDOW=pages`, in a test browser) | about 50 s from Enter | A: "Read hello.txt directly; it contains exactly `hi` with no exclamation mark or extra content."; B: "Read bye.txt directly; it contains exactly `bye`…". You wrote 0 board messages |

**In all five runs, in this order** (from `cf4 messages --all`, kept in each log):

1. lead1 gave A's file to w1, read it, accepted w1's task, and finished A, while the Chief was stopped. The one message for the Chief was A's result.
2. lead1 opened B at once and gave its file to w1 (in runs 4 and 5, then a second task to w2 to read bye.txt on its own).
3. The script changed hello.txt to `hi!` and started the Chief.
4. The Chief was brought A's result once. It read the file's bytes on its own and sent the defect to lead1 with `cf4 task rework`. Run 1's defect, in the Chief's words: "hello.txt is incorrect: verified with Python that raw bytes are b'hi!\n' (4 bytes), not exactly b'hi'".
5. B and w1's task under it went on unchanged. lead1 fixed hello.txt itself and finished A again by name, which brought the Chief one new result. The Chief checked A.
6. lead1 finished B, and the Chief checked B.

Each check reached the person as a note from the Chief. The board's other two notes to the person say that the Chief was stopped with something waiting, and later that it had read it.

**No harness settings file changed** in any run, apart from `~/.claude.json`, which the Claude Code session running the checks writes itself (names and times only).

**The built app** (`pictures/app-chief-checks-b.png`, run 4): the Chief, in its own terminal, runs `wc -c` and `xxd -p` on bye.txt and records its check with `task_check`.

**The window's pages** (`pictures/`), against run 3's host:
- lead1's terminal as it finishes A;
- the board while A is sent back: T-1 marked **Reopened** under Working, beside T-3;
- T-1's drawer once checked: "Checked by Chief", with what the Chief verified.

The pages ran in a test browser through the dev server's bridge, not in the built app; the built app shows the same pages. The last picture was taken from the run's store, reopened paused by a new host after the run ended.

## Tests

On the stand-in harness (`crates/cf4/tests/contract.rs`, `crates/cf-engine/src/board.rs`):

- The demo end to end, with its verdict: `a_lead_finishes_a_and_starts_b_while_the_chief_is_away_and_the_chief_sends_a_defect_of_a_back_while_b_is_under_way`.
- The once-only ask, with each of the three ways a harness hands over what the agent said: `a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_{says_nothing,leaves_what_was_said_in_a_file,says_it_with_its_report}`. The file case fails when the host's own check of a lead's turn end is taken out.
- The finish and its result as one change across a crash: `a_leads_finish_and_its_result_are_kept_whole_or_not_at_all`.
- A feature given by the person, which the Chief checks rather than accepts, and which comes back beside the next: `a_feature_given_to_a_lead_is_finished_by_it_checked_by_the_chief_and_comes_back_beside_the_next`.
- In the engine:
  - the Lead freed, with one result and no second;
  - a check only by the owner and only of a finished feature;
  - a defect leaving B and its worker task identical;
  - a finish that names nothing, refused while a feature is reopened;
  - no ask while a task is out or a question waits;
  - with no Chief, the result going to the person, who checks it.
- The verdict's own cases (`crates/cf4/src/demo.rs`) fail the demo when:
  - B is finished before the defect;
  - two results come from one finish;
  - a check is recorded on wrong bytes;
  - a check is recorded with no defect sent;
  - the person relays a message.

396 Rust tests pass and none fail (61 live tests are run by hand); 178 window tests pass; clippy is clean for the Mac and for 64-bit Windows.

## Not tried, or known

- **A message of yours fails the verdict.** Anything you write on the board beyond the brief counts as a relay. To ask the Chief what it checked, type in its terminal.
- **The board's ask was not seen live.** Each real Lead finished its features itself. The ask is tested on the stand-in only.
- **Who fixed A:** in all five runs lead1 fixed the one-byte defect itself, which its role allows ("yourself or with a worker"). w2 was never used: w1 was free each time.
- **The defect was planted** by the script. That the Chief went to the file's bytes on its own was its own choice: the board's result text leaves what to check to it.
- **Pi and Codex ran this demo live.**
  - **2026-12-05 fresh pass on Codex (`abe91de`, `WINDOW=0 MODEL="" EFFORT="" LIMIT=420 sh scripts/demo-lead.sh codex`, 4 m 32 s, `gpt-5.6-luna`):** `DEMO PASSED`. `lead1` finished `T-1` (`hello.txt`) via `w1` (standard worker) while `chief` was stopped and opened `T-3` (`bye.txt`). Exactly one result (`m-4`) waited for `chief`. With `hi!\n` planted in `hello.txt`, `chief` started, independently found the defect, and sent `m-8` rework while `T-3` was under way. `lead1` delegated `T-5` (`Repair hello.txt`) and `T-6` (`Verify bye.txt bytes`) to `w2` (light worker) beside `T-3`, re-finished `T-1` (`m-13`) and finished `T-3` (`m-16`). `chief` verified both files independently with `wc -c` and `od -An -tx1 -v` (`68 69` and `62 79 65`) and recorded `Checked by Chief` on both (`m-14`, `m-17`). 1 message written by the person (the brief), 0 clicks, 0 relays.
- **Coordinators in the window (`LEAD-17`, `LEAD-18`, `LEAD-15`):** `ProjectSettingsDialog` manages Chief + up to 3 leads apart from the slot grid (with Switch and explicit-handover Remove), `Board` renders `Finished by Lead` vs `Checked by Chief`, and `TaskDrawer` shows the check record.
- **Multi-lead + 3-lead + Chief:** proven live on macOS and Windows (`proofs/CANDIDATE/three-leads.md`, `CAND-19`/`CAND-20`), plus `LEAD-07`/`LEAD-11`/`LEAD-14`/`LEAD-15` engine and real-host integration tests (`abe91de`).
