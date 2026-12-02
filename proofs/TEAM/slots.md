# One team member per role and tier, the backup, the suggested team (the team spec's phase 6)

Built on a branch by a subagent (TEAM-26 to TEAM-31), reviewed and merged into main at `90571d2`. Fixed afterwards on main: a race in the move to the backup (`796874d`), and the suggested team's Codex model id (`04d8d39`).

## What it does

- **A slot.** A role at a tier holds one team member. Adding another member there is refused, naming whose it is. One member may hold several roles at its one tier, a slot each (`cf4 team role <name> add|remove <role>`).
- **Routing.** A task for a role and tier goes to its slot's member. With nobody there, it goes to the nearest tier of that role that is held, never into Critical unless asked. With none held, or the member stopped, it waits and is never refused, and goes to whoever takes the slot. A task given by name has no slot.
- **The backup.** Each member may have one, on any harness and model (`cf4 team backup`). A task moves to it only when the member cannot run it:
  - its terminal could not be started twice;
  - its harness ended at start twice;
  - an error of its harness's own stands;
  - a sign-in still stands after 4 s.

  The task starts over in the backup's own terminal, told to look for partial changes, and finishes there. Whoever gave it gets one line. The Chief, a Lead, the image designer and a backup have no backup.
- **The grid.** Project settings and New project show a row per role and a column per tier. A held slot shows its member, what it runs on, and its backup. Members that shared a slot before the rule stay; the earliest added takes the tasks, and the grid says to remove the others.
- **Suggest a team.** ConsensFlow 3's team, shipped with the app: Claude Code for the work and the hardest calls, Codex reviewing and testing. It fills empty slots only, at models and efforts a fresh read of each harness lists. Anything it cannot fill is skipped and said so.
- **The store.** Layout 29, with layout 28 frozen and brought up whole. Protocol 14.

## Tests

- 750 Rust tests and 216 of the window's tests pass on main, with clippy and the format check clean (`scripts/check.sh`).
- Seen failing first: the backup tests, the slot grid's and Suggest a team's window tests, the refusal test, the agents' wording test, `cf4 team suggested`, the protocol version, and each model the shipped team names checked against the lists read live on this Mac.

## The app run through the new form ([Pi](runs/slot-grid-pi/), [Codex](runs/slot-grid-codex/), [Muse Code](runs/slot-grid-muse/), [Claude Code](runs/slot-grid-claude/))

`scripts/app-run.sh <harness>`, built at `796874d`:

| Harness | Picked from its own list | Verdict |
|---|---|---|
| Pi | `openai/gpt-5.6-luna`, its own effort | ✅ 12 of 12 |
| Codex | `gpt-6.2-sol` at `low` | ✅ 12 of 12 |
| Muse Code | `muse-wonder-1.0` at `high` | ✅ 12 of 12 |
| Claude Code | `claude-haiku-5-5`, its own effort, in the folder trusted once | ✅ 12 of 12 |

Each run made a Lead and a standard worker in the new grid, routed by role and tier, and passed the question, the send-back, both reopens and the Switch. No harness question came. Only `~/.claude.json` changed of the settings files, which this Claude Code session writes too.

**What these runs do not show.** They are the old Lead-and-worker scenario through the new form. The move to the backup has run only with the stand-in harness, in the contract tests.

## The slots themselves, pressed in the app ([Pi](runs/slots-pi/))

`SCENARIO=slots scripts/app-run.sh pi`, built at `fa7994c`. ✅ every step passed; no model turn is spent, and every settings file kept its time.

| Step | What happened |
|---|---|
| S1 | Suggest a team in the New project form filled 7 members, each as `cf4 team suggested` has it, and each on the board with its roles and tier after Start |
| S2 | In Project settings, w1 given the empty standard integrator slot with the grid's Give (added by the subagent: nothing in the grid could give a second role); adding w4 to that slot refused: "the standard integrator slot is @w1's" |
| S3 | A backup for w1 added on Pi, changed to another model, and removed; the card and the board agreed after each |
| S4 | The second role taken away with its slot's Remove; w1 edited to the light tier; the grid and the board show it there |
