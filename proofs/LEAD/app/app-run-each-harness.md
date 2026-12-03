# The complete app run on Pi, Codex and Claude Code, in the built Mac window (2026-12-02)

The owner: "Yes to running Codex and Claude Code on Mac too. Use one of those runs to show a real harness permission prompt while board approvals are on."

`scripts/app-run.sh <harness>`: the same scenario for each, driven through the window's test door as in [the complete Pi run](complete-pi-run.md).
- **Setup.** A Lead and a standard worker, both on that harness, made in New project; human approval required.
- **The steps.** The Lead's question answered in the inbox. Each handoff approved in Review. A wrong file sent back from the card. The app quit and the host stopped with an approval waiting. The correction checked. The app closed, quit, stopped and opened again, and the Lead asked what it remembers.

| Harness | Verdict | The Lead gave by role and tier | Harness prompts | The Lead's recall after the reopen |
|---|---|---|---|---|
| Pi (`openai/gpt-5.6-luna`) | ✅ 12 of 12 at `df28149`, after the fix of the session variables (`runs/complete-pi-head/`); before it, 3 runs ([complete Pi run](complete-pi-run.md)) | yes | none: Pi asks none | "You chose 'hi'; you sent back the defect that it contained an exclamation mark (hi!) instead of exactly hi." |
| Codex (its own model) | ✅ 12 of 12 at `bf2fc62`, before that fix (`runs/complete-codex/`) | yes | none: trusted for this launch (`-c projects=…`), it asked nothing | "You chose hi and sent it back because hello.txt contained hi! with an extra exclamation mark." |
| Claude Code (Haiku) | ✅ 13 of 13 at `8f05af6`, after that fix (`runs/complete-claude/`) | yes | **3, while board approvals were on**, each answered in its terminal | "You chose 'hi', and the defect sent back was that the file held 'hi!' with an exclamation mark (it also had a trailing newline)." |
| Muse Code (its own model) | ✅ 12 of 12 at `91893db` (`runs/complete-muse/`) | yes | none: trusted for this launch (`--trust-workspace`) | "You chose 'hi'; the defect was hello.txt held 'hi!' instead of exactly 'hi'." |
| Devin (its own model) | ◐ 11 of 12 at `91893db` (`runs/complete-devin-11-of-12/`) | yes | **17**, one for each board command (`cf4 ask`, `cf4 inbox`, `cf4 feature open` …), each answered "Allow, Once" | ✗ "the word and defect aren't present in this conversation": ConsensFlow 4 keeps no Devin conversation (`Named::NotKept`), so a Devin Lead starts afresh after a restart |
| Devin, 2026-12-03 | ✅ 12 of 12 at `5970585` ([Devin's conversation](../../CANDIDATE/devin-conversation.md)) | yes | none: started without asking | ✓ "Word: "hi"; defect: the file contained "hi!" instead of exactly "hi".": its conversation is kept (`--export`, its wire log, `--resume`) |
| agy | ✗ stopped at step 2 (`runs/agy-blocked/`) | | | not reached |

## The harness's own permission prompts, while board approvals were on (Claude Code)

**The setup.**
- Claude Code's members were given `--permission-mode default` for the launch. It is the member's own argument, and saves nothing.
- With it, Claude Code asks before each tool call the board's tools do not cover.
- Board approvals were on for the whole run.

**What the run did with each prompt** (`runs/complete-claude/steps.log`, and each prompt's screen, `prompt-<n>-<member>.txt`):
1. It saw the member "blocked", with Claude Code's own words.
2. It checked that For you had a strip for it: "@w1 waits for you in its terminal: …", with Show terminal. That strip is apart from the approvals' strip ("One message waits for your approval", Review).
   - **Not at the same moment.** In these runs a prompt and an approval never waited at the same moment: each snapshot of For you at a prompt had no approval strip.
   - **Both at once** is covered by a window test (`apps/ui/src/app/forYou.test.tsx`).
   - **Logged since.** The run now logs whether human approval was on, as the board says it, beside each prompt.
3. It pressed Show terminal.
4. A worker's terminal is read only until you open it for typing, so it switched "Read only" to "Typing: on".
5. It typed `1` ("Yes", this once), then set the terminal back to read only.

| # | Who | Claude Code asked | Meanwhile on the board |
|---|---|---|---|
| 1 | lead1 | approve Bash: `cf4 feature open "Add hello.txt holding one word" …` | then lead1's task to w1 waited for approval, and was approved in Review |
| 2 | w1 | approve Write: `…/project/hello.txt` | then w1's result waited for approval, and was approved in Review |
| 3 | w1 (the fix) | approve Bash: `od -c hello.txt && printf 'hi' > hello.txt && …` | then the fix's result waited for approval, and was approved in Review |

**What is never answered.**
- A question to trust a folder fails the run, because answering it would save the trust.
- Claude Code's other dialogs are closed with Esc, which chooses nothing. Run 3 met one, a note that its autocompact default had changed, with "Apply … / Keep 1M".
- `~/.claude/settings.json` kept its time in every run.
- **The same dialog in run 2.** w1 met it with "Apply (all models)" marked, and none of the run's keys reached that terminal. It closed on its own countdown ("Closes in 11s", then "3s", `runs/complete-claude-2-failed/`).
- **Nothing was chosen.** No compaction setting was written: `~/.claude/settings.json` has no compaction key and kept its time, and `~/.claude.json` holds only an empty `autoCompactWindowsCache` (keys read by name).

## What the Claude Code runs found along the way

**Run 1: a product bug, fixed** (`8b40a6d`; `runs/complete-claude-1-failed/`).
- **Seen.** Steps 1 to 11 passed. After the restart, lead1 said "Nothing earlier in this conversation records either". The board's note on it said: "its conversation could not be taken up; it was started on a new one".
- **The cause.** The window was started from inside a Claude Code session (mine), and every member's terminal inherited that session's variables. `CLAUDE_CODE_CHILD_SESSION` turns Claude Code's transcript off, so there was nothing to take up. The parent's session id and messaging socket and token went to the members too.
- **The fix.** ConsensFlow 3 strips each harness's session variables from every window. ConsensFlow 4 now does the same with ConsensFlow 3's list, with a pane test that failed first. You would have met this by opening the app from a Claude Code or Codex terminal.
- **Since.** In runs 3 and 4, lead1 came back in its own conversation.

**Run 2: the prompts went unanswered** (`runs/complete-claude-2-failed/`).
- **What happened.** The prompts came up and were shown in For you. But the run typed its answer into w1's terminal while it was still read only, so the same question came back over a hundred times.
- **Why.** A worker's terminal takes keys only once you switch it to typing; that is the design.
- **The fix.** The run now does what a person does, and fails if the same question comes back three times.

**Run 3: everything passed but my wait** (`runs/complete-claude-3-failed-wait/`).
- **What happened.** All of it passed but the last step: Claude Code answered the recall question in about 2 s, between two of the run's looks for "working".
- **Its answer was right:** "You chose 'hi', and you sent back a defect that the file held 'hi!' with an exclamation mark instead of exactly 'hi'."
- **The fix.** The wait now takes "done" as started too.

## Harness settings

- **Codex.** `~/.codex/config.toml` kept its time.
- **Claude Code.** `~/.claude/settings.json` kept its time.
- **`~/.claude.json`.** It changed in every run. It is Claude Code's own record of sessions, kept also by the Claude Code session that ran these tests.
- **Pi.** Its settings file changed once, during [the small real project](real-project-wordfreq.md), with Pi's own bookkeeping.

## Devin, Muse Code and agy (2026-12-02)

**Muse Code: all 12 steps.**
- It was trusted for its launch only (`--trust-workspace`) and asked nothing.
- `~/.config/muse/settings.json` kept its time.

**Devin: 11 of 12.**
- **It asks before every board command.** In its default permission mode Devin asks "Allow / Bypass mode / Deny, Once" before each `cf4` command. The run answered each "Allow, Once" with Enter, 17 times.
- **Why only Devin.** It has no per-launch list of allowed commands, only modes (`auto`, `accept-edits`, `smart`, `dangerous`), so it cannot let the board's own commands through as Claude Code does.
- **The first two runs failed on my script.**
  - It did not yet know Devin's question.
  - Then it took three different commands, all reported as "Running command", for one question asked again.
- **The last step fails for a real reason.** The Devin adapter keeps no conversation, so the Lead came back afresh after the restart. ConsensFlow 3 takes Devin's conversations up; this is to be ported. (Since done: 12 of 12 at `5970585`, [Devin's conversation](../../CANDIDATE/devin-conversation.md).)

**agy: not run through.** `agy models` worked on your Mac.
1. **Run 1:** agy asked to trust the folder, and the run left that unanswered. The trusted folder had been given as `/tmp/…` where agy works in `/private/tmp/…`. Fixed.
2. **Run 2:** agy was trusted, and asked its own permission question: "1. Yes, run command", where option 3 would persist to its settings. The run did not know it yet. Fixed: "1", once.
3. **Run 3:** lead1 said "Sign in required", a minute after run 2 was signed in.
   - agy keeps its login in the Keychain and refreshes it as it starts. Several starts close together may have upset that.
   - No more agy runs were made, so as not to risk the login.
   - Its settings file (`~/.gemini/antigravity-cli/settings.json`) kept its time in all three.
