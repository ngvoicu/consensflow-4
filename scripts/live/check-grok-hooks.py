#!/usr/bin/env python3
"""A free check of how a member's Grok Build learns its role and rules: no login, no quota, and no
network but this machine. Run it after a Grok Build update.

    python3 scripts/live/check-grok-hooks.py [--bin <folder>] [--only <scenario>] [--keep]

A throwaway host, built from this repository, runs the installed `grok` in its terminals, with
Grok's model at a stand-in on this machine. What the stand-in was sent, what a hook of the check's
own saw Grok say, and what the host wrote down are held against each other, in five projects at
once:
  - live: a fresh Chief, then rules changed and brought by the board's wake, by a tool call and as
    a turn ends, after `/compact` and after `/new`; and told of a message in the middle of its turn;
  - again: started again, started again and then `/new`, and left by `/quit` with rules owed;
  - long: rules past what Grok takes of a hook (9,500 bytes), pointed to until they are read; and a
    sub-agent, which is given nothing, is not taken for the Chief, and whose shell runs anything but
    `cf4`;
  - task: a worker told of a message in the middle of its turn, that keeps its rules, and `/new`; and
    that it cannot enter the plan mode, whose plan waits for the person;
  - refused: turns the provider refuses. Grok may have a card open there that takes keys, and an Enter
    picked "Switch to Grok 4.7" in it once, which is saved in the person's own settings. The board
    types nothing into a terminal that stands in an error, and knows these for refusals: the member
    rests or is blocked, and another message does not start it again.

On macOS all runs under the system's sandbox with a home of its own; on Windows in folders of its
own. The person's `~/.grok` is never read or written. `--keep` leaves the scratch folder and names
it.
"""

import argparse
import json
import os
import secrets
import shutil
import sqlite3
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

from agy_check import box
from agy_check.programs import EXE, built, copy_programs, wait
from grok_check import provider, script, window

WAIT_SECONDS = 45
# How long a terminal rests, with nothing more asked of the model, before its turn is over.
REST_SECONDS = 1.0
# How long a message is given to show that it moved a terminal it must not.
MESSAGE_SECONDS = 5.0
EVENTS = ("SessionStart", "SessionEnd", "PostToolUse", "PostCompact", "Stop")
# Appends what a hook was handed to the file its argument names.
LOGGER = "import sys; open(sys.argv[1], 'ab').write(sys.stdin.buffer.read().strip() + b'\\n')"


def word(name):
    return f"{name}-{secrets.token_hex(3)}"


def set_up_grok(home, url, log):
    """A Grok home whose one model is the stand-in, with a hook of its own that keeps every event."""
    (home / "hooks").mkdir(parents=True)
    # JSON's strings are TOML's too.
    said = json.dumps
    config = f"""[models]
default = "stand-in"
[model.stand-in]
model = "stand-in"
name = "stand-in"
base_url = {said(url)}
api_key = "stand-in"
context_window = 200000
"""
    (home / "config.toml").write_text(config, encoding="utf-8")
    logger = home / "log.py"
    logger.write_text(LOGGER, encoding="utf-8")
    handler = {"type": "command", "command": sys.executable, "args": ["-I", str(logger), str(log)]}
    hooks = {event: [{"matcher": "", "hooks": [handler]}] for event in EVENTS}
    (home / "hooks" / "log.json").write_text(json.dumps({"hooks": hooks}), encoding="utf-8")


