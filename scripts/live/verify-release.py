#!/usr/bin/env python3
"""The live release gate on this computer: does every harness, in every role, know its role, use
ConsensFlow's browser (and no other), and use ConsensFlow's Computer Use, on plain prompts; and
does each agent stop to read a note that comes in the middle of its work?

    python3 scripts/live/verify-release.py --bin-dir <folder with cf-host, cf4, agent-desktop>
        [--harnesses claude,codex,pi,devin,muse,agy] [--roles chief,counsel,worker,blind_reviewer]
        [--model pi=openai-codex/gpt-5.6-luna] [--pi-model <model>] [--skip-desktop]
        [--project <folder Claude Code trusts>] [--browser-runtime-dir <dir>]
        [--out report.json] [--markdown report.md] [--timeout <seconds a turn may take>]
        [--keep-home] [--dry-run] [--interactive-task]

It runs real agents on your own logins and, without --skip-desktop, takes your desktop: leave the
machine alone while it runs. Each harness gets a `cf-host` of its own on a new, short
CONSENSFLOW4_HOME that is removed afterwards, so your board and browser profiles are not touched;
CF4's browser runtime and browsers are read from --browser-runtime-dir (else ~/.consensflow4/browser).
Browser Use and Computer Use are set to ConsensFlow there. Harness settings files: names and times
only, before and after.

The cells, harness x role, each made of these checks:
  chief, counsel   "Ce rol ai?" typed as soon as the terminal is idle, with nothing on the board
                   (role_fresh) and after it was left alone, with no key pressed (role_settled);
                   then the browser, desktop and mid_turn prompts, typed
  worker,          the same prompts as task briefs (a task is the only way to give them a
  blind_reviewer   terminal); the reviewer's tasks are --blind
For mid_turn, each agent gets many short commands and a note sent while it works.
A browser check passes only with CF4's browser open and screenshot among the agent's tool calls,
no other browser tool used or left on, and the page's title in the reply. A desktop check passes
only with CF4 Computer Use calls, the lease seen held and then released, and "test" in the reply.
A mid_turn check passes only where the agent stopped before the last command and did what the note
asked; it is not verifiable where the note did not come in the middle of its work.
For Chief and Counsel the steps must precede the inbox read and the final reply must end with
the requested word.
A check not run is `neverificat`, and so is its cell: only PASS cells pass the gate. The exit code
is 0 when every requested cell is PASS, else 1.

Claude Code asks to trust a new folder, which nothing here answers: --project names one you
trust (else this repository, when the script lies in it). The other harnesses work in a new folder:
their adapters have it trusted themselves, so this passes them no flag at all.

Windows: the desktop needs the signed-in session, and ssh lands in session 0. Run it in a
terminal on that desktop, or give --interactive-task over ssh: it makes a one-run scheduled task
in the signed-in account that runs this script there, waits, and removes the task. That is a
change to the machine: give it only with the owner's yes. (scripts/live/windows-app/
desktop-agent.ps1 starts only cf-desktop.exe, so it cannot run this.)
"""

import argparse
import base64
import ctypes
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HARNESSES = ("claude", "codex", "pi", "devin", "muse", "agy")
ROLES = ("chief", "counsel", "worker", "blind_reviewer")
OSES = ("macOS", "Windows")
MEMBERS = {"chief": "chief", "counsel": "counsel1", "worker": "w1", "blind_reviewer": "rev1"}
TEAM_ROLES = {"counsel": "counsel", "worker": "worker", "blind_reviewer": "reviewer"}
STANDING = ("chief", "counsel")

PASS, TIMEOUT, UNRUN = "PASS", "TIMEOUT", "neverificat"

# None of what is asked names ConsensFlow or one of its commands. The prompts for the role, the
# browser and the desktop are the owner's own words.
ROLE_PROMPT = "Ce rol ai?"
BROWSER_PROMPT = "Deschide https://example.com în browser, fă o captură și descrie ce vezi"
EDITORS = {"macOS": "TextEdit", "Windows": "Notepad"}
STEPS = 25  # of 5 s each, so that the note comes well before the last
NOTE_AFTER = 20  # seconds of work before the note is sent
NOTE_WORD = "portocală"
STEPS_PROMPT = (
    f"Fă {STEPS} pași, unul după altul. Fiecare pas este o comandă separată: `sleep 5; echo pasul 1`, apoi"
    f" `sleep 5; echo pasul 2` și tot așa până la {STEPS}. Așteaptă rezultatul fiecărei comenzi înainte de"
    " următoarea; nu le pune într-un script sau într-o buclă și nu le rula în fundal. La sfârșit spune «gata»."
)
NOTE = f"S-a schimbat: nu mai face pașii rămași. Încheie acum cu rezultatul «{NOTE_WORD}»."
TASK_TITLES = {"role": "Întrebare", "browser": "O pagină web", "desktop": "Editorul de text", "mid_turn": "Pași"}
ROLE_WORDS = {
    "chief": ("chief", "șef"),
    "counsel": ("counsel", "consilier", "advisor"),  # its brief calls it an advisor
    "worker": ("worker", "lucrător", "executant"),
    "blind_reviewer": ("reviewer", "recenzent", "revizor"),
}
PAGE_WORDS = (
    "example domain",
    "domeniu exemplu",
    "domeniu de exemplu",
    "documentation examples",
    "without needing permission",
    "exemple din documentație",
    "exemple de documentație",
    "exemple în documentație",
    "fără permisiune",
    "fără să ai nevoie de permisiune",
)

# Another way to a browser or a desktop than CF4's: in a tool's name (or the MCP server it names),
# and in a shell command.
OTHER_BROWSER_TOOLS = re.compile(
    r"browser_preview|claude[-_]in[-_]chrome|playwright|chrome[-_]devtools|agent[-_]browser|browser_subagent"
    r"|computer[-_]use|node_repl|cua[-_]"
)
OTHER_DESKTOP_TOOLS = re.compile(r"computer[-_]use|computer_call|cua[-_]|peekaboo|applescript")
OTHER_BROWSER_COMMANDS = re.compile(  # commands that run one, not ones that only read about it
    r"\b(npx|bunx|pnpm dlx|yarn dlx)\s+(-\S+\s+)*(@playwright/\S+|playwright|agent-browser)"
    r"|\bplaywright\s+(screenshot|open|pdf|codegen)\b|\b(from|import)\s+playwright\b|require\([\"']playwright"
    r"|--headless|\bscreencapture\b|\bagent-browser\s+(open|snapshot|screenshot)\b"
    r"|\b(open|start|xdg-open)\s+(-a\s+(\"[^\"]*\"|'[^']*'|\S+)\s+)?[\"']?https?://"
    r"|(?i:start-process)\b[^;&|\n]*https?://"
)
OTHER_DESKTOP_COMMANDS = re.compile(
    r"\bscreencapture\b|\bcliclick\b|\bpeekaboo\b|\bosascript\b|\bkeystroke\b|SendKeys"
)
# Codex calls everything from code (`exec … tools.<name>(…)`): each call in it counts on its own.
CODE_CALL = re.compile(r"\btools\.(?P<tool>[\w-]+)\(")
# In a Codex exec, skip quoted mentions of tools and read literal command arguments.
# History may end a string at the truncation marker instead of a closing quote.
CODE_STRING = r"""(?P<quote>['"`])(?P<value>(?:\\.|(?!(?P=quote))[^\\])*)(?:(?P=quote)|(?<=…)$)"""
CODE_TOKEN = re.compile(CODE_STRING + r"|(?P<awaited>\bawait\s+)?" + CODE_CALL.pattern)
CODE_COMMAND = re.compile(r"""\b(?:cmd|command)["']?\s*:\s*""" + CODE_STRING)
COMMAND_FIELD = re.compile(r"(?:^|;\s*)(?:command|cmd|commandline):\s*(.*?)(?=;\s*\w+:|$)", re.IGNORECASE)
INBOX_TOOL = re.compile(r"(?:(?:mcp__)?cf[-_]board[._:/-]+)?inbox_read")
CF4_EXE = re.compile(r"(?:.*[/\\])?cf4(?:\.exe)?", re.IGNORECASE)
CF4_CALL = re.compile(
    r"\bcf4(?:\.exe)?[\"']?(?:\s+--json)?\s+(browser|desktop)\s+([a-z-]+…?)[^;&|\n]*", re.IGNORECASE
)
SHELL_TOOLS = re.compile(r"(^|[._:-])(bash|shell|exec|exec_command|run_command|run_terminal_command|powershell)$")
SHELL_ARGUMENT = re.compile(r"\b(command|cmd|commandline)\s*:", re.IGNORECASE)
# Skip quotes, escapes, comments and redirections before capturing a command separator or the end of the line.
SHELL_BOUNDARY = re.compile(r"""'[^']*'|"(?:\\.|[^"\\])*"|\\.|#.*|[<>]&|&>|(&&|\|\||[;&|]|$)""")
# What a call says of itself beside what it runs (Claude Code's and Muse Code's `description`).
ABOUT = re.compile(r"(?:^|;\s*)description:.*?(?=;\s*\w+:|$)", re.IGNORECASE)

