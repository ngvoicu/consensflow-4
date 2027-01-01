#!/usr/bin/env python3
"""A free check of what ConsensFlow tells a member's agy: no login, no quota, and no network but
this machine.

    python3 scripts/live/check-agy-hooks.py [--mode terminal|print] [--bin <folder>] [--keep]

A throwaway host, built from this repository, starts a Chief and a worker on the installed agy,
with agy's model at a stand-in on this machine, and what the stand-in was sent is read:
  - each member's role instructions (the launch's always-on rule);
  - the team news of the turn that starts in the Chief's terminal (`cf4 session-role --turn`);
  - the notice that a message waits, inside the Chief's turn and the worker's (`cf4 session-role
    --mid-turn`);
  - in terminal mode, the message itself in the next turn, while a background command from
    the first turn still runs (`cf4 session-role --stop`). The command must also finish.

`--mode terminal` (the default) is how ConsensFlow runs agy: in a terminal of the host's. `--mode
print` (macOS) has each launch run `agy -p` instead, through a stand-in `agy` on the host's PATH.

On macOS all runs under the system's sandbox with a home of its own; on Windows in folders of its
own. agy's self-update is off. The host and `cf4` run from a folder with a space in its name,
which the hooks' commands must quote. `--keep` leaves the scratch folder and names it.
"""

import argparse
import json
import os
import secrets
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

from agy_check import box, provider, verdict
from agy_check.programs import EXE, built, copy_programs, wait

WAIT_SECONDS = 90


def set_up_agy(home):
    """A home where agy asks nothing at its start and takes its models from the Gemini API."""
    folder = home / ".gemini" / "antigravity-cli"
    (folder / "cache").mkdir(parents=True)
    (folder / "settings.json").write_text('{"modelProvider":"gemini"}', encoding="utf-8")
    done = '{"consumerOnboardingComplete":true,"onboardingComplete":true}'
    (folder / "cache" / "onboarding.json").write_text(done, encoding="utf-8")


def print_mode_agy(folder, agy):
    """An `agy` for the host's PATH that runs the launch's own command line in print mode."""
    folder.mkdir()
    shim = folder / "agy"
    shim.write_text(f'#!/bin/sh\nexec {shlex.quote(agy)} "$@" --no-server -p "Go on."\n', encoding="utf-8")
    shim.chmod(0o755)


def run_command(line, wait_ms=10000):
    return "run_command", {"CommandLine": line, "WaitMsBeforeAsync": wait_ms, "toolSummary": "check"}


class Member:
    """What the stand-in has a member do in its turn: read its inbox, then run one more command,
    with a message posted to it while that is asked for. With `work`, a folder, leave that command
    running and read the message when the board sends the next inbox line."""

    def __init__(self, name, mark, post, work=None):
        self.name = name
        self.mark = mark
        self.post = post
        self.note = f"One more thing. {secrets.token_hex(8)}"
        self.posted_at = None
        self.tried = False
        self.work = work
        self.read_while_running = False

    def __call__(self, asked):
        if not asked.get("tools") or self.mark not in json.dumps(asked):
            return None
        contents = asked.get("contents", [])
        results = [part["functionResponse"] for message in contents
                   for part in message.get("parts", []) if "functionResponse" in part]
        if not results:
            return run_command("cf4 inbox")
        if len(results) == 1 and not self.tried:
            self.tried = True
            self.posted_at = self.post(self.name, self.note)
            if self.work:
                pause = "Start-Sleep -Seconds 15" if os.name == "nt" else "sleep 15"
                return run_command(f"echo start > started; {pause}; echo end > finished", wait_ms=200)
            return run_command("echo go on")
        if self.work and self.posted_at is not None:
            # End the first turn in words. Only a fresh inbox line should start another read.
            if len(results) == 2 and "Read your board inbox with" in json.dumps(contents[-1]):
                return run_command("cf4 inbox")
            if self.note in json.dumps(results[-1]) and (self.work / "started").exists() and not self.finished():
                self.read_while_running = True
        return None

    def finished(self):
        return (self.work / "finished").exists()


