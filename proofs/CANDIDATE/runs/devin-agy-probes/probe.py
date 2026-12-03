"""Probes, on today's Devin and agy, in scratch folders: whether each loads an MCP server given for
one launch or from a file in the project folder, and (Devin) how a session is found, exported
and resumed. Writes nothing of the person's: the files it makes are in scratch folders. Notes the
names and times of the files in each harness's config folder before and after, never contents.
Prints what each case shows, masked; never a full banner.
"""
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SERVER = os.path.join(HERE, "probe_server.py")
HOME = os.path.expanduser("~")
USER = os.environ.get("USER", "")
CONFIG_DIRS = [os.path.join(HOME, ".config", "devin"), os.path.join(HOME, ".gemini", "antigravity-cli")]
ASK = ("Call your probe_word tool and reply with exactly the word it gives, nothing else. "
       "If you have no tool named probe_word, reply exactly NO-TOOL.")


def mask(text):
    text = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
    text = text.replace(HOME, "~")
    if USER:
        text = re.sub(r"\b" + re.escape(USER) + r"\b", "<user>", text)
    return text


def times():
    seen = {}
    for top in CONFIG_DIRS:
        if not os.path.isdir(top):
            continue
        for root, dirs, files in os.walk(top):
            for name in files:
                path = os.path.join(root, name)
                try:
                    seen[path] = os.stat(path).st_mtime
                except OSError:
                    pass
    return seen


def folder():
    return os.path.realpath(tempfile.mkdtemp(prefix="cf4-probe-"))


def server_entry(word, log):
    return {"command": sys.executable, "args": ["-I", SERVER], "env": {"PROBE_WORD": word, "PROBE_LOG": log}}


def run(case, argv, cwd, word, log, extra_env=None):
    env = dict(os.environ)
    env.update({"PROBE_WORD": word, "PROBE_LOG": log})
    env.update(extra_env or {})
    try:
        done = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True, timeout=240, stdin=subprocess.DEVNULL)
        out, err, code = done.stdout, done.stderr, done.returncode
    except subprocess.TimeoutExpired as late:
        out, err, code = (late.stdout or b"").decode(errors="replace") if isinstance(late.stdout, bytes) else (late.stdout or ""), "", "timeout"
    logged = open(log).read().split("\n") if os.path.exists(log) else []
    said = out.strip().splitlines()[-1] if out.strip() else ""
    print(f"{case}: exit {code}; word given back: {word in out}; NO-TOOL: {'NO-TOOL' in out}; "
          f"server log: {[l for l in logged if l][:6]}; last line: {mask(said)[:160]!r}")
    if code not in (0, "timeout") or (not out.strip() and err.strip()):
        print(f"{case}: its error output, first 300: {mask(err.strip())[:300]!r}")
    return out


def devin_cases():
    base = ["devin", "--process-model", "in-process", "--permission-mode", "dangerous", "--respect-workspace-trust", "false"]
    # D1: the server in a --config file for this launch alone.
    work = folder(); word = "QUARTZ" + secrets.token_hex(2).upper(); log = os.path.join(work, "server.log")
    cfg = os.path.join(work, "..", os.path.basename(work) + "-config.json")
    json.dump({"mcpServers": {"probe": server_entry(word, log)}}, open(cfg, "w"))
    run("D1 devin --config with mcpServers", base + ["--config", cfg, "-p", ASK], work, word, log)
    # D2: the server in the folder's own .devin/mcp_config.local.json; the conversation exported.
    work = folder(); word = "QUARTZ" + secrets.token_hex(2).upper(); log = os.path.join(work, "server.log")
    os.makedirs(os.path.join(work, ".devin"))
    json.dump({"mcpServers": {"probe": server_entry(word, log)}}, open(os.path.join(work, ".devin", "mcp_config.local.json"), "w"))
    export = os.path.join(work, "..", os.path.basename(work) + "-export")
    run("D2 devin, .devin/mcp_config.local.json", base + ["--export", export, "-p", ASK], work, word, log)
    # D3: the folder's sessions, and the conversation taken up by its id.
    listed = subprocess.run(["devin", "list", "--format", "json"], cwd=work, capture_output=True, text=True, timeout=60)
    try:
        sessions = json.loads(listed.stdout)
    except ValueError:
        sessions = None
    if isinstance(sessions, dict):
        sessions = next((v for v in sessions.values() if isinstance(v, list)), [])
    print(f"D3 devin list --format json: exit {listed.returncode}; {len(sessions or [])} sessions; fields: {sorted(sessions[0].keys()) if sessions else mask(listed.stdout)[:200]}")
    if sessions:
        first = sessions[0]
        sid = first.get("id") or first.get("session_id") or first.get("name")
        print(f"D3 the session's id looks like: {str(sid)[:40]!r}")
        out = run("D3 devin -r <id>", base + ["-r", str(sid), "-p", "Which word did you reply with last time? Reply with exactly that word, nothing else."], work, word, os.path.join(work, "server-2.log"))
    for path in sorted(p for p in os.listdir(os.path.dirname(export)) if p.startswith(os.path.basename(export))):
        full = os.path.join(os.path.dirname(export), path)
        if os.path.isfile(full):
            body = open(full, encoding="utf-8", errors="replace").read()
            print(f"D2 export {path}: {len(body)} chars; holds the word: {word in body}; begins: {mask(body)[:300]!r}")
        elif os.path.isdir(full):
            print(f"D2 export {path}/: {os.listdir(full)[:5]}")


def agy_cases():
    base = ["agy", "--dangerously-skip-permissions"]
    # A1: the server in --settings for this session.
    work = folder(); word = "QUARTZ" + secrets.token_hex(2).upper(); log = os.path.join(work, "server.log")
    run("A1 agy --settings with mcpServers", base + ["--settings", json.dumps({"mcpServers": {"probe": server_entry(word, log)}}), "-p", ASK], work, word, log)
    # A2: the server in the workspace's .mcp.json.
    work = folder(); word = "QUARTZ" + secrets.token_hex(2).upper(); log = os.path.join(work, "server.log")
    json.dump({"mcpServers": {"probe": server_entry(word, log)}}, open(os.path.join(work, ".mcp.json"), "w"))
    run("A2 agy, workspace .mcp.json", base + ["-p", ASK], work, word, log)
    # A3: the server in an added folder's .mcp.json.
    work = folder(); extra = folder(); word = "QUARTZ" + secrets.token_hex(2).upper(); log = os.path.join(work, "server.log")
    json.dump({"mcpServers": {"probe": server_entry(word, log)}}, open(os.path.join(extra, ".mcp.json"), "w"))
    run("A3 agy --add-dir with .mcp.json", base + ["--add-dir", extra, "-p", ASK], work, word, log)


before = times()
which = sys.argv[1:] or ["devin", "agy"]
if "devin" in which:
    devin_cases()
if "agy" in which:
    agy_cases()
after = times()
changed = sorted(mask(p) for p in set(before) | set(after) if before.get(p) != after.get(p))
print("config folders' files changed (names only):", changed or "none")
