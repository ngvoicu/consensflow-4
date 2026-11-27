# CF4-15 — The other five harnesses

**A Chief and a worker now finish a task end to end on each of the six harnesses: Claude Code, Codex, Pi, Devin, Muse Code and `agy`. Each has its own adapter, each adapter lists everything it adds to a launch, and each passed the same live run on the owner's login.**

Run on 2026-11-27 on macOS 27.0.1 with `claude 2.1.332`, `codex 0.172.0`, `pi 1.6.0`, `devin 3000.15.14`, `muse 1.4.25`, `agy 1.5.18`.

Tags: **[live]** seen in a real pane in these runs; **[help]** the harness's own `--help`; **[binary]** text in the installed binary; **[inf]** my inference.

## Run it

```sh
scripts/demo-step4.sh codex      # claude | codex | pi | devin | muse | agy
```

One message goes to the Chief. The Chief writes a task, the worker does it in its own copy, the Chief reads the diff and accepts, and the work is merged. It ended with the task merged on all six [live].

```sh
cargo test                                                              # 136 pass, no model called
cargo test -p cf4 --test contract -- --ignored --nocapture live_codex   # one real harness, by name
```

The live test is one function for every harness: a worker takes a task, reports it, is sent back once to change it, reports again, and the person accepts. Two messages go in, so Codex is reached by a typed line first and by `codex queue` after. All six passed [live].

## What the owner must decide

1. **The flags each adapter adds** (listed below). Four are more than "trust the copy" and "name the model":
   - Codex `--no-daemon` and Devin `--process-model in-process` keep the agent inside its pane.
   - Claude Code `--allowedTools mcp__cf-board,Bash(cf4 *)` lets the board's own tools and command run without a question.
   - Codex `default_tools_approval_mode="approve"` does the same for the board's tools.
2. **Muse Code's saved reasoning effort** (see "What changed on this machine").
3. **Whether this step is closed.**

## One row per harness

| Harness | How a message gets in | How the agent reaches the board | Role text | A copy is trusted by | In its normal asking mode |
|---|---|---|---|---|---|
| **Claude Code** | Typed line | The board's tools, or `cf4` | Added to its instructions | Nothing: a copy is a worktree of a project you trust | Not run in these tests; the board's tools and `cf4` are allowed for the launch |
| **Codex** | Typed line first, then `codex queue` | The board's tools only: its sandbox blocks `cf4` | The tool server's own instructions | `-c projects={…}` | Not run in these tests; the board's tools are approved for the launch |
| **Pi** | Its own extension | The board's tools, or `cf4` | Added to its instructions | `--approve` | Pi does not ask |
| **Devin** | Typed line | `cf4` | Read with the first inbox | `--respect-workspace-trust false` | Asks before `cf4 inbox`; the board shows `blocked: Running command` [live] |
| **Muse Code** | Typed line | The board's tools only: its sandbox blocks `cf4` | Read with the first inbox | `--trust-workspace` | Did not ask for the board's tools; the task was done [live] |
| **`agy`** | Typed line | `cf4` | Read with the first inbox | `--settings {"trustedWorkspaces":[…]}` | Asks before `cf4 inbox`; the board shows `blocked: Approve Bash: cf4 inbox` [live] |

## Every flag, as the code lists it

**Claude Code**
- `--mcp-config <launch folder>/mcp.json`: the board's MCP server, beside the person's own.
- `--allowedTools mcp__cf-board,Bash(cf4 *)`: the board's own tools and its cf4 command run without a question each time; everything else asks as the person has set it.
- `--append-system-prompt <the seat's role text>`: adds the seat's place on the board to Claude Code's own instructions; nothing of them is replaced.
- `--model <model>`: only when the seat names a model.

**Codex**
- `--no-daemon`: the agent runs inside this pane and not in Codex's shared background server, so closing the pane ends it.
- `-c check_for_update_on_startup=false`: Codex's own setting for not looking for an update as it starts. Its "Update available" chooser reports no status, and its default answer updates Codex.
- `-c projects={"<the copy>"={trust_level="trusted"}}`: only in a copy; trusts that folder for this one launch; nothing is saved.
- `-c mcp_servers.cf-board={command, args, env, default_tools_approval_mode="approve"}`: the board's MCP server, beside the person's own, with its tools approved for this launch. The server's own instructions carry the seat's role text.
- `-c shell_environment_policy.set.<NAME>=<value>`: hands the board's settings to the commands the agent runs.
- `-m <model>`: only when the seat names a model.