def check(place, programs, mode):
    """Runs the team on the box `place` and gives the checks by name."""
    cf4_path = programs / ("cf4" + EXE)

    def cf4(*args):
        done = place.run(cf4_path, *args)
        if done.returncode:
            raise RuntimeError(f"cf4 {' '.join(args)}: {(done.stderr or done.stdout).strip()}")
        return done.stdout

    def post(name, note):
        try:
            cf4("say", name, note)
        except RuntimeError as why:
            print(why, file=sys.stderr)
            return None
        return len(model.asked)

    chief_mark, worker_mark = (f"{role}-RULE-{secrets.token_hex(4)}" for role in ("CHIEF", "WORKER"))
    chief = Member("chief", chief_mark, post)
    worker = Member("w1", worker_mark, post, place.work if mode == "terminal" else None)
    model = provider.Model(lambda asked: chief(asked) or worker(asked))
    # A path on every system: the host keeps a lock file beside it, and on Windows it and `cf4`
    # each make the named pipe's name of it (`cf_host::wire::pipe_name`).
    socket = place.root / "host.sock"
    place.env.update(
        CF4_SOCKET=str(socket),
        CONSENSFLOW4_HOME=str(place.root / "cf-home"),
        CF4_SKIP_LOGIN_ENV="1",
        GEMINI_API_KEY="stand-in",
        GOOGLE_GEMINI_BASE_URL=model.url,
    )
    host_log = place.root / "host.log"
    with open(host_log, "w", encoding="utf-8") as log:
        host = place.start(programs / ("cf-host" + EXE), "--socket", socket, stdin=subprocess.DEVNULL, stdout=log,
                           stderr=log)
    try:
        wait(30, "the host to greet", lambda: json.loads(cf4("--version", "--json"))["host_version"], host)
        cf4("rules", "create", "check")
        cf4("rules", "--set", "check", "set", "chief", chief_mark)
        cf4("rules", "--set", "check", "set", "worker", worker_mark)
        cf4("project", "add", "--harness", "agy", "--rules", "check")
        cf4("team", "add", "w1", "--role", "worker", "--harness", "agy")
        cf4("say", "chief", "Hello.")
        cf4("task", "new", "Check the hooks", "--brief", "Nothing to change.", "--to", "w1")

        def found():
            posted = {chief_mark: chief.posted_at, worker_mark: worker.posted_at}
            results = verdict.reached(list(model.asked), posted)
            if mode == "terminal":
                results["--stop inbox read during background command"] = worker.read_while_running
                results["background command finished"] = worker.finished()
            return results

        try:
            wait(WAIT_SECONDS, "the hooks and command", lambda: all(found().values()), host)
        except TimeoutError as why:
            print(why, file=sys.stderr)
            for terminal in (["chief"], ["w1", "T-1"]):
                try:
                    screen = place.run(cf4_path, "screen", *terminal, timeout=5)
                    shown = screen.stdout or screen.stderr
                except subprocess.TimeoutExpired:
                    shown = "(timed out reading terminal screen)"
                print(f"--- the screen of {' '.join(terminal)}:\n{shown}", file=sys.stderr)
            print(f"--- the host's log:\n{host_log.read_text(encoding='utf-8')[-3000:]}", file=sys.stderr)
        print(f"{len(model.asked)} requests of the stand-in model ({mode} mode)")
        return found()
    finally:
        try:
            try:
                place.run(cf4_path, "host", "stop", timeout=5)
            except subprocess.TimeoutExpired:
                pass
            try:
                host.wait(timeout=15)
            except subprocess.TimeoutExpired:
                pass
        finally:
            model.shutdown()
            model.server_close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--mode", choices=("terminal", "print"), default="terminal")
    parser.add_argument("--bin", type=Path, help="a folder with cf-host and cf4 already built")
    parser.add_argument("--keep", action="store_true", help="leave the scratch folder, and name it")
    args = parser.parse_args()
    if args.mode == "print" and os.name == "nt":
        parser.error("--mode print runs a shell stand-in for agy: macOS only")
    agy = shutil.which("agy")
    if not agy:
        parser.error("agy is not on the PATH")
    agy = os.path.abspath(agy)
    source = args.bin.resolve() if args.bin else built()
    # A console of Windows may not have the characters a terminal's screen is drawn with.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="replace")

    with box.Box(os.path.dirname(agy), keep=args.keep) as place:
        if args.keep:
            print(f"scratch folder, kept: {place.root}")
        programs = place.root / "ConsensFlow 4"
        copy_programs(source, programs)
        set_up_agy(place.home)
        if args.mode == "print":
            print_mode_agy(place.root / "print", agy)
            place.env["PATH"] = str(place.root / "print") + os.pathsep + place.env["PATH"]
        print(f"agy {place.run(agy, '--version').stdout.strip()} on {sys.platform}")
        results = check(place, programs, args.mode)
        for name, passed in results.items():
            print(f"{'PASS' if passed else 'FAIL'}  {name}")
    return 0 if all(results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