class Stage:
    """The host with everything the scenarios share."""

    def __init__(self, place, programs, grok_folder):
        self.place = place
        self.cf4_path = programs / ("cf4" + EXE)
        self.script = script.Script()
        self.model = provider.Model(self.script)
        self.socket = place.root / "host.sock"
        self.home = place.root / "cf-home"
        self.log = place.root / "events.jsonl"
        self.log.touch()
        grok_home = place.home / ".grok"
        set_up_grok(grok_home, self.model.url, self.log)
        place.env.update(
            PATH=str(grok_folder) + os.pathsep + place.env["PATH"],
            CF4_SOCKET=str(self.socket),
            CONSENSFLOW4_HOME=str(self.home),
            CF4_SKIP_LOGIN_ENV="1",
            GROK_HOME=str(grok_home),
            GROK_MODELS_BASE_URL=self.model.url,
            XAI_API_KEY="stand-in",
            GROK_DISABLE_AUTOUPDATER="1",
        )
        self.host_log = open(place.root / "host.log", "w+", encoding="utf-8")
        self.host = place.start(programs / ("cf-host" + EXE), "--socket", self.socket, stdin=subprocess.DEVNULL,
                                stdout=self.host_log, stderr=self.host_log)
        wait(30, "the host to greet", lambda: json.loads(self.cf4("--version", "--json"))["host_version"], self.host)

    def cf4(self, *args):
        done = self.place.run(self.cf4_path, *args)
        if done.returncode:
            raise RuntimeError(f"cf4 {' '.join(args)}: {(done.stderr or done.stdout).strip()}")
        return done.stdout

    def wait(self, what, until, seconds=WAIT_SECONDS):
        return wait(seconds, what, until, self.host)

    def close(self):
        try:
            self.place.run(self.cf4_path, "host", "stop", timeout=5)
            self.host.wait(timeout=15)
        except subprocess.TimeoutExpired:
            pass
        finally:
            self.model.shutdown()
            self.model.server_close()
            self.host_log.close()


class Project:
    """One project of the stage's, and what is found out in it."""

    def __init__(self, stage, slug):
        self.stage = stage
        self.slug = slug
        self.dir = stage.place.work / slug
        self.dir.mkdir()
        self.found = []

    def cf4(self, *args):
        return self.stage.cf4("--project", self.slug, *args)

    def begin(self, rule):
        """Its Chief, launched with `rule`."""
        self.stage.cf4("rules", "create", self.slug)
        self.stage.cf4("rules", "--set", self.slug, "set", "all", rule)
        self.stage.cf4("project", "add", str(self.dir), "--name", self.slug, "--harness", "grok", "--rules", self.slug)
        self.rests("chief")

    def saves(self, rule, whose="all"):
        self.cf4("rules", "set", whose, rule)

    def check(self, what, passed, seen=""):
        self.found.append((f"{self.slug}: {what}", bool(passed), seen))

    # Terminals

    def member(self, name):
        members = json.loads(self.cf4("--json", "board"))["board"]["members"]
        return next(member for member in members if member["name"] == name)

    def pane(self, name):
        member = self.member(name)
        return member["paneId"] if member["running"] else None

    def rests(self, name):
        """Waits until `name`'s terminal has rested a while, with nothing asked of the model."""
        resting = None

        def rested():
            nonlocal resting
            pane = self.pane(name)
            said = pane and window.state(self.stage.socket, pane)
            now = (said, len(self.requests()))
            if said not in ("idle", "done"):
                resting = None
            elif resting is None or resting[0] != now:
                resting = (now, time.monotonic())
            return resting and time.monotonic() - resting[1] > REST_SECONDS

        self.stage.wait(f"{self.slug}'s {name} to rest", rested)

    def types(self, name, line, what, until):
        """Types `line` as the person does, and gives what `until` gives once that has begun. Grok
        takes keys that arrive with their Enter for a paste; and on Windows it was seen to lose an
        Enter that came as it loaded a session (2.0.31), which is then pressed again."""
        window.types(self.stage.socket, self.pane(name), line)
        time.sleep(0.5)
        for tries_left in (2, 1, 0):
            window.types(self.stage.socket, self.pane(name), "\r")
            try:
                return self.stage.wait(f"{self.slug}'s {name} {what}", until, seconds=10)
            except TimeoutError:
                if not tries_left:
                    raise
                print(f"{self.slug}: {name} did not take the Enter after {line!r}: pressed again")

    # What the model was sent, what Grok said and what the host wrote down

    def requests(self):
        return [asked for asked in list(self.stage.model.asked)
                if script.is_turn(asked) and str(self.dir) in script.whole(asked)]

    def turn(self, name, plan=(), careless=False):
        """One turn the person types, which calls the tools of `plan`: what the member's model was
        sent in it, request by request."""
        mark = word("MARK")
        if careless:
            self.stage.script.careless.add(mark)
        self.stage.script.plans[mark] = list(plan)
        before = len(self.requests())
        self.types(name, f"{mark} go on", "to ask its model", lambda: self.sent(mark, before))
        self.rests(name)
        return self.sent(mark, before)

    def sent(self, mark, before):
        """What the turn of `mark` sent the model, sub-agents apart, past the first `before` requests."""
        return [script.whole(asked) for asked in self.requests()[before:]
                if mark in script.whole(asked) and not script.is_sub_agents(asked)]

    def events(self, **of):
        """What Grok told the check's own hook in this project."""
        lines = self.stage.log.read_text(encoding="utf-8", errors="replace").splitlines()
        events = [json.loads(line) for line in lines if line.endswith("}")]
        return [event for event in events if os.path.basename(event.get("cwd", "")) == self.slug
                and all(event.get(key) == value for key, value in of.items())]

    def begins_anew(self, name):
        """`/new`: the name of the session it begins."""
        before = {event["session_id"] for event in self.events()}
        began = lambda: {event["session_id"] for event in self.events(hook_event_name="SessionStart")} - before
        new = self.types(name, "/new", "to begin a session", began)
        self.rests(name)
        return new.pop()

    def started_again(self, name, meanwhile=lambda: None):
        self.cf4("team", "stop", name)
        meanwhile()
        self.cf4("team", "start", name)
        self.rests(name)

    def held(self, name):
        """The conversation the host has `name` in, and what that is written down to hold."""
        # Closed, not only left: Windows removes no file that is open.
        with closing(sqlite3.connect(f"{(self.stage.home / 'board.sqlite3').as_uri()}?mode=ro", uri=True)) as board:
            return board.execute(
                "SELECT c.name, c.acked_role_rev, c.acked_rules_rev FROM conversations c "
                "JOIN members m ON m.id = c.member_id JOIN projects p ON p.id = m.project_id "
                "WHERE p.dir = ? AND m.name = ? ORDER BY c.task_id DESC", (str(self.dir), name)).fetchone()


