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

The window starts the host with your login shell's environment, as ConsensFlow 3's app starts its daemon (`app/src-tauri/src/daemon_command.rs`). So a team member's terminal has what the same harness has when you open it in a terminal: the folders your `.zshrc` adds, and what you export there. The code is in `crates/cf-host/src/login.rs`.

- Your shell (`SHELL`) is asked twice at once: as a terminal's (`-ilc`) for its whole environment, and as a login shell (`-lc`) for PATH alone. The second is the fallback.
- Each has 30 s to answer. What it prints is read between markers, so what a login file prints (`nvm use`) does not get in.
- These are not taken:
  - where the shell was, and `TERM`;
  - ConsensFlow's own variables, so the window's home is kept;
  - a harness session's marks;
  - the loader's `DYLD_*` and `LD_*`.
- A harness home the window was started with (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) is kept.
- A shell that gives nothing in time leaves the window's PATH, and the window says so. Homebrew's folders still come after it.
- No value is ever said or written down.
- On Windows no shell is asked. ConsensFlow 3 asks PowerShell's profile there; that is not done yet.

The first version of this step said ConsensFlow 3 had dropped the login shell. That was wrong: its Homebrew folders are the fallback, beside the shell.

An environment a test makes has no Homebrew folders unless it names them (`CF4_MACHINE_FOLDERS`). So a test never finds a program of yours.

Tests:

- `crates/cf-host/src/found.rs`, 4 tests: each harness's own folder, the order, PATH first, and Windows' folders.
- `crates/cf-base`: `with_after` and the test environment's folders.
- `crates/cf4/tests/contract.rs`: `a_members_path_has_the_systems_folders_of_programs_after_the_finders`. A member started by a host with the Finder's PATH has cf4's folder, that PATH, then the named folder.
- `crates/cf-host/src/login.rs`, 4 tests, each against a stand-in shell:
  - the environment is given, but not what is not the shell's to give;
  - a shell whose rc fails gives its login PATH alone;
  - one that does not answer in time gives nothing, and that is said;
  - none is asked where none is named.
- `crates/cf-process`: `printed_within`, a program's output kept when it ends in time, and one that does not is ended.

All were written first and seen to fail.

## Live, on this Mac ([records](runs/finder-path/))

Two hosts, each started with nothing but `HOME`, `TMPDIR`, a scratch `CONSENSFLOW4_HOME` and the Finder's PATH. Each was asked `cf4 harnesses`:

| | agy | claude | codex | devin | muse | pi |
|---|---|---|---|---|---|---|
| the installed Candidate (`be74253`) | not found | not found | not found | not found | not found | not found |
| now | installed | installed | installed | installed | installed | installed |

Through the new host, still with the Finder's PATH, `cf4 models pi` read Pi's list: 116 models. Pi's settings file kept its time and every key.

Both hosts were stopped, and their scratch folder was removed. Your board was not touched.

## Live: the window opened as the Finder opens it ([records](runs/login-shell/))

The test build's window was started with only `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `SHELL` (`/bin/zsh`), the Finder's PATH, and a scratch `CONSENSFLOW4_HOME`. The host's program was named as a stand-in that writes only its `$PATH`, then becomes the real host.

- The host answered in about 2 s.
- Its PATH is the same as the one your login shell, asked as a terminal's with the same few variables, prints: 33 folders ([host](runs/login-shell/host-path.txt), [shell](runs/login-shell/login-shell-path.txt)).
- The window did not say that the shell gave no PATH.
- All six harnesses were found.
- No other variable was read. No harness settings file changed during the run.
- The host was stopped, and the scratch place removed.

