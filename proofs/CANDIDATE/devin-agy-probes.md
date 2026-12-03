# Devin and agy: the board's tools, and Devin's conversation (probes, 2026-12-03)

Your questions: "are you sure agy and devin can't get an mcp while they run in cf4?", and before it, whether ConsensFlow 3 kept Devin's conversation (it did).

Each case below ran in a new scratch folder, with a scratch MCP server ([probe_server.py](runs/devin-agy-probes/probe_server.py)). The server has one tool, `probe_word`, which answers with a random word. A reply with that word means the harness started the server and called the tool. The server's log shows whether it was started at all. [probe.py](runs/devin-agy-probes/probe.py) writes nothing of yours. It notes the names and times of the files in `~/.config/devin` and `~/.gemini/antigravity-cli`, before and after, never their contents.

## The board's tools

| Case | What it showed ([devin.txt](runs/devin-agy-probes/devin.txt), [agy.txt](runs/devin-agy-probes/agy.txt)) |
|---|---|
| Devin 3000.16.11, `--config <file>` with `mcpServers` (one launch) | No tool: the agent replied NO-TOOL, and the server was never started |
| Devin, the folder's `.devin/mcp_config.local.json` | The server was started, listed and called; the word came back |
| agy 1.5.23, `--settings` with `mcpServers` | Refused: exit 1, `unknown setting "mcpServers"` |
| agy, the workspace's `.mcp.json` | Not loaded: NO-TOOL, never started |
| agy, `.mcp.json` in a folder given with `--add-dir` | Not loaded: NO-TOOL, never started |

So neither takes the board's server for one launch. Devin takes one from a file in the project's folder. That file is Devin's own "local, not committed" scope, and `devin mcp add` writes there by default. It would be shared by every Devin in that folder, yours included. agy's `mcp add` and its plugins write your own settings.

## Devin's conversation

- `devin list --format json`, in the folder, listed the probe's session with its id (a name, such as `four-fall`).
- `devin -r <id>` took it up: asked which word it had replied, it said the word.
- `--export <path>` wrote the whole conversation as JSON (`ATIF-v1.7`):
  - `session_id` at the top;
  - each step's `source` (user, agent, system), `message` and `timestamp`;
  - an agent's step also has its `reasoning_content` and `tool_calls`.
- A resumed launch's export held both turns.
- The agent's commands are handed `AI_AGENT`, `CHISEL_SESSION_DB` and `DEVIN_TRACEPARENT`, and no session id. So, unlike Codex, the board cannot hear a Devin conversation's name from the agent's own call.

**What ConsensFlow 3 did** (a read-only search of its code):
- **Its name:** it read Devin's session id from Devin's wire log, a file set for each launch (`CHISEL_PURE_ACP_WIRE_LOG`).
- **Taking it up:** it launched with `--resume <id>` and the first message as `/bypass <text>`, since a resumed session can come back in Devin's normal, asking mode.
- **Reading it:** it read what was said from Devin's `sessions.db`, read-only.
- **The board:** it never gave Devin the board as an MCP server.

**Settings:**
- None of Devin's config files changed.
- agy wrote only its own conversation stores, caches and log, as every session does. Its `settings.json` kept its time.