def came(sent, at, text):
    """Whether `text` came with request `at` of a turn: it is in it once more than in the one before."""
    return 0 < at < len(sent) and sent[at].count(text) > sent[at - 1].count(text)


def counts(sent, *texts):
    return f"{len(sent)} requests; " + "; ".join(f"{text!r}: {[one.count(text) for one in sent]}" for text in texts)


ECHO = script.shell("echo go on")
# What the notice of waiting messages says, of one or of several (`cf4 session-role --mid-turn`).
NOTICE = "for you. End your turn at the next safe step"


def post_then_go_on(at, name, posted):
    """A step of a plan that posts `name` one more message while it is asked for. `posted` holds how
    many requests had been made by then."""
    def step():
        if not posted:
            before = len(at.requests())
            at.cf4("say", name, "One more thing.")
            posted.append(before)
        return ECHO
    return step


def live(at):
    fresh, wake, tool, plain, anew = (word(name) for name in ("FRESH", "WAKE", "TOOL", "PLAIN", "ANEW"))
    at.begin(fresh)
    sent = at.turn("chief")
    at.check("a fresh session has its role and rules, and is told nothing more",
             len(sent) == 1 and fresh in sent[0] and "**@chief**" in sent[0], counts(sent, fresh))

    at.saves(wake)
    mark = word("MARK")
    at.stage.script.plans[mark] = []
    before = len(at.requests())
    at.cf4("say", "chief", f"{mark} Hello.")
    at.stage.wait("the Chief to read its inbox", lambda: at.sent(mark, before))
    at.rests("chief")
    sent = at.sent(mark, before)
    at.check("the board's wake brings changed rules with the inbox",
             sent[0].count(wake) == 1 and sent[-1].count(wake) == 1, counts(sent, wake))

    at.saves(plain)
    was = at.held("chief")
    sent = at.turn("chief")
    at.check("a turn with no tool is given changed rules as it ends, marked as the board's",
             len(sent) == 2 and came(sent, 1, plain) and came(sent, 1, script.BOARDS_MARK), counts(sent, plain))
    now = at.held("chief")
    at.check("the host wrote down that they were given", now[0] == was[0] and now[2] != was[2], f"{was} {now}")
    sent = at.turn("chief")
    at.check("they are not given twice", len(sent) == 1, counts(sent, plain))

    at.saves(tool)
    sent = at.turn("chief", [ECHO])
    at.check("a tool call brings changed rules, as the hook's own words",
             len(sent) == 2 and came(sent, 1, tool) and not came(sent, 1, script.BOARDS_MARK), counts(sent, tool))

    at.types("chief", "/compact", "to compact its session", lambda: at.events(hook_event_name="PostCompact"))
    at.rests("chief")
    sent = at.turn("chief")
    at.check("after /compact it has its launch's rules, and is given the changed ones again",
             len(sent) == 2 and fresh in sent[0] and came(sent, 1, tool), counts(sent, fresh, tool))

    session = at.begins_anew("chief")
    sent = at.turn("chief")
    at.check("after /new it has its launch's rules, is told to read its role, and reads the changed rules",
             len(sent) == 3 and fresh in sent[0] and came(sent, 1, script.READ_ROLE) and came(sent, 2, tool),
             counts(sent, fresh, script.READ_ROLE, tool))
    at.check("the host has it in the session /new began", at.held("chief")[0] == session, at.held("chief"))
    at.saves(anew)
    sent = at.turn("chief")
    at.check("the hooks of a session begun by /new bring changed rules", len(sent) == 2 and came(sent, 1, anew),
             counts(sent, anew))

    sent = at.turn("chief", [post_then_go_on(at, "chief", []), ECHO])
    at.check("a message that comes in its turn is told at the next tool call, once",
             len(sent) >= 3 and NOTICE not in sent[0] and sent[1].count(NOTICE) == 1 and not came(sent, 2, NOTICE),
             counts(sent, NOTICE))