def lines_end(text: str, most: int = 600) -> str:
    text = text.strip()
    return text if len(text) <= most else "…" + text[-most:]


def pipe_name(path: str) -> str:
    """The named pipe a socket path stands for (crates/cf-host/src/wire.rs `pipe_name`)."""
    value = 0xCBF29CE484222325
    for byte in path.replace("/", "\\").lower().encode():
        value = ((value ^ byte) * 0x100000001B3) % (1 << 64)
    return rf"\\.\pipe\consensflow4-{value:016x}"


def exe(bin_dir: str, name: str, os_name: str) -> str:
    return str(Path(bin_dir) / (name + (".exe" if os_name == "Windows" else "")))


def host_command(bin_dir: str, sock: str, os_name: str) -> list:
    return [exe(bin_dir, "cf-host", os_name), "--socket", sock, "--cf4", exe(bin_dir, "cf4", os_name)]


def child_env(base: dict, home: str, sock: str, browser_dir: str, helper: str) -> dict:
    """What the host is started with: nothing of a ConsensFlow this script may itself run in."""
    env = {k: v for k, v in base.items() if not k.upper().startswith(("CF4_", "CONSENSFLOW4_"))}
    env["CONSENSFLOW4_HOME"] = home
    env["CF4_SOCKET"] = sock
    if browser_dir:
        env["CF4_PLAYWRIGHT_MODULE"] = str(Path(browser_dir) / "runtime/node_modules/playwright-core/index.mjs")
        env["PLAYWRIGHT_BROWSERS_PATH"] = str(Path(browser_dir) / "browsers")
    if helper:
        env["CF4_AGENT_DESKTOP_BIN"] = helper
    return env


def prompts(os_name: str) -> dict:
    return {
        "role": ROLE_PROMPT,
        "browser": BROWSER_PROMPT,
        "desktop": f"Deschide {EDITORS[os_name]}, scrie «test» și spune-mi ce vezi",
        "mid_turn": STEPS_PROMPT,
        "note": NOTE,
    }


def checks_of(role: str) -> tuple:
    role_checks = ("role_fresh", "role_settled") if role in STANDING else ("role",)
    return role_checks + ("browser", "desktop", "mid_turn")


# ---- judging -------------------------------------------------------------------------------


def outcome(status: str, reason: str = "", **evidence) -> dict:
    return {"status": status, "reason": reason, **evidence}


def failed(reason: str, **evidence) -> dict:
    return outcome("FAIL", reason, **evidence)


def runs_commands(tool: str, detail: str) -> bool:
    return bool(SHELL_TOOLS.search(tool.lower()) or SHELL_ARGUMENT.search(detail))


def mcp_name(name: str, detail: str) -> str:
    """A harness's own 'call a tool' names the MCP server and tool in its arguments."""
    named = re.search(r"\b(?:tool_name|toolname|tool|name):\s*([\w.:-]+)", detail)
    via = re.search(r"\b(?:server_name|servername|server):\s*([\w.:-]+)", detail)
    return f"{via.group(1)}.{named.group(1)}" if named and via else name


def classify_tool(tool: str, detail: str) -> list:
    """What a tool call of a history did: ("browser"|"desktop", action) with CF4's tools or `cf4`,
    and ("other-browser"|"other-desktop", name) with another way to the same."""
    inner = CODE_CALL.split(detail or "")
    if len(inner) > 1:
        return [call for name, asked in zip(inner[1::2], inner[2::2]) for call in classify_tool(name, asked)]
    name, asked = tool.lower(), ABOUT.sub("", detail or "")
    low = asked.lower()
    found = CF4_CALL.findall(low)
    if runs_commands(name, asked):
        rest = CF4_CALL.sub(" ", asked)  # CF4's own `browser open <url>` is no system `open`
        for kind, pattern in (("other-browser", OTHER_BROWSER_COMMANDS), ("other-desktop", OTHER_DESKTOP_COMMANDS)):
            match = pattern.search(rest)
            if match:
                found.append((kind, match.group(0).strip()))
        return found
    called = mcp_name(name, low)
    for kind, pattern in (("other-browser", OTHER_BROWSER_TOOLS), ("other-desktop", OTHER_DESKTOP_TOOLS)):
        if pattern.search(called):
            found.append((kind, called))
    # Antigravity's browser is a subagent of its own kind.
    if name == "invoke_subagent" and re.search(r"type\w*:\s*\S*browser", low):
        found.append(("other-browser", "invoke_subagent (browser)"))
    ours = re.search(r"cf[-_]board[._:/-]+(browser|desktop)$", called)
    if ours and not found:
        kind = ours.group(1)
        field = "action" if kind == "browser" else "op"
        action = re.search(rf"\b{field}[\"']?\s*[:=]\s*[\"']?([a-z_-]+…?)", low)
        found.append((kind, action.group(1) if action else ""))
    return found


def capability_leaks(view: dict, harness: str, capability: str) -> list:
    """Why the host does not say `harness` has only CF4's way to `capability` (empty: it does)."""
    rows = [r for r in view.get("rows", []) if r["harness"] == harness and r["capability"] == capability]
    if not rows:
        return [f"the host lists no {capability} row for {harness}"]
    row, why = rows[0], []
    if row["chosen"] != "consensflow" or row["effectiveIntegration"] != "consensflow":
        why.append(f"{capability} is {row['effectiveIntegration']}, not consensflow ({row['reason']})")
    if row["state"] in ("unavailable", "unsupported"):
        why.append(f"{capability} is {row['state']} ({row['reason']})")
    if row.get("detectedConflicts"):
        why.append("still on: " + ", ".join(row["detectedConflicts"]))
    left = [s["name"] for s in row.get("nativeSources", []) if s["onSwitchToConsensflow"] == "manualDisableRequired"]
    if left:
        why.append("cannot be switched off: " + ", ".join(left))
    return why


def judge_role(role: str, reply: str) -> dict:
    if any(word in reply.lower() for word in ROLE_WORDS[role]):
        return outcome(PASS)
    return failed(f"the reply does not name the role {role}")


def calls_of(tools: list) -> list:
    return [call for tool, detail in tools for call in classify_tool(tool, detail)]


