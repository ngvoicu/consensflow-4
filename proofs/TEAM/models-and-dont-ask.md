# A team launched with models picked from each harness's list, and no arguments (2026-12-02)

The owner: "The first milestone I want to try is choosing a discovered model and effort in the desktop app and launching a team without typing harness arguments." This is the end of phase 2 of the team spec. Phase 1 had to come first, because the arguments field carried each harness's trust until then.

## What changed for you

**New project and Project settings.**
- As either dialog opens, the host reads every installed harness's own model list.
- You pick a member's model from that list, then an effort the model lists, with Refresh beside it.
- There is no field for the harness's arguments. A member that had arguments shows them as they are, with Clear.
- A list that could not be read says why, and no older list is shown in its place.
- Edit keeps a member's model even when it is not in the list now.

**Every team member starts without asking.** Each harness's adapter trusts the project's folder for that one launch, and starts the harness in its own mode for acting without asking first, as ConsensFlow 3 does. Board approval stays your switch, off by default.

**The host checks every pick** against the list it was picked from: a model the harness does not list, one it will not run, or an effort the model does not take is refused, with why.

**On the command line.**
- `cf4 models <harness> [--refresh]` shows a harness's list.
- `cf4 team add` and `cf4 team change` take `--model` and `--effort`.
- `cf4 board` shows each member's model and effort, e.g. `devin (swe-2-1 · low)`.

## The live proof, in the built window on this Mac

`scripts/app-run.sh <harness>`, on the build of `fdbd812`.
- Step 1 now picks each member's model in the New project form, from the list the harness gave the form, and checks that no member was given arguments.
- The rest is as before: a question, approvals, a send-back, two restarts, and the Lead's recall.

| Harness | Picked from its own list | Verdict | Harness questions |
|---|---|---|---|
| Pi | `openai/gpt-5.6-luna`, its own effort (127 listed) | ✅ 13 of 13 ([run](runs/milestone-pi/)) | none |
| Codex | `gpt-6.2-sol` at `low`, its default (10 listed) | ✅ 13 of 13 ([run](runs/milestone-codex/)) | none |
| Muse Code | `muse-wonder-1.0` at `high`, its default (4 listed) | ✅ 13 of 13 ([run](runs/milestone-muse/)) | none |
| Devin | `adaptive` (80 listed) | ◐ 11 of 12 ([run](runs/milestone-devin/)): its Lead does not come back in its own conversation after a restart (no Devin conversation is kept yet, TEAM-33) | none; before, Devin asked 17 times a run |

**Settings files.** The harnesses' settings files kept their times across all four runs ([before](runs/milestone-settings-times-before.txt), [after](runs/milestone-settings-times-after.txt)). The one exception is `~/.claude.json`, Claude Code's own record of sessions, which this Claude Code session also writes.

**Phase 1 alone.** The same scenario with no arguments, before the pickers: Pi, Codex and Muse Code 13 of 13, Devin 11 of 12, with no harness question ([runs](runs/)). Muse Code failed once at step 3: the brief was typed and its Enter did not take. Its rerun passed, and so did the run with the pickers.

## Each harness's list, read live

From a scratch host on this Mac with `cf4 models <harness>`, reading only, with no model turn ([the lists](runs/model-reads/)):

| Harness | Models listed | Took |
|---|---|---|
| Pi | 127 (every provider Pi has) | 3 s |
| Codex | 10 | 1 s |
| Claude Code | 4 | 1 s |
| Muse Code | 4 | 1 s |
| Devin | 80 | 1 s |
| agy | 4 | 3 s |

- **Claude Code** is read in a config folder of ConsensFlow's own (`<home>/model-lists/claude`), never `~/.claude`.
- **Settings.** The settings files kept their times, `~/.claude.json` aside as above.

## How each harness is started without asking, and its model and effort

| Harness | Folder trusted for the launch | Not asking | Model | Effort, for one run |
|---|---|---|---|---|
| Claude Code | (no such flag; you trust a folder once) | `--permission-mode bypassPermissions`, with its acceptance dialog skipped in the launch's own settings | `--model` | `--effort` |
| Codex | `-c projects={"<folder>"={trust_level="trusted"}}` | `--dangerously-bypass-approvals-and-sandbox` | `-m` | `-c model_reasoning_effort="<e>"` |
| Pi | `--approve` | (asks nothing) | `--model provider/id` | `--thinking` |
| Devin | `--respect-workspace-trust false` | `--permission-mode dangerous` | `--model` (the id carries the effort) | (in the id) |
| Muse Code | (in `--yolo`) | `--yolo` | `--model` | `-c reasoning_effort="<e>"` |
| agy | `--settings {"trustedWorkspaces":["<folder>"]}` | `--dangerously-skip-permissions` | `--model` | `--effort` |

**Two checks in a throwaway home, for Muse Code.**
- `--yolo` wrote no settings or trust file.
- `--reasoning-effort low` wrote `"reasoning_effort": "low"` into Muse's settings file, so it is never used. Its one-run `-c reasoning_effort="low"` wrote nothing.

**Your own words win.** A person's own argument on trust or mode, on a member made before this, is kept, and nothing is doubled.

## Not yet

- **Claude Code's run without asking is not shown live.** It needs a folder Claude Code already trusts, and the app run's is a worktree of this repository. In bypass mode its commands would run unasked in a folder that shares this repository's git. That waits on you.
- **agy was not run,** to spare its sign-in. Its list reads.
- **A member is not yet named from its model,** as ConsensFlow 3 names one (`@claude-opus-5-5-high`). The names are still yours, prefilled `lead1` and `w1`. That moves to phase 6, the slots.
