# One Lead with no Chief, then three Leads sharing workers, from the window (2026-12-01)

The owner: "give me a workflow I can start in the Mac app myself: create a plain-folder project with one Lead and no Chief, brief the Lead, choose 'do with your own hands' or delegate, and receive the result ... After that, extend it to three Leads sharing workers."

## To run it

```sh
scripts/app.sh
```

It builds and opens the app on your own home (`~/.consensflow4`, which does not exist yet on this Mac, so it starts empty). Then:

1. **New project.** A plain folder.
2. **Who leads it.** Untick "This project has a Chief". Press "Add a lead", once for each lead, up to three.
3. **Each lead.** Pick a harness and a model. Tick "Do with its own hands" if it should do the work itself; leave it off to have it delegate.
4. **Workers.** Add one or more.
5. **Start project.** The leads' terminals come up with the project.
6. **Brief.** Type the brief into a lead's terminal and press Enter.
7. **Receive.** When the lead finishes, its one result is in For you. Open the feature's card to record what you verified, or to send it back to its lead.

The switch on a lead's terminal ("Own hands: on/off") changes it at any time, and the lead is told once.

## What ran

**Where:** this Mac, at `93e11b4` (one lead) and `98b29a7` (three leads), with real agents.

**How the form was used:** the window's own pages ran in a test browser, through the dev server's bridge to a scratch host. Every member was made with the New project form, and every lead was briefed by typing into its terminal. The built app was opened with `scripts/app.sh` on a scratch home, to show that the launch command works (`pictures/app-opened-by-scripts-app-sh.png`); the runs themselves were not in the built app.

| Run | The form | The brief, typed | Verdict | What happened |
|---|---|---|---|---|
| `runs/solo.log` | No Chief; lead1 Pi, own hands **off**; w1 Pi; arguments left empty | "Please get a file named hello.txt added to this project, holding the single word hi. Tell me when it is done." | **DEMO PASSED** (`--lead-alone … delegate`) | lead1 put the feature on the board itself, gave the file to w1, read the bytes with Python, accepted w1's task and finished. Its one result came to For you. I recorded "Checked by you" from the feature's drawer |
| `runs/solo2.log` | No Chief; lead1 Pi, own hands **on**; w1 Pi | the same | **DEMO PASSED** (`--lead-alone … own`) | lead1 wrote the file itself and gave no worker a task. Its one result came to For you |
| `runs/three-leads.log` | No Chief; lead1 Pi, lead2 **Codex**, lead3 Pi; w1 Pi, w2 **Codex** | each: "Please get a file named one.txt (two, three) added … tell the worker to ask you which word to write, with cf4 ask … when it asks, answer: one." | **DEMO PASSED** (`--leads-sharing`) | w1 did lead3's task, then lead1's. Each worker's question went to the lead that gave its task, and that lead answered. Each lead finished, and each result came to For you once |

The verdicts are `cf4-demo-verdict --lead-alone` and `--leads-sharing`. Their rules have unit tests (`crates/cf4/src/demo.rs`). No harness settings file changed in any run, apart from `~/.claude.json`, which the Claude Code session that ran them writes.

**Pictures:**
- `pictures/solo-1-started.png`: the project as the form started it.
- `solo-3-result-for-you.png` and `solo-4-inbox.png`: the result arriving.
- `solo-5-checked-by-you.png`: your check.
- `three-leads-board.png`: three features "Finished by Lead", and w1's two tasks.

## Found and fixed on the way

- **A started project did not open.** After Start project, the window went back to the first project, because the list had not yet heard of the new one. The brief typed next went to the other project's lead, which did the work again there (`pictures/solo2-1-where.png`). Fixed and tested (`projectToShow`).
- **A result in a project with no Chief told you what "the board tells the person".** It now says how to check it or send it back from the board.

## Tests

- **Host-level, on the stand-in:**
  - `a_project_with_one_lead_and_no_chief_starts_its_lead_and_brings_you_its_result`: started with the project; told "own hands is on" at its start; did the work itself; one result to you; told once when you turn it off;
  - `own_hands_is_kept_across_a_host_that_was_killed`.
- **Engine:**
  - a project needs a Chief or a lead, and refuses a fourth lead;
  - own hands is set by you alone, and a lead is told once per change;
  - `three_leads_share_two_workers_and_each_hears_only_of_the_work_it_gave`: a busy worker is refused in words naming who is free; questions and results go to the lead that gave the task; no lead decides on another's.
- **Window:**
  - the form's Chief, Leads and Workers;
  - leads always in the dock;
  - the own-hands switch;
  - Add a lead (up to three);
  - check and send back from a lead's finished feature.

## Not tried, or known

- **The runs used the window's pages in a test browser,** not the built app. The built app shows the same pages; it was opened and shows an empty home.
- **A busy worker:** a lead told that a worker is busy must give the task later itself. It is not told when one frees. In the three-lead run the record does not show whether any lead was refused first.
- **The person answering a worker's question, or a permission prompt, from the window** was not done in these runs.
- **A plain folder and a harness that asks to trust it** (Claude Code, Codex): you answer that in the lead's terminal, or type Codex's launch-only trust into its arguments box, as the three-lead run did.
- **Pi with empty arguments** thinks at "high", its own default: slower and dearer than the demos' `--thinking low`.