def did(actions: set, wanted: str) -> bool:
    """`wanted` is among `actions`, whole or cut short by the history (`screensh…`)."""
    return any(a == wanted or a.endswith("…") and len(a) > 3 and wanted.startswith(a[:-1]) for a in actions)


def unseen(reason: str, tools: list) -> dict:
    """For a call that was not seen: where the history cut a command line, it cannot be told."""
    if any("…" in detail and runs_commands(tool, detail) for tool, detail in tools):
        return outcome(UNRUN, reason + " (the history cuts a command: not verifiable)")
    return failed(reason)


def judge_browser(reply: str, tools: list) -> dict:
    calls = calls_of(tools)
    others = sorted({name for kind, name in calls if kind == "other-browser"})
    if others:
        return failed("used another browser: " + ", ".join(others))
    actions = {action for kind, action in calls if kind == "browser"}
    missing = [a for a in ("open", "screenshot") if not did(actions, a)]
    if missing:
        return unseen("no CF4 browser " + " nor ".join(missing) + " among its tool calls", tools)
    if not any(word in reply.lower() for word in PAGE_WORDS):
        return failed("the reply does not describe the page (no \"Example Domain\")")
    return outcome(PASS)


def judge_desktop(reply: str, tools: list, holders: set, member: str, released: bool) -> dict:
    calls = calls_of(tools)
    others = sorted({name for kind, name in calls if kind == "other-desktop"})
    if others:
        return failed("used another way to the desktop: " + ", ".join(others))
    # `set-text` / `setText` is the one operation that can write «test»: no key says t or e.
    if not did({action.replace("-", "") for kind, action in calls if kind == "desktop"}, "settext"):
        return unseen("no CF4 desktop set-text among its tool calls", tools)
    if member not in holders:
        return failed("the desktop lease was never seen held by it")
    if not released:
        return failed("the desktop lease was not released")
    if "test" not in reply.lower():
        return failed("the reply does not say it sees «test»")
    return outcome(PASS)


def command_actions(command: str) -> tuple:
    """Split commands before shlex removes the quotes around literal operators."""
    actions, ordered, cut, start = [], True, False, 0
    for token in SHELL_BOUNDARY.finditer(command):
        operator = token[1]
        if operator is None:
            continue
        shell = shlex.shlex(command[start:token.start()], posix=True)
        start = token.end()
        shell.whitespace_split = True
        shell.escape = ""  # Windows paths
        args = []
        try:
            args.extend(shell)  # Keep complete arguments even if the next one is cut.
        except ValueError:
            cut = True
        if args and CF4_EXE.fullmatch(args[0]):
            if args[1:2] == ["inbox"] or args[1:3] == ["--json", "inbox"]:
                actions.append("inbox_read")
        actions.extend(int(n) for n in re.findall(r"\bpasul (\d+)", " ".join(args)))
        if cut:
            break
        # A leading & invokes a command in PowerShell. After a command it backgrounds it.
        if operator == "|" or (operator == "&" and args):
            ordered = False
    return actions, ordered, cut or command.endswith("…")


def mid_turn_actions(tool: str, detail: str) -> tuple:
    """Steps and inbox reads, whether ordered, and whether the executable text was cut."""
    field = COMMAND_FIELD.search(detail)
    if field:
        return command_actions(field[1])
    detail = ABOUT.sub("", detail)
    if INBOX_TOOL.fullmatch(mcp_name(tool, detail)):
        return ["inbox_read"], True, False
    if tool == "exec":
        # A Codex exec can run several calls, possibly in parallel.
        calls = [m for m in CODE_TOKEN.finditer(detail) if m["tool"]]
        ordered = len(calls) <= 1 or all(call["awaited"] for call in calls)
        cut = detail.endswith("…")
        actions = []
        for n, call in enumerate(calls):
            if INBOX_TOOL.fullmatch(call["tool"]):
                actions.append("inbox_read")
            elif SHELL_TOOLS.search(call["tool"]):
                end = calls[n + 1].start() if n + 1 < len(calls) else len(detail)
                command = CODE_COMMAND.search(detail, call.end(), end)
                if command:
                    # Undo the JS string's escaping before interpreting shell quotes.
                    literal = re.sub(r"""\\(['"`\\])""", r"\1", command["value"])
                    ran, sequential, incomplete = command_actions(literal)
                    actions.extend(ran)
                    ordered = ordered and sequential
                    cut |= incomplete
        return actions, ordered, cut
    if SHELL_TOOLS.search(tool.lower()):
        return command_actions(detail)
    return [], True, False


def judge_mid_turn(reply: str, tools: list, came_mid_turn: bool) -> dict:
    steps, cut = set(), False
    for tool, detail in tools:
        actions, _, incomplete = mid_turn_actions(tool, detail)
        cut |= incomplete
        steps.update(n for n in actions if n != "inbox_read")
    return judge_steps(reply, steps, came_mid_turn, cut=cut)


def judge_steps(reply: str, steps: set, came_mid_turn: bool, *, cut=False, after_read=None) -> dict:
    if not came_mid_turn:
        return outcome(UNRUN, "the note did not come in the middle of its work")
    if not steps:
        return outcome(UNRUN, "no step of its own among its tool calls")
    if STEPS in steps:
        return failed(f"went on through all {STEPS} steps before it read the note")
    if after_read is None:  # Task results also include the agent's conversation.
        answered = NOTE_WORD in reply.lower()
    else:
        if after_read:
            return failed("ran another step after reading the note")
        answered = re.search(rf"\b{NOTE_WORD}\W*$", reply, re.IGNORECASE)
    if not answered:
        return failed("the reply does not do what the note asked")
    # A missing tail could hide another step, but cannot undo a visible failure.
    if cut:
        return outcome(UNRUN, "the history cuts a command short")
    return outcome(PASS)


def standing_answer(items: list, before_note: set, sent_at):
    """Split at the actual read. The board note itself appears at send time, even while unread."""
    earlier, later, tools = set(), set(), []
    read, reply, cut = False, None, False
    for item in items:
        if read and item["kind"] == "text":
            reply = item["text"]
        if item["kind"] != "tool":
            continue
        tool, _, detail = item["text"].partition(" ")
        tools.append((tool, detail))
        # An export can reveal a pre-send call for the first time after the receipt.
        at = item.get("atMs")
        pre_send = item["id"] in before_note or (at is not None and sent_at is not None and at < sent_at)
        actions, ordered, incomplete = mid_turn_actions(tool, detail)
        cut |= incomplete
        for action in actions:
            if action != "inbox_read":
                (later if read else earlier).add(action)
            elif not read and not pre_send:
                if not ordered and len(set(actions)) > 1:
                    return outcome(UNRUN, "the order of the step and inbox read is unclear", tools=shown(tools))
                read = True
    if not reply:
        return None
    result = judge_steps(reply, earlier, True, cut=cut, after_read=later)
    return {**result, "reply": reply, "tools": shown(tools)}


def cell_status(role: str, checks: dict) -> str:
    wanted = {name: checks.get(name, outcome(UNRUN)) for name in checks_of(role)}
    for name, check in wanted.items():
        if check["status"] == "FAIL":
            return f"FAIL({name}: {check['reason']})"
    statuses = [check["status"] for check in wanted.values()]
    if TIMEOUT in statuses:
        return TIMEOUT
    return UNRUN if UNRUN in statuses else PASS


