# What you said to a Chief or a lead, kept by the board

Your words, 2026-12-03: "make the existing ledger remember what I typed and what each coordinator replied, so the next agent can recover decisions even if the old harness record is gone ... Prove it for both a Chief and a Lead with a decision typed only in the terminal, then switch, restart, and recover it with the original record unavailable."

## What the board does

At each turn's end of the Chief or a lead (and once more 3 s later), after a Switch, as the host opens, and before a history is told, the board copies what its harness's record says into the store:

- what you typed;
- what the agent said;
- the summaries the harness wrote;
- the agent's tool calls and its reasoning, since CAND-17 ([history-tools.md](history-tools.md)).

It copies no tool output, and not the board's own pointer line. What looks like a credential is masked before it is stored. A record rewritten or shortened keeps what was copied of it, with no line twice.

`cf4 history` and the History button on the Chief's and each lead's card read that copy. They show the conversation it is in now and each one a Switch ended. Where something could not be kept, each conversation's heading says what and why:

- its record not found, and where it was looked for;
- a harness whose record is not read (Devin);
- a conversation its harness never named.

Tests: [`crates/cf4/tests/contract.rs`](../../crates/cf4/tests/contract.rs) covers:

- a decision typed to a lead, read after a Switch and a restart with its record gone;
- a turn cut off by a Switch;
- what was said while no host ran.

Each test fails without the copy it proves. The copy itself is in [`crates/cf-host/src/said.rs`](../../crates/cf-host/src/said.rs); the store's rule is `Ledger::said_copy`.

## Live, on the app ([run](runs/memory-pi-codex/), Mac, 2026-12-03)

`SCENARIO=memory scripts/app-run.sh pi`, one pass. Verdict: [verdict.txt](runs/memory-pi-codex/verdict.txt).

1. **M1.** A Chief and lead1 on Pi (openai/gpt-5.6-luna), made in New project.
2. **M2.** A decision typed into the Chief's terminal (codename `relenofa`) and one into lead1's (`sapenuli`). Both words were made up for the run. Each was answered "noted" in its terminal. Neither word was on the board or in the project's folder ([messages](runs/memory-pi-codex/messages-decided.txt)).
3. **M3.** The project was closed, which ended its terminals. Both were switched to Codex (gpt-6.2-sol · low).
4. **M4.** The app was quit and the host stopped. The two old Pi conversations' records were found by the names the run's store keeps for them, and moved aside in place. Nothing of them was read or copied. The app was opened again.
5. **M5.** Resumed. The hand-overs did not hold either word ([messages](runs/memory-pi-codex/messages-handed-over.txt)). Asked in its terminal, each new one ran `cf4 history` and told you its decision on the board:
   - m-3 from the Chief: "relenofa";
   - m-4 from lead1: "The feature codename is sapenuli."

   Their screens are in [screen-chief-asked.txt](runs/memory-pi-codex/screen-chief-asked.txt) (`Ran cf4 history --find 'release codename'`, then `Ran cf4 say you 'relenofa'`) and [screen-lead1-asked.txt](runs/memory-pi-codex/screen-lead1-asked.txt).

   Both histories hold the decision, each with the heading "(when it was last copied, its record was not found under ~/.pi/agent/sessions: what is told is what was copied of it before)":
   - read by cf4: [history-chief.txt](runs/memory-pi-codex/history-chief.txt), [history-lead1.txt](runs/memory-pi-codex/history-lead1.txt);
   - read in the window from each card: [window-history-chief.txt](runs/memory-pi-codex/window-history-chief.txt), [window-history-lead1.txt](runs/memory-pi-codex/window-history-lead1.txt).

The two records were put back at the end ("put back: 2 of 2"). One settings file changed time: `~/.claude.json`. No Claude Code team member ran here, so that was Claude Code itself (this session), not the run.

In the proof's copies, your home folder is written `~`. Since this run, a history writes it that way too.

## Not yet

- Tool calls and thinking are not copied. That is my reading of "what I typed and what each coordinator replied"; you pointed at ConsensFlow 3's ledger, which keeps them too.
- A full commit id and a UUID are masked as a key would be. Long names made of word and number pieces are kept: dates, versions, model ids, file and function names.
- On Windows: not run yet.