def again(at):
    first, changed, launched, left = (word(name) for name in ("FIRST", "CHANGED", "LAUNCHED", "LEFT"))
    at.begin(first)
    at.turn("chief")
    session = at.held("chief")[0]

    at.started_again("chief", lambda: at.saves(changed))
    sent = at.turn("chief")
    at.check("started again on its session, it is given the rules changed since",
             len(sent) == 2 and first in sent[0] and came(sent, 1, changed) and at.held("chief")[0] == session,
             counts(sent, first, changed))
    at.started_again("chief")
    sent = at.turn("chief")
    at.check("started again with nothing changed, it is told nothing", len(sent) == 1, counts(sent, changed))

    at.started_again("chief", lambda: at.saves(launched))
    new = at.begins_anew("chief")
    sent = at.turn("chief")
    at.check("/new after a restart has the rules of that launch, and is told to read its role",
             len(sent) == 3 and launched in sent[0] and came(sent, 1, script.READ_ROLE),
             counts(sent, launched, script.READ_ROLE))

    at.saves(left)
    was = at.held("chief")
    ended = lambda: {event["session_id"] for event in at.events(hook_event_name="Stop", reason="shutdown")}
    at.types("chief", "/quit", "to say that its sessions stop", lambda: {session, new} <= ended())
    at.stage.wait("its terminal to end", lambda: not at.pane("chief"))
    at.check("Stop with reason shutdown, said of the left session too, is not taken for a turn's end",
             was[0] == new and at.held("chief") == was, f"{was} {at.held('chief')}")
    at.cf4("team", "start", "chief")
    at.rests("chief")
    sent = at.turn("chief")
    at.check("the rules owed as it was left are given in the first turn after", len(sent) == 2 and came(sent, 1, left),
             counts(sent, left))