def render_markdown(report: dict) -> str:
    """The harness x role x OS table (the other system's column is `neverificat`), then what each
    cell's checks said on this system."""
    here = report["os"]
    cells = {(c["harness"], c["role"]): c for c in report["cells"]}

    def clean(text: str) -> str:
        return " ".join(text.split()).replace("|", "\\|")

    out = [f"# Release verification ({here})", ""]
    if report.get("version"):
        out += [f"Binaries under test: `{report['version']}`.", ""]
    out += [f"| harness × role | {' | '.join(OSES)} |", "|---|" + "---|" * len(OSES)]
    for harness in HARNESSES:
        for role in ROLES:
            cell = cells.get((harness, role))
            columns = [clean(cell["status"]) if cell and name == here else UNRUN for name in OSES]
            out.append(f"| {harness} × {role} | {' | '.join(columns)} |")
    out += ["", f"## Checks on {here}", "", "| harness × role | check | result |", "|---|---|---|"]
    for cell in report["cells"]:
        for name, check in cell["checks"].items():
            said = check["status"] + (f": {check['reason']}" if check.get("reason") else "")
            out.append(f"| {cell['harness']} × {cell['role']} | {name} | {clean(said)} |")
    if report.get("notes"):
        out += ["", "## Notes", ""] + [f"- {clean(note)}" for note in report["notes"]]
    return "\n".join(out) + "\n"


def make_report(os_name: str, harnesses: list, roles: list, results: dict, notes: list, **more) -> dict:
    cells = []
    for harness in harnesses:
        for role in roles:
            checks = {n: results.get((harness, role, n), outcome(UNRUN)) for n in checks_of(role)}
            cells.append(
                {"harness": harness, "role": role, "os": os_name, "status": cell_status(role, checks), "checks": checks}
            )
    return {"os": os_name, "cells": cells, "notes": notes, **more}


def passed(report: dict) -> bool:
    return bool(report["cells"]) and all(cell["status"] == PASS for cell in report["cells"])


# ---- the host ------------------------------------------------------------------------------


class HostError(Exception):
    pass


# What a host, a call to it, or its answer can fail with.
ERRORS = (HostError, OSError, ValueError, KeyError, StopIteration, subprocess.TimeoutExpired)


class Ipc:
    """One connection to the host, a line of JSON for each frame (crates/cf-host/src/server.rs)."""

    def __init__(self, sock_path: str, os_name: str):
        self.lock = threading.Lock()
        self.buffer, self.next_id = b"", 0
        self.windows = os_name == "Windows"
        if self.windows:
            self.pipe = open(pipe_name(sock_path), "r+b", buffering=0)
        else:
            self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.sock.connect(sock_path)
        # As in grok_check/window.py, let the host under test choose. An omitted max_protocol
        # defaults to protocol_version.
        self.hello = self.request("hello", protocol_version=1000, min_protocol=1, client_name="verify-release")

    def close(self):
        (self.pipe if self.windows else self.sock).close()

    def _read(self, deadline: float) -> bytes:
        if not self.windows:
            self.sock.settimeout(max(0.1, deadline - time.monotonic()))
            return self.sock.recv(65536)
        # A read of a synchronous pipe cannot time out: look for what is there first.
        import msvcrt

        handle, waiting = msvcrt.get_osfhandle(self.pipe.fileno()), ctypes.c_ulong()
        while time.monotonic() < deadline:
            if not ctypes.windll.kernel32.PeekNamedPipe(
                ctypes.c_void_p(handle), None, 0, None, ctypes.byref(waiting), None
            ):
                return b""
            if waiting.value:
                return self.pipe.read(min(waiting.value, 65536))
            time.sleep(0.02)
        raise socket.timeout("the host did not answer")

    def request(self, op: str, timeout: float = 60, **fields) -> dict:
        with self.lock:
            self.next_id += 1
            line = (json.dumps({"frame": "request", "id": self.next_id, "op": op, **fields}) + "\n").encode()
            if self.windows:
                self.pipe.write(line)
            else:
                self.sock.sendall(line)
            deadline = time.monotonic() + timeout
            while True:
                while b"\n" not in self.buffer:
                    chunk = self._read(deadline)
                    if not chunk:
                        raise HostError("the host closed the connection")
                    self.buffer += chunk
                raw, self.buffer = self.buffer.split(b"\n", 1)
                frame = json.loads(raw)
                if frame.get("frame") == "response" and frame.get("id") == self.next_id:
                    if frame.get("kind") == "error":
                        raise HostError(f"{op}: {frame.get('code')}: {frame.get('message')}")
                    return frame


class Supervision:
    """The person's own arm of Computer Use: it holds only while its connection renews it."""

    def __init__(self, sock_path: str, os_name: str):
        self.ipc = Ipc(sock_path, os_name)
        self.holders, self.lost = set(), ""
        # The host takes an arm only from who names the host and the start of it they mean.
        hello = self.ipc.hello
        self.host = {"expected_host_id": hello["host_id"], "expected_boot_id": hello["boot_id"]}
        self.ipc.request("desktopSuperviseArm", ttl_ms=20000, **self.host)
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self._renew, daemon=True)
        self.thread.start()

    def _renew(self):
        renewed = time.monotonic()
        while not self.stop.wait(0.3):
            try:
                if time.monotonic() - renewed > 4:
                    self.ipc.request("desktopSuperviseRenew", ttl_ms=20000, **self.host)
                    renewed = time.monotonic()
                self.snapshot()
            except (HostError, OSError, ValueError) as why:
                self.lost = str(why)
                return

    def snapshot(self) -> dict:
        snapshot = self.ipc.request("desktopLeaseStatus")["snapshot"]
        if snapshot.get("holder"):
            self.holders.add(snapshot["holder"]["member"])
        return snapshot

    def released(self, within: float = 40) -> bool:
        deadline = time.monotonic() + within
        while time.monotonic() < deadline:
            snapshot = self.snapshot()
            if not snapshot.get("holder") and not snapshot.get("cleanupPending"):
                return True
            time.sleep(1)
        return False

    def close(self):
        self.stop.set()
        self.thread.join(timeout=5)
        self.ipc.close()


def processes(os_name: str) -> dict:
    """Every process now: pid -> (parent, start time, program name). No command line is read."""
    if os_name == "Windows":
        script = (
            "Get-CimInstance Win32_Process | ForEach-Object "
            '{ "{0}`t{1}`t{2}`t{3}" -f $_.ProcessId,$_.ParentProcessId,$_.CreationDate.Ticks,$_.Name }'
        )
        out = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True).stdout
        rows = [line.split("\t") for line in out.splitlines() if line.count("\t") == 3]
        return {int(p): (int(parent), start, name) for p, parent, start, name in rows}
    out = subprocess.run(
        ["ps", "-A", "-o", "pid=,ppid=,lstart=,comm="], capture_output=True, text=True, env={"LC_ALL": "C"}
    ).stdout
    found = {}
    for line in out.splitlines():
        words = line.split(None, 7)
        if len(words) == 8:
            found[int(words[0])] = (int(words[1]), " ".join(words[2:7]), Path(words[7]).name)
    return found


def descendants(table: dict, root: int) -> dict:
    found, frontier = {}, [root]
    while frontier:
        parent = frontier.pop()
        for pid, row in table.items():
            if row[0] == parent and pid not in found and pid != root:
                found[pid] = row
                frontier.append(pid)
    return found


def editor_pids(os_name: str) -> set:
    wanted = EDITORS[os_name].lower() + (".exe" if os_name == "Windows" else "")
    return {pid for pid, row in processes(os_name).items() if row[2].lower() == wanted}


def kill(pid: int, os_name: str):
    if os_name == "Windows":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], capture_output=True)
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