**Pi** (unchanged from step 3)
- `--extension <launch folder>/cf4-door.mjs`, `--append-system-prompt <launch folder>/role.md`, `--approve` (only in a copy), `--model <model>`, `PI_PROGRAM_STATUS=1`, `CF4_DOOR`, `CF4_MCP`.

**Devin**
- `--process-model in-process`: the agent runs inside this pane and not in Devin's shared background daemon, so closing the pane ends it and the seat's pass reaches its commands.
- `--respect-workspace-trust false`: only in a copy; the copy is not asked about; nothing is saved.
- `--model <model>`: only when the seat names a model.

**Muse Code**
- `-c mcpServers.cf-board={"command","args","env":{"<NAME>":"${<NAME>}"}}`: the board's MCP server for this run, beside the person's own. The seat's pass is handed to it by name, not written out.
- `--trust-workspace`: only in a copy; Muse Code does not save it.
- `--model <model>`: only when the seat names a model.

**`agy`**
- `--settings {"trustedWorkspaces":["<the copy>"]}`: only in a copy; `agy` never saves what `--settings` is given.
- `--model <model>`: only when the seat names a model.

No adapter passes a never-ask or sandbox-off flag. Those were in the live tests' own seat arguments, in scratch folders only.

## What was learned

**Codex**
- A command the agent runs cannot reach the host's socket: `cf4: no ConsensFlow host is running`, both under `codex sandbox` and inside a real session with `-s workspace-write` [live]. `codex sandbox --allow-unix-socket <folder>` lets it through [live]; no per-launch setting for a session was found.
- An MCP server is started outside that sandbox [live]. Its tools are refused with "MCP tool call requires approval, but approval policy is never" unless the server says `default_tools_approval_mode="approve"` [live].
- Codex gives its model the server's `instructions` [live: a word only the instructions held came back]. So the role text rides there, and the person's own `developer_instructions` are not replaced.
- Every tool call names the thread: `params._meta.threadId` [live]. The command the agent runs has `CODEX_THREAD_ID` [live]; the MCP server's own environment does not [live].
- `codex queue --thread <id> --message <text>` was used by the board for the second message in the live test [live].
- `-c developer_instructions=…` works [live] and is not used: it would replace a value of the person's own.
- `-c check_for_update_on_startup=false` is accepted [live]. That it hides the update chooser is **not verified**: no newer Codex existed to show one.

**Claude Code**
- A linked git worktree of a project the person has trusted starts with no trust question; a fresh repository reports `Blocked(Permission, "trust this folder")` [live, no key sent]. The binary keys the trust record by the main repository of a worktree [binary].
- A server from `--mcp-config` starts with no question, and its tools ran with `--allowedTools mcp__cf-board` [live].

**Devin**
- Started plainly, Devin runs its agent as a child of the pane (`devin acp --process-model=in-process`), and nothing is left when the pane is closed [live]. The adapter says so explicitly so that a person's setting cannot move the agent out of the pane.

**Muse Code**
- Its sandbox blocks `cf4` too: "unsandboxed execution requires human approval", then "Would you like to allow this network access?" [live]. The board showed the seat as blocked.
- `-c 'mcpServers.<name>={"command":…,"args":[…]}'` adds one server for the run beside a saved one [live, in a throwaway home]. `"type"` and `"env_vars"` are refused as unknown keys; an `env` value must be one whole `${NAME}` naming a set variable [live].
- Muse Code does not give its model a server's `instructions` [live: the word did not come back].
- Now and then it takes a typed line and not the Enter after it: the line sits in its prompt [live, about one start in four]. The cause is not known. It did not happen with the echo provider in ten tries. The board now presses Enter again.

**`agy`**
- `agy` takes `PWD` for the folder it is in [live]. A pane inherited the host's `PWD`, so `agy` did not find its folder among the trusted ones. Each pane is now handed its own folder as `PWD`.
- A small model (Gemini 3.8 Flash, low) read a message shown as "from you", took it for its own, and stopped [live]. To an agent the person is now "the person", and a note from them says to do what it asks.

## What changed in the shared parts

