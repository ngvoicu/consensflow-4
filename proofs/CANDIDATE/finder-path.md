# Harnesses found when the app is opened from the Finder

Your words, 2026-12-03: "Fix Mac harness discovery with the standard GUI path".

An app the Finder opens is given the PATH `/usr/bin:/bin:/usr/sbin:/sbin`. None of the six harnesses is installed there. On this Mac, five are in `~/.local/bin` and Codex is in `/opt/homebrew/bin`.

## What the host does now

It looks for a harness the way ConsensFlow 3 does (`cf-harness/src/detect.rs`), in this order:

1. on PATH;
2. in the folders its own installer uses under the home: `~/.local/bin`, `~/.claude/local`, `~/.codex/bin`, `~/.pi/bin`;
3. in `~/.bun/bin`, `~/.npm-global/bin`, `~/.volta/bin`;
4. on Windows, in npm's folder and in Muse's and agy's own;
5. in Homebrew's folders: `/opt/homebrew/bin`, `/opt/homebrew/sbin`, `/usr/local/bin`;
6. last, in Pi's managed install, `~/.pi/agent/bin`.

Every program the host starts gets Homebrew's folders after its PATH: a member's terminal, a harness's own command for handing a line in, and a model list's read. cf4's folder comes first.

No login shell is asked. ConsensFlow 3 once asked one, and a slow one left a Homebrew `codex` not found.

An environment a test makes has no Homebrew folders unless it names them (`CF4_MACHINE_FOLDERS`). So a test never finds a program of yours.

Tests:

- `crates/cf-host/src/found.rs`, 4 tests: each harness's own folder, the order, PATH first, and Windows' folders.
- `crates/cf-base`: `with_after` and the test environment's folders.
- `crates/cf4/tests/contract.rs`: `a_members_path_has_the_systems_folders_of_programs_after_the_finders`. A member started by a host with the Finder's PATH has cf4's folder, that PATH, then the named folder.

All were written first and seen to fail.

## Live, on this Mac ([records](runs/finder-path/))

Two hosts, each started with nothing but `HOME`, `TMPDIR`, a scratch `CONSENSFLOW4_HOME` and the Finder's PATH. Each was asked `cf4 harnesses`:

| | agy | claude | codex | devin | muse | pi |
|---|---|---|---|---|---|---|
| the installed Candidate (`be74253`) | not found | not found | not found | not found | not found | not found |
| now | installed | installed | installed | installed | installed | installed |

Through the new host, still with the Finder's PATH, `cf4 models pi` read Pi's list: 116 models. Pi's settings file kept its time and every key.

Both hosts were stopped, and their scratch folder was removed. Your board was not touched.