def long(at):
    at.begin(word("SHORT"))
    at.turn("chief")
    # Two blocks at the most a save takes, of what JSON writes at twice its length.
    for whose in ("all", "chief"):
        at.saves('"' * 2500, whose)
    was = at.held("chief")
    sent = at.turn("chief", careless=True)
    at.check("rules past 9,500 bytes are pointed to as a turn ends",
             len(sent) == 2 and came(sent, 1, "cf4 role") and not came(sent, 1, '"' * 2500), counts(sent, "cf4 role"))
    sent = at.turn("chief", [ECHO], careless=True)
    at.check("and by a tool call", came(sent, 1, "cf4 role") and not came(sent, 1, '"' * 2500), counts(sent, "cf4 role"))
    at.check("and are not written down as given", at.held("chief") == was, f"{was} {at.held('chief')}")
    at.turn("chief", [script.shell("cf4 role")])
    at.check("until its role is read", at.held("chief")[2] != was[2], f"{was} {at.held('chief')}")
    sent = at.turn("chief")
    at.check("and then no more", len(sent) == 1, counts(sent, "cf4 role"))

    rule, child = word("PARENT"), word("CHILD")
    for whose, text in (("chief", "Be brief."), ("all", rule)):
        at.saves(text, whose)
    at.stage.script.plans[child] = [script.shell("cf4 inbox"), ECHO]
    was = at.held("chief")
    before = len(at.requests())
    sent = at.turn("chief", [("Task", {"description": "a child", "prompt": f"{child} go on"})])
    asked = at.requests()[before:]
    childs = [script.whole(one) for one in asked if script.is_sub_agents(one)]
    at.check("a sub-agent that uses a tool is given no rules and no word of the board's",
             len(childs) == 3 and not any(text in one for one in childs
                                          for text in (rule, script.RULES_NOW, script.READ_ROLE)), counts(childs, rule))
    at.check("its shell is denied cf4, with the reason", came(childs, 1, script.GUARDED), counts(childs, script.GUARDED))
    of_child = [event for event in at.events(hook_event_name="PostToolUse") if event.get("subagentType")]
    ran = [event["tool_input"].get("command") for event in of_child]
    at.check("and runs any other command", ran == ["echo go on"] and not came(childs, 2, script.GUARDED), ran)
    now = at.held("chief")
    at.check("the host does not take its session for the Chief's",
             of_child and all(event["session_id"] != was[0] for event in of_child) and now[0] == was[0], f"{was} {now}")
    at.check("the Chief is given the rules", any(came(sent, n, rule) for n in range(len(sent))), counts(sent, rule))


def task(at):
    first, changed, mark = word("FIRST"), word("CHANGED"), word("MARK")
    at.begin(first)
    at.cf4("team", "add", "w1", "--role", "worker", "--harness", "grok")
    posted = []
    at.stage.script.plans[mark] = [post_then_go_on(at, "w1", posted)]
    at.cf4("task", "new", "Check the hooks", "--brief", f"{mark} Nothing to change.", "--to", "w1")
    at.stage.wait("the worker to be told that a message waits",
                  lambda: posted and any(NOTICE in text for text in at.sent(mark, posted[0])))
    early = [asked for asked in at.requests()[:posted[0]] if NOTICE in script.whole(asked)]
    its_own = [script.whole(asked) for asked in at.requests() if "**@w1**" in script.whole(asked)]
    at.check("a worker has its role and rules, and is told in its turn of a message that waits",
             its_own and first in its_own[0] and not early, counts(its_own, first, NOTICE))
    at.rests("w1")

    at.saves(changed)
    sent = at.turn("w1", [ECHO])
    at.check("a task keeps the rules it began with", len(sent) == 2 and changed not in sent[-1], counts(sent, changed))
    session = at.begins_anew("w1")
    sent = at.turn("w1", [ECHO])
    at.check("after /new in a task a tool call tells it to read its role, and it reads the rules it began with",
             first in sent[0] and came(sent, 1, script.READ_ROLE) and came(sent, 2, first) and changed not in sent[-1],
             counts(sent, first, script.READ_ROLE, changed))
    at.check("the host has the task in the session /new began", at.held("w1")[0] == session, at.held("w1"))

    # `CreatePlan` is offered only once `SwitchMode` has entered the plan mode.
    to_plan = ("SwitchMode", {"target_mode_id": "plan", "explanation": "to plan"})
    for name, may in (("w1", False), ("chief", True)):
        before = len(at.requests())
        at.turn(name, [to_plan, ECHO])
        offered = [script.tools(asked) & {"SwitchMode", "CreatePlan"} for asked in at.requests()[before:]]
        at.check(f"{name} {'may' if may else 'cannot'} enter the plan mode and make a plan",
                 len(offered) == 3 and offered[-1] == ({"SwitchMode", "CreatePlan"} if may else set())
                 and (may or not any(offered)), offered)