- **A door that is a command of the harness's own.** The host runs it once it knows the agent's session; until then the line is typed.
- **The agent's session.** `cf4` passes it along with each call: from a variable in the agent's shell, or from a tool call's `_meta`.
- **Role text with the first inbox read**, for a harness whose launch could not carry it. A compaction can drop it there; in the three harnesses that take it into their instructions it stays.
- **A turn ends with `done`.** Going from working back to idle is what Codex does as it starts. The nudge was already safe from this: it is not sent while the seat has something unread, and a pane starts only then. The rule is now exact, not a fix for a seen failure.
- **Enter again.** A line typed into a pane that started no turn within four seconds gets Enter alone, three times at most, and only into a pane that may be told. The line is never typed twice. After that the seat says "it was told and has not started".
- **`PWD`** for every pane, and **"the person"** in what an agent reads.
- The `cf4` command, run by an agent that cannot reach the host, says to use the board's tools.

Each was written test first; the lost Enter, the pane's folder and "from you" were shown failing before the fix.

## What changed on this machine

- **Muse Code's settings file changed once, at 20:41:37**, inside my first Muse run on your login. I did not write it. That run was the first to pass `--reasoning-effort low` and the first to pass `-c mcpServers…`. The file now holds `reasoning_effort: "low"` and `tui.foreign_context_notice_shown: true`. Either could be what Muse wrote; I could not tell which, and I do not know the value before. Your per-model setting for `muse-wonder-1.0` reads `xhigh` and was in effect in later runs. `trust.json` did not change. The live test and the demo no longer name an effort, and the file did not change again.
- **Each harness saved its own sessions and prompt history** for the scratch folders: Codex threads, Claude Code transcripts, Devin sessions, `agy` conversations and history, Muse Code logs. Pi was started with `--no-session`.
- **For Claude Code the scratch project was a worktree of this repository**, on a branch of its own. The worktree and the branches were removed each time; `main` and the working tree were not touched.
- No trust answer was given to any harness, and none was saved. `~/.codex/config.toml`, `~/.config/devin/config.json` and `~/.pi/agent/settings.json` did not change.

## Not tested, not built

- **Skills over MCP for Claude Code** is not built: the board has no skill to serve yet; the role text does that job.
- **Claude Code and Codex in their normal asking mode**: every live run of theirs allowed edits or never asked.
- **Devin and `agy` ask before each `cf4` command** unless you allow it in them. No per-launch allow rule was found for either.
- **One full test run had one failing test that I did not capture.** Fourteen runs after it were clean, three of them with every CPU busy. One new test read a pane's output the instant the pane ended; it now waits for the output.
- Windows and Linux. A second message to a Codex Chief was not checked to have gone by `codex queue`; the worker's was.
- Whether the board's server stays beside the person's own on Claude Code and Codex with servers of theirs configured (Muse Code: yes, in a throwaway home).

## Cost

About sixty small turns on the owner's logins: Muse Code about 25 (the lost Enter took many runs to find), `agy` 9, Codex 8, Devin 6 (the free SWE 2.1 model), Claude Code 5 (Haiku), Pi 5. All in scratch folders. No process was left running.

## Corrections, after two independent checks (2026-11-27)

Two models that did not write this work read the code at `bed37cd`. They ran the ordinary tests (136 pass) and no harness.

- **"Enter alone, three times at most."** Not always: a new message for the seat sends it through the ordinary path again, which presses Enter without counting.
- **The normal-asking-mode runs of Devin, Muse Code and `agy`** in the table were made by hand with a scratch script. Nothing in the repository repeats them: every live test and the demo pass a never-ask argument.
- **`--allowedTools mcp__cf-board,Bash(cf4 *)`** allows more than the board's own tools: `cf4 host stop` is a `cf4` command, and the host stops for any caller.
- **Not claimed above, and found:** a call with an empty pass is taken as the person; board calls run side by side with no lock, so two calls can both pass a check; a pointer that was told and never read is not followed up for a door that is not a typed line; a seat started again in the middle of a task is not told its task.
- **Three "adds, never replaces" claims were never run:** Pi's `--append-system-prompt` beside a person's own `APPEND_SYSTEM.md`, Claude Code's `--allowedTools` beside a person's own allow list, and the board's server beside servers of the person's own on Claude Code and Codex.

The live Claude Code test and `scripts/demo-step4.sh claude` force-delete the branch `cf4/T-1` in this repository when they end, whether or not they made it. Neither is to be run until that is fixed.

Each is fixed or run, from a failing test where there is code to fix, in step 4b (`CF4-18` in the spec).