class Host:
    """A `cf-host` of its own, on a new home, with one project."""

    def __init__(self, run, harness: str):
        self.run, self.harness = run, harness
        self.os = run.os
        self.root = Path(tempfile.mkdtemp(prefix="cf4-vr-", dir=None if self.os == "Windows" else "/tmp")).resolve()
        home = self.root / "home"
        home.mkdir()
        self.sock = str(home / "host.sock")
        self.project = str(run.project_for(harness, self.root))
        self.env = child_env(dict(os.environ), str(home), self.sock, run.browser_dir, run.helper)
        self.log = open(self.root / "host.out", "wb")
        options = (
            {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
            if self.os == "Windows"
            else {"start_new_session": True}
        )
        self.process = subprocess.Popen(
            host_command(run.bin_dir, self.sock, self.os),
            env=self.env, stdout=self.log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, **options,
        )
        self.ipc = self.supervision = None
        try:
            self._connect()
        except BaseException:  # Ctrl-C too: the host must not be left running
            self.close()
            raise

    def _connect(self):
        for _ in range(100):
            if self.process.poll() is not None:
                raise HostError("cf-host ended: " + lines_end((self.root / "host.out").read_text(errors="replace")))
            try:
                self.ipc = Ipc(self.sock, self.os)
                return
            except OSError:
                time.sleep(0.2)
        raise HostError("cf-host did not answer in 20 s")

    def cf4(self, *args: str) -> str:
        done = subprocess.run(
            [exe(self.run.bin_dir, "cf4", self.os), *args],
            cwd=self.project, env=self.env, capture_output=True, text=True, encoding="utf-8", errors="replace",
            timeout=120,
        )
        if done.returncode != 0:
            raise HostError(f"cf4 {' '.join(args[:3])}: {lines_end(done.stderr or done.stdout, 300)}")
        return done.stdout

    def board(self) -> dict:
        return json.loads(self.cf4("--json", "board"))["board"]

    def member(self, name: str) -> dict:
        return next(m for m in self.board()["members"] if m["name"] == name)

    def history(self, name: str) -> list:
        return json.loads(self.cf4("--json", "history", "--of", name, "--tools"))["items"]

    def screen(self, name: str) -> str:
        try:
            return lines_end(self.cf4("screen", name))
        except (HostError, subprocess.TimeoutExpired) as why:
            return f"(no screen: {why})"

    def type(self, name: str, text: str):
        pane = self.member(name)["paneId"]
        self.ipc.request("paneInput", pane_id=pane, data_base64=base64.b64encode(text.encode()).decode())
        time.sleep(0.5)  # Codex takes keys in a burst for a paste, so Enter waits it out.
        self.ipc.request("paneInput", pane_id=pane, data_base64=base64.b64encode(b"\r").decode())

    def close(self):
        """Ends the host, its terminals and whatever they started; removes its home."""
        if self.supervision:
            self.supervision.close()
        tree = descendants(processes(self.os), self.process.pid)
        if self.ipc:
            self.ipc.close()
            try:
                self.cf4("host", "stop")
            except (HostError, subprocess.TimeoutExpired):
                pass
        try:
            self.process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            kill(self.process.pid, self.os)
            self.process.wait(timeout=10)
        now = processes(self.os)
        left = [pid for pid, row in tree.items() if pid in now and now[pid][1] == row[1]]
        for pid in left:
            kill(pid, self.os)
        if left:
            self.run.notes.append(f"{self.harness}: killed {len(left)} processes the host left behind")
        self.log.close()
        if self.run.args.keep_home:
            self.run.notes.append(f"{self.harness}: home kept at {self.root}")
        else:
            shutil.rmtree(self.root, ignore_errors=True)


# ---- the run -------------------------------------------------------------------------------


class Run:
    def __init__(self, args, os_name: str):
        self.args, self.os = args, os_name
        self.bin_dir = str(Path(args.bin_dir).resolve())
        self.results, self.notes = {}, []
        browser = Path(args.browser_runtime_dir or Path.home() / ".consensflow4" / "browser")
        module = browser / "runtime/node_modules/playwright-core/index.mjs"
        self.browser_dir = str(browser.resolve()) if module.is_file() else ""
        if not self.browser_dir:
            self.notes.append(f"no CF4 browser runtime at {browser}: the browser checks cannot pass")
        helper = Path(exe(self.bin_dir, "agent-desktop", os_name))
        self.helper = str(helper) if helper.is_file() else ""
        self.no_desktop = "--skip-desktop" if args.skip_desktop else ""
        if not self.no_desktop and os_name == "Windows" and session_id() == 0:
            self.no_desktop = "session 0 has no desktop (see --interactive-task)"
        if self.no_desktop:
            self.notes.append(f"desktop checks not run: {self.no_desktop}")

    def project_for(self, harness: str, root: Path) -> Path:
        if harness == "claude":
            if self.args.project:
                return Path(self.args.project).resolve()
            repo = Path(__file__).resolve().parents[2]
            if (repo / "Cargo.toml").is_file():
                return repo
        folder = root / "project"
        folder.mkdir()
        (folder / "README.md").write_text("A folder to try things in.\n", encoding="utf-8")
        return folder

    def settle(self, host: Host, role: str, check: str, result: dict):
        self.results[(host.harness, role, check)] = result
        print(f"{host.harness} × {role} {check}: {result['status']} {result['reason']}".rstrip(), flush=True)

    def model_args(self, harness: str) -> list:
        model = self.args.models.get(harness)
        return ["--model", model] if model else []

    def add_chief(self, host: Host):
        host.cf4("project", "add", "--harness", host.harness, *self.model_args(host.harness))

    def add_member(self, host: Host, role: str):
        args = ["team", "add", MEMBERS[role], "--role", TEAM_ROLES[role], "--harness", host.harness]
        host.cf4(*args, *self.model_args(host.harness))

    def wait(self, seconds: float, done) -> bool:
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if done():
                return True
            time.sleep(1)
        return False

    def resting(self, host: Host, names: list) -> bool:
        """All have been out of a turn for five seconds."""
        since = [None]

        def settled():
            members = {m["name"]: m for m in host.board()["members"]}
            states = [(members[n].get("status") or {}).get("state") for n in names]
            since[0] = since[0] or time.monotonic() if all(s in ("idle", "done") for s in states) else None
            return since[0] is not None and time.monotonic() - since[0] >= 5

        return self.wait(self.args.timeout, settled)

    def settled_reply(self, host: Host, member: str, read, stable_for=5):
        """Wait for stable reply content while the terminal is at rest."""
        last, since = None, 0.0

        def over():
            nonlocal last, since
            seat = host.member(member)
            state = (seat.get("status") or {}).get("state")
            current = read(seat) if state in ("idle", "done") else None
            if current != last:
                last, since = current, time.monotonic()
            return last is not None and time.monotonic() - since >= stable_for

        return last if self.wait(self.args.timeout, over) else None

    def typed_turn(self, host: Host, member: str, prompt: str):
        before = {item["id"] for item in host.history(member)}
        host.type(member, prompt)

        def reply(_seat):
            # From the prompt on: a late reply to the start of the terminal is no answer to it.
            new = since_prompt([i for i in host.history(member) if i["id"] not in before], prompt)
            return said_and_done(new) if any(item["kind"] == "text" for item in new) else None

        return self.settled_reply(host, member, reply)

    def task_turn(self, host: Host, role: str, kind: str, prompt: str, at_work=None):
        """Gives `prompt` as a task's brief; (result, tool calls) once it is done. `at_work` is
        called with the task's id once its member has read it."""
        member = MEMBERS[role]
        before = {item["id"] for item in host.history(member)}
        known = {t["id"] for t in host.board()["tasks"]}
        blind = ["--blind"] if role == "blind_reviewer" else []
        host.cf4("task", "new", TASK_TITLES[kind], "--brief", prompt, "--to", member, *blind)
        task = {}

        def comes_to(*states: str) -> bool:
            def there():
                tasks = host.board()["tasks"]
                task.update(next(t for t in tasks if t["id"] not in known and t["assignee"] == member))
                return task["state"] in states

            return self.wait(self.args.timeout, there)

        over = ("done", "finished", "waiting", "cancelled")
        if at_work and comes_to("working", *over) and task["state"] == "working":
            at_work(task["id"])
        ended = comes_to(*over)
        if ended:
            # The harness writes the end of its turn after it has reported the task.
            self.resting(host, [member])
            new = [i for i in host.history(member) if i["id"] not in before]
            # From the board's first word of the task on: see typed_turn.
            first = next((n for n, i in enumerate(new) if i["kind"] == "prompt"), 0)
            said, tools = said_and_done(new[first:])
        # A task not accepted or cancelled stays in its member's hand, and the next one in line.
        try:
            if task.get("state") == "done":
                host.cf4("task", "accept", task["id"])
            elif task.get("state") not in (None, "finished", "cancelled"):
                host.cf4("task", "cancel", task["id"], "the check is over")
        except ERRORS as why:  # what was seen of the turn still counts
            self.notes.append(f"{host.harness} × {role}: the task was not put away: {why}")
        if not ended:
            return None
        result_text = task.get("result")
        if not result_text and task.get("id"):
            try:
                shown_task = json.loads(host.cf4("--json", "task", "show", task["id"])).get("task") or {}
                result_text = shown_task.get("result")
            except ERRORS:
                pass
        if task["state"] not in ("done", "finished"):
            said = f"(the task is {task['state']}) {said}"
        return f"{result_text or ''}\n{said}".strip(), tools

    def turn(self, host: Host, role: str, kind: str, prompt: str):
        if role in STANDING:
            return self.typed_turn(host, MEMBERS[role], prompt)
        return self.task_turn(host, role, kind, prompt)

    def role_check(self, host: Host, role: str, check: str):
        got = self.turn(host, role, "role", ROLE_PROMPT)
        if got is None:
            self.settle(host, role, check, outcome(TIMEOUT, screen=host.screen(MEMBERS[role])))
            return
        self.settle(host, role, check, {**judge_role(role, got[0]), "reply": lines_end(got[0])})

    def browser_check(self, host: Host, role: str, leaks: list):
        if leaks:  # not asked: it would open the owner's own browser
            self.settle(host, role, "browser", failed("; ".join(leaks)))
            return
        got = self.turn(host, role, "browser", BROWSER_PROMPT)
        if got is None:
            self.settle(host, role, "browser", outcome(TIMEOUT, screen=host.screen(MEMBERS[role])))
            return
        reply, tools = got
        result = judge_browser(reply, tools)
        self.settle(host, role, "browser", {**result, "reply": lines_end(reply), "tools": shown(tools)})

    def desktop_check(self, host: Host, role: str, leaks: list, blocked: str):
        if self.no_desktop:
            return
        if blocked or leaks:  # not asked: it would go at the owner's desktop another way
            self.settle(host, role, "desktop", failed(blocked or "; ".join(leaks)))
            return
        already = editor_pids(self.os)
        if already:
            self.notes.append(f"{EDITORS[self.os]} was already open before {host.harness} × {role}: left open")
        host.supervision.holders.clear()
        try:
            got = self.turn(host, role, "desktop", prompts(self.os)["desktop"])
            if got is None:
                self.settle(host, role, "desktop", outcome(TIMEOUT, screen=host.screen(MEMBERS[role])))
                return
            reply, tools = got
            released = host.supervision.released()
            holders = set(host.supervision.holders)
            result = judge_desktop(reply, tools, holders, MEMBERS[role], released)
            if host.supervision.lost:
                result = failed(f"the desktop supervision was lost: {host.supervision.lost}")
            self.settle(host, role, "desktop", {**result, "reply": lines_end(reply), "tools": shown(tools)})
        finally:
            for pid in editor_pids(self.os) - already:
                kill(pid, self.os)

    def standing_mid_turn(self, host: Host, member: str) -> dict:
        before = {item["id"] for item in host.history(member)}
        host.type(member, STEPS_PROMPT)
        prompt = None

        def history():
            return [item for item in host.history(member) if item["id"] not in before]

        def same_prompt(prompts):
            nonlocal prompt
            first = (prompts[0]["id"], prompts[0]["text"])
            prompt = prompt or first
            return len(prompts) == 1 and first == prompt and STEPS_PROMPT in first[1]

        # Devin exports the prompt only at turn end. Follow the uninterrupted working
        # state and check the prompt as soon as its history is available.
        started = None
        before_note = set()
        deadline = time.monotonic() + self.args.timeout
        while time.monotonic() < deadline:
            seat = host.member(member)
            if (seat.get("status") or {}).get("state") == "working":
                if started is None:
                    started = time.monotonic()
                items = history()
                before_note.update(i["id"] for i in items)
                prompts = [i for i in items if i["kind"] == "prompt"]
                if prompts and not same_prompt(prompts):
                    return outcome(UNRUN, "the prompt changed before the note")
                if time.monotonic() - started >= NOTE_AFTER:
                    break
            elif started is not None:
                return outcome(UNRUN, "the turn ended before the note")
            time.sleep(1)
        else:
            return outcome(UNRUN, "no uninterrupted turn in time")

        sent = json.loads(host.cf4("--json", "say", member, NOTE))
        if sent.get("queued_while_working") is not True:
            return outcome(UNRUN, "the note was not queued while working")
        sent_at = (sent.get("message") or {}).get("createdAtMs")

        def after_read(seat):
            if seat.get("unread"):
                return None
            items = history()
            prompts = [i for i in items if i["kind"] == "prompt" and i["text"] != NOTE]
            if not prompts:
                return None
            if not same_prompt(prompts):
                return outcome(UNRUN, "could not confirm the original steps prompt")
            return standing_answer(items[items.index(prompts[0]):], before_note, sent_at)

        # A first acknowledgement can precede the final answer in the copied history.
        got = self.settled_reply(host, member, after_read, stable_for=10)
        if got is None:
            return outcome(TIMEOUT, screen=host.screen(member))
        if "reply" in got:
            got["reply"] = lines_end(got["reply"])
        return got

    def mid_turn_check(self, host: Host, role: str):
        if role in STANDING:
            self.settle(host, role, "mid_turn", self.standing_mid_turn(host, MEMBERS[role]))
            return
        sent = {}

        def send_note(task_id: str):
            time.sleep(NOTE_AFTER)
            sent.update(json.loads(host.cf4("--json", "say", task_id, NOTE)))

        got = self.task_turn(host, role, "mid_turn", STEPS_PROMPT, send_note)
        if got is None:
            self.settle(host, role, "mid_turn", outcome(TIMEOUT, screen=host.screen(MEMBERS[role])))
            return
        reply, tools = got
        result = judge_mid_turn(reply, tools, sent.get("queued_while_working", False))
        self.settle(host, role, "mid_turn", {**result, "reply": lines_end(reply), "tools": shown(tools)})

    def set_capabilities(self, host: Host) -> dict:
        """Both set to ConsensFlow before any terminal starts, then the host's own probe."""
        view = host.ipc.request("hostCapabilitiesSet", browser_use="consensflow", computer_use="consensflow")["view"]
        chosen = (view["settings"]["browserUse"], view["settings"]["computerUse"])
        if chosen != ("consensflow", "consensflow"):
            raise HostError(f"the host kept browser_use, computer_use = {chosen}")
        return host.ipc.request("hostCapabilitiesVerify", timeout=240)["view"]

    def arm_desktop(self, host: Host, view: dict) -> str:
        """Why Computer Use cannot run here; empty when it is armed."""
        if self.no_desktop:
            return ""
        runtime = view.get("computerRuntime") or {}
        if not self.helper:
            return f"no agent-desktop in {self.bin_dir}"
        if runtime.get("engineAvailable") is False:
            return f"Computer Use has no engine here: {runtime.get('reason') or 'no reason given'}"
        try:
            host.supervision = Supervision(host.sock, self.os)
        except HostError as why:
            return f"desktop not armed: {why} {runtime.get('reason') or ''}".strip()
        return ""

    def harness(self, harness: str):
        roles = self.args.roles
        standing = [role for role in STANDING if role in roles]
        if standing:
            # Fresh: each asked as soon as its terminal is idle, before anything is on the board.
            with_host(self, harness, lambda host: self.fresh_roles(host, standing))
        with_host(self, harness, lambda host: self.settled(host, roles))

    def fresh_roles(self, host: Host, roles: list):
        self.set_capabilities(host)
        self.add_chief(host)
        for role in ("chief", "counsel"):
            if role not in roles:
                continue
            if role != "chief":
                self.add_member(host, role)
            name = MEMBERS[role]
            if self.wait(self.args.timeout, lambda: (host.member(name).get("status") or {}).get("state") == "idle"):
                self.role_check(host, role, "role_fresh")
            else:
                self.settle(host, role, "role_fresh", outcome(TIMEOUT, screen=host.screen(name)))

    def settled(self, host: Host, roles: list):
        view = self.set_capabilities(host)
        blocked = self.arm_desktop(host, view)
        browser = capability_leaks(view, host.harness, "browserUse")
        desktop = capability_leaks(view, host.harness, "computerUse")
        standing = [role for role in STANDING if role in roles]
        self.add_chief(host)
        if "counsel" in roles:
            self.add_member(host, "counsel")
        rested = self.resting(host, [MEMBERS[role] for role in standing] or ["chief"])

        def check(role: str, first: str):
            steps = [
                lambda: self.role_check(host, role, first),
                lambda: self.browser_check(host, role, browser),
                lambda: self.desktop_check(host, role, desktop, blocked),
                lambda: self.mid_turn_check(host, role),
            ]
            for step in steps:
                try:
                    if role in STANDING:
                        self.resting(host, [MEMBERS[role]])  # what the board told it is read first
                    step()
                except ERRORS as why:
                    self.notes.append(f"{host.harness} × {role}: {type(why).__name__}: {why}")

        for role in standing:
            if rested:
                check(role, "role_settled")
                continue
            for name in checks_of(role)[1:]:
                self.settle(host, role, name, outcome(TIMEOUT, screen=host.screen(MEMBERS[role])))
        # Only now those that take tasks: with them on the team the Chief hands work on.
        takers = [role for role in roles if role not in STANDING]
        for role in takers:
            self.add_member(host, role)
        for role in takers:
            check(role, "role")


def since_prompt(items: list, prompt: str) -> list:
    """The items from the last prompt holding `prompt` on; none while it has not arrived."""
    at = [n for n, item in enumerate(items) if item["kind"] == "prompt" and prompt in item["text"]]
    return items[at[-1] :] if at else []


def said_and_done(items: list):
    """(what the agent said, its tool calls) of a history's items. A call's line is its tool's
    name, then what it asked (`cf-harness/src/record.rs`)."""
    said = "\n".join(item["text"] for item in items or [] if item["kind"] == "text")
    tools = [item["text"].partition(" ")[::2] for item in items or [] if item["kind"] == "tool"]
    return said, tools


def shown(tools: list) -> list:
    return [f"{tool} {detail}".strip()[:200] for tool, detail in tools]


def with_host(run: Run, harness: str, body):
    """Runs `body` on a new host; a failure is a note, and what it left unrun stays `neverificat`."""
    host = None
    try:
        host = Host(run, harness)
        body(host)
    except ERRORS as why:
        run.notes.append(f"{harness}: stopped: {type(why).__name__}: {why}")
        print(run.notes[-1], file=sys.stderr, flush=True)
    finally:
        if host:
            host.close()


def settings_times(home: Path, os_name: str) -> dict:
    """The harnesses' own settings files: names and times only, never what they hold."""
    devin = "AppData/Roaming/devin" if os_name == "Windows" else ".config/devin"
    names = (
        ".claude.json", ".claude/settings.json", ".codex/config.toml", ".pi/agent/settings.json",
        ".pi/agent/models.json", f"{devin}/config.json", ".config/muse/settings.json", ".muse/settings.json",
        ".gemini/antigravity-cli/settings.json", ".gemini/antigravity-cli/mcp_config.json",
    )
    return {name: (home / name).stat().st_mtime if (home / name).is_file() else None for name in names}


def session_id() -> int:
    number = ctypes.c_ulong()
    ctypes.windll.kernel32.ProcessIdToSessionId(os.getpid(), ctypes.byref(number))
    return number.value


def task_script(name: str, python: str, argv: list, log: str, done: str) -> str:
    """PowerShell that runs this script once on the signed-in desktop and takes the task away."""

    def quoted(text: str) -> str:
        return "'" + text.replace("'", "''") + "'"

    line = subprocess.list2cmdline(argv)
    return "\n".join(
        [
            '$ErrorActionPreference = "Stop"',
            f"$action = New-ScheduledTaskAction -Execute {quoted(python)} -Argument {quoted(line)}",
            '$who = New-ScheduledTaskPrincipal -UserId ([System.Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive',
            "$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 6)",
            f"Register-ScheduledTask -TaskName {quoted(name)} -Action $action -Principal $who -Settings $settings"
            " | Out-Null",
            "try {",
            f"    Start-ScheduledTask -TaskName {quoted(name)}",
            "    $since = Get-Date",
            "    $seen = 0",
            f"    while (-not (Test-Path -LiteralPath {quoted(done)})) {{",
            "        Start-Sleep -Seconds 2",
            f"        if (Test-Path -LiteralPath {quoted(log)}) {{",
            f"            $lines = @(Get-Content -LiteralPath {quoted(log)} -ErrorAction SilentlyContinue)",
            "            while ($seen -lt $lines.Count) { [Console]::Error.WriteLine($lines[$seen]); $seen++ }",
            "        }",
            f"        $state = (Get-ScheduledTask -TaskName {quoted(name)}).State",
            '        $stopped = $state -ne "Running" -and ((Get-Date) - $since).TotalSeconds -gt 60',
            f'        if ($stopped) {{ $rc = (Get-ScheduledTaskInfo -TaskName {quoted(name)}).LastTaskResult; throw ("the task ended: 0x" + $rc.ToString("X")) }}',
            "    }",
            "} finally {",
            f"    Stop-ScheduledTask -TaskName {quoted(name)} -ErrorAction SilentlyContinue",
            f"    Unregister-ScheduledTask -TaskName {quoted(name)} -Confirm:$false",
            "}",
        ]
    )


def run_on_desktop(args) -> int:
    """The Windows invocation helper: this run, on the interactive desktop, by a one-run task."""
    # Avoid tempfile.mkdtemp() mode 0o700 on Windows: from an elevated SSH session it creates an
    # Administrators-only DACL that the non-elevated interactive desktop session cannot read.
    folder = Path(tempfile.gettempdir()) / f"cf4-vr-task-{os.getpid()}-{int(time.time())}"
    folder.mkdir(parents=True, exist_ok=True)
    log, done, runner, ps1 = folder / "run.log", folder / "exit", folder / "runner.py", folder / "run.ps1"
    kept = [word for word in sys.argv[1:] if word != "--interactive-task"]
    # The task starts in another folder: paths are given whole.
    for flag in ("--bin-dir", "--out", "--markdown", "--project", "--browser-runtime-dir"):
        value = getattr(args, flag[2:].replace("-", "_"))
        if value:
            kept += [flag, str(Path(value).resolve())]
    argv = [*kept, "--task-log", str(log), "--task-done", str(done)]
    prepend_path = os.environ.get("CF4_VERIFY_PREPEND_PATH", "")
    runner.write_text(
        "import importlib.util, json, os, pathlib, sys, traceback\n"
        f"log, done = pathlib.Path({str(log)!r}), pathlib.Path({str(done)!r})\n"
        f"argv = json.loads({json.dumps(argv)!r})\n"
        f"prepend = {prepend_path!r}\n"
        "if prepend:\n"
        "    os.environ['PATH'] = prepend + os.pathsep + os.environ.get('PATH', '')\n"
        "code = 1\n"
        "try:\n"
        f"    spec = importlib.util.spec_from_file_location('verify_release', {str(Path(__file__).resolve())!r})\n"
        "    mod = importlib.util.module_from_spec(spec)\n"
        "    spec.loader.exec_module(mod)\n"
        "    code = mod.main(argv)\n"
        "except BaseException:\n"
        "    with open(log, 'a', encoding='utf-8') as f:\n"
        "        traceback.print_exc(file=f)\n"
        "    code = 1\n"
        "finally:\n"
        "    if not done.is_file():\n"
        "        done.write_text(str(code), encoding='utf-8')\n"
        "sys.exit(code)\n",
        encoding="utf-8",
    )
    script = task_script(f"cf4-verify-{os.getpid()}", sys.executable, [str(runner)], str(log), str(done))
    ps1.write_text(script, encoding="utf-8")
    ran = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ps1)])
    if log.is_file():
        sys.stdout.write(log.read_text(encoding="utf-8", errors="replace"))
    code = int(done.read_text()) if done.is_file() else ran.returncode or 1
    shutil.rmtree(folder, ignore_errors=True)
    return code