# As Grok's own provider was seen to say them, or as the board's other harnesses' do.
REFUSALS = {
    "chief": "Example is not included in your weekly usage: Buy credits or switch to a Grok model to continue.",
    "c1": "You've hit your usage limit.",
}


def refused(at):
    marks = {name: word("REFUSED") for name in REFUSALS}
    at.begin(marks["chief"])
    at.saves("Be brief.", "all")
    for name, whose in (("chief", "chief"), ("c1", "counsel")):
        at.saves(marks[name], whose)
    at.cf4("team", "add", "c1", "--role", "counsel", "--harness", "grok")
    at.rests("c1")
    for name, words in REFUSALS.items():
        at.stage.script.refused[marks[name]] = provider.Refusal(words)
        at.cf4("say", name, "Hello.")
    for name in REFUSALS:
        try:
            at.stage.wait("the limit to be seen", lambda: at.member(name).get("limit"), seconds=15)
        except TimeoutError:
            pass

    def stands(name):
        pane = at.pane(name)
        return pane, pane and window.state(at.stage.socket, pane)

    stood, asked = {name: stands(name) for name in REFUSALS}, len(at.requests())
    for name in REFUSALS:
        at.cf4("say", name, "Another message.")
    time.sleep(MESSAGE_SECONDS)
    for name, words in REFUSALS.items():
        member, now = at.member(name), stands(name)
        at.check(f"{words!r} is known for a refusal, and nothing is typed there for another message",
                 member.get("limit") and now == stood[name] and len(at.requests()) == asked,
                 f"held: {member['held']}; {stood[name]}, then {now}; {asked} requests, then {len(at.requests())}")


SCENARIOS = {scenario.__name__: scenario for scenario in (live, again, long, task, refused)}


def played(stage, name):
    at = Project(stage, name)
    try:
        SCENARIOS[name](at)
    except (TimeoutError, RuntimeError, IndexError, subprocess.TimeoutExpired) as why:
        at.check(f"ended early: {why!r}", False)
        for member in ("chief", "w1") if name == "task" else ("chief",):
            screen = stage.place.run(stage.cf4_path, "--project", name, "screen", member)
            print(f"--- {name}, the screen of {member}:\n{screen.stdout or screen.stderr}", file=sys.stderr)
    return at.found


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--bin", type=Path, help="a folder with cf-host and cf4 already built")
    parser.add_argument("--only", choices=SCENARIOS, action="append", help="this scenario alone; may be given again")
    parser.add_argument("--keep", action="store_true", help="leave the scratch folder, and name it")
    args = parser.parse_args()
    grok = shutil.which("grok")
    if not grok:
        parser.error("grok is not on the PATH")
    source = args.bin.resolve() if args.bin else built()
    # A console of Windows may not have the characters a terminal's screen is drawn with.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="replace")

    with box.Box(keep=args.keep) as place:
        if args.keep:
            print(f"scratch folder, kept: {place.root}")
        programs = place.root / "ConsensFlow 4"
        copy_programs(source, programs)
        # The program itself is in `~/.grok`, which the box may not read.
        own = place.root / "grok"
        own.mkdir()
        shutil.copy2(os.path.realpath(grok), own / ("grok" + EXE))
        print(f"{place.run(own / ('grok' + EXE), '--version').stdout.strip()} on {sys.platform}")
        stage = Stage(place, programs, own)
        try:
            names = args.only or list(SCENARIOS)
            with ThreadPoolExecutor(len(names)) as at_once:
                found = [one for each in at_once.map(lambda name: played(stage, name), names) for one in each]
        finally:
            stage.close()
        print(f"{len(stage.model.asked)} requests of the stand-in model")
        for name, passed, seen in found:
            print(f"{'PASS' if passed else 'FAIL'}  {name}{'' if passed else f' ({seen})'}")
    return 0 if found and all(passed for _, passed, _ in found) else 1


if __name__ == "__main__":
    sys.exit(main())