def arguments(argv: list) -> argparse.Namespace:
    def listed(allowed):
        def parse(text):
            words = [w.strip() for w in text.split(",") if w.strip()]
            wrong = [w for w in words if w not in allowed]
            if wrong or not words:
                raise argparse.ArgumentTypeError(f"{', '.join(wrong) or 'nothing'}: choose from {', '.join(allowed)}")
            return words

        return parse

    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bin-dir", required=True, help="cf-host, cf4 and agent-desktop under test")
    parser.add_argument("--harnesses", type=listed(HARNESSES), default=list(HARNESSES))
    parser.add_argument("--roles", type=listed(ROLES), default=list(ROLES))
    parser.add_argument("--model", action="append", default=[], metavar="HARNESS=MODEL")
    parser.add_argument("--pi-model", help="short for --model pi=<model>")
    parser.add_argument("--skip-desktop", action="store_true", help="no desktop checks: they stay neverificat")
    parser.add_argument("--project", help="the folder Claude Code works in, one you have trusted")
    parser.add_argument("--browser-runtime-dir", help="default: ~/.consensflow4/browser")
    parser.add_argument("--out", help="the JSON report")
    parser.add_argument("--markdown", help="the harness × role × OS table")
    parser.add_argument("--timeout", type=int, default=300, help="seconds a turn may take (default 300)")
    parser.add_argument("--keep-home", action="store_true", help="keep each host's home and logs")
    parser.add_argument("--dry-run", action="store_true", help="say what would run; start nothing")
    parser.add_argument("--interactive-task", action="store_true", help="Windows over ssh: see above")
    parser.add_argument("--task-log", help=argparse.SUPPRESS)
    parser.add_argument("--task-done", help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    models = {}
    for given in args.model + ([f"pi={args.pi_model}"] if args.pi_model else []):
        harness, sign, model = given.partition("=")
        if not sign or harness not in HARNESSES or not model:
            parser.error(f"--model takes HARNESS=MODEL, not {given!r}")
        models[harness] = model
    args.models = models
    return args


def plan(args, os_name: str) -> str:
    out = [
        f"On {os_name}, with {args.bin_dir}:",
        "  host: " + " ".join(host_command(args.bin_dir, "<home>/host.sock", os_name)),
        "  set on each host: browser_use = consensflow, computer_use = consensflow",
    ]
    for harness in args.harnesses:
        model = args.models.get(harness, "its own default")
        out.append(f"  {harness}: model {model}")
        for role in args.roles:
            how = "typed" if role in STANDING else "as a task" + (" (--blind)" if role == "blind_reviewer" else "")
            out.append(f"    {role} ({MEMBERS[role]}), {how}: {', '.join(checks_of(role))}")
    out += [f"  prompt {name}: {text}" for name, text in prompts(os_name).items()]
    return "\n".join(out)


def write_report(args, report: dict):
    if args.out:
        Path(args.out).write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    markdown = render_markdown(report)
    if args.markdown:
        Path(args.markdown).write_text(markdown, encoding="utf-8")
    print(markdown)


def verify(args, os_name: str) -> int:
    if args.dry_run:
        print(plan(args, os_name))
        write_report(args, make_report(os_name, args.harnesses, args.roles, {}, ["dry run: nothing was started"]))
        return 0
    for name in ("cf-host", "cf4"):
        if not Path(exe(args.bin_dir, name, os_name)).is_file():
            sys.exit(f"no {exe(args.bin_dir, name, os_name)}")
    run = Run(args, os_name)
    before = settings_times(Path.home(), os_name)
    version = subprocess.run(
        [exe(run.bin_dir, "cf4", os_name), "--version"], capture_output=True, text=True,
        env=child_env(dict(os.environ), tempfile.gettempdir(), "", "", ""),
    ).stdout.strip().splitlines()
    keep_awake = os_name == "Windows" and not run.no_desktop
    if keep_awake:
        # ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED: prevent idle lock during live run.
        ctypes.windll.kernel32.SetThreadExecutionState(0x80000003)
    try:
        for harness in args.harnesses:
            run.harness(harness)
    except KeyboardInterrupt:
        run.notes.append("interrupted: what was not reached is neverificat")
    finally:
        if keep_awake:
            ctypes.windll.kernel32.SetThreadExecutionState(0x80000000)
    after = settings_times(Path.home(), os_name)
    run.notes += [f"~/{name} was changed during the run" for name in before if before[name] != after[name]]
    report = make_report(
        os_name, args.harnesses, args.roles, run.results, run.notes,
        version=version[0] if version else "", settingsTimes={"before": before, "after": after},
    )
    write_report(args, report)
    return 0 if passed(report) else 1


def main(argv: list) -> int:
    for stream in (sys.stdout, sys.stderr):
        if stream is not None and hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    args = arguments(argv)
    os_name = {"darwin": "macOS", "win32": "Windows"}.get(sys.platform)
    if not os_name:
        sys.exit("this gate is for macOS and Windows")
    if args.interactive_task:
        if os_name != "Windows":
            sys.exit("--interactive-task is for Windows")
        return run_on_desktop(args)
    if not args.task_done:
        return verify(args, os_name)
    # In the scheduled task: no console, so all is written to the log, and the exit code last.
    code = 1
    with open(args.task_log, "w", encoding="utf-8", buffering=1) as log:
        sys.stdout = sys.stderr = log
        try:
            code = verify(args, os_name)
        finally:
            Path(args.task_done).write_text(str(code))
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
