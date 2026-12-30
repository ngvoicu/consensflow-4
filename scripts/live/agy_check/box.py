"""A place of its own for the throwaway host and its harness: a new home, none of the person's board or
model variables and, on macOS, nothing written under their home, nothing of their agents' read,
and no network but this machine: the system's sandbox holds them to it. Elsewhere only the
environment does: on Windows the folders a program is told of are the box's own.

Adapted from Cadenza's `probe/box.py` (MIT, Copyright (c) 2026 Gabriel Voicu).
"""

import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# The person's folders that the box may not read, under their home.
PRIVATE = [
    ".agents", ".antigravity-ide", ".claude", ".claude.json", ".codex", ".config", ".gemini", ".grok",
    ".kimi", ".kimi-code", ".qwen", ".vibe", "Library/Application Support", "Library/Keychains",
]

# What says who the person is to a board or a model: never passed on.
PERSONAL = ("CF4_", "CONSENSFLOW", "GEMINI_", "GOOGLE_", "AGY_", "ANTIGRAVITY_", "GROK_", "XAI_")


def rules(home, root=None):
    """The macOS sandbox's profile for a box, the person's home being `home`."""
    private = " ".join(f'(subpath "{home / folder}")' for folder in PRIVATE)
    allow_root = f'\n(allow file-write* (subpath "{root}"))' if root else ""
    return f"""(version 1)
(allow default)
(deny network-outbound (remote ip "*:*"))
(allow network-outbound (remote ip "localhost:*") (remote unix-socket))
(deny file-write* (subpath "{home}")){allow_root}
(deny file-read* {private})
(deny mach-lookup (global-name "com.apple.SecurityServer") (global-name "com.apple.securityd.xpc")
  (global-name "com.apple.securityd") (global-name "com.apple.coreservices.launchservicesd") (global-name "com.apple.lsd.open"))
(deny process-exec (literal "/usr/bin/open") (literal "/usr/bin/osascript"))
; The host asks `ps` whose a caller is. It is set-uid, which a sandbox does not run.
(allow process-exec (literal "/bin/ps") (with no-sandbox))
"""


def environment(home, temp, paths, windows, inherited):
    """What a program in the box is started with: `paths` first on its PATH."""
    if windows:
        env = {name: value for name, value in inherited.items() if not name.upper().startswith(PERSONAL)}
        env.update(
            USERPROFILE=str(home),
            HOME=str(home),
            APPDATA=str(home / "AppData" / "Roaming"),
            LOCALAPPDATA=str(home / "AppData" / "Local"),
            TEMP=str(temp),
            TMP=str(temp),
        )
        search = [*paths, inherited.get("PATH", "")]
    else:
        env = {"HOME": str(home), "TMPDIR": str(temp), "LANG": "en_US.UTF-8", "USER": "probe",
               "TERM": "xterm-256color"}
        search = [*paths, "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"]
    env["PATH"] = os.pathsep.join(map(str, search))
    env["AGY_CLI_DISABLE_AUTO_UPDATE"] = "1"
    return env


class Box:
    """`home` and `work` (the project) are new. What is started in it is stopped with it."""

    def __init__(self, *paths, keep=False):
        self.keep = keep
        self.windows = os.name == "nt"
        self.root = Path(tempfile.mkdtemp(prefix="cf4-agy-")).resolve()
        self.home, self.work, temp = self.root / "home", self.root / "work", self.root / "tmp"
        for folder in (self.home / "AppData" / "Roaming", self.home / "AppData" / "Local", self.work, temp):
            folder.mkdir(parents=True)
        self.env = environment(self.home, temp, paths, self.windows, os.environ)
        self.started = []

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def command(self, *argv):
        held = ["/usr/bin/sandbox-exec", "-p", rules(Path.home(), self.root)] if sys.platform == "darwin" else []
        return [*held, *map(str, argv)]

    def start(self, *argv, **options):
        process = subprocess.Popen(self.command(*argv), cwd=self.work, env=self.env, **options)
        self.started.append(process)
        return process

    def run(self, *argv, timeout=30):
        return subprocess.run(self.command(*argv), cwd=self.work, env=self.env, capture_output=True,
                              encoding="utf-8", errors="replace", timeout=timeout)

    def close(self):
        """Stops what was started, and whatever of the box still runs, and removes its folders."""
        for process in self.started:
            if process.poll() is None:
                if self.windows:
                    subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
                process.kill()
                process.wait()
        if not self.windows:
            left = subprocess.run(["pgrep", "-f", str(self.root)], capture_output=True, text=True).stdout
            for pid in map(int, left.split()):
                try:
                    os.kill(pid, signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
        if self.keep:
            return
        # Windows removes a path of more than 260 characters, as Grok makes them, by this form alone.
        folder = rf"\\?\{self.root}" if self.windows else self.root
        # A program that is ending may still write as its folder is removed.
        for _ in range(10):
            shutil.rmtree(folder, ignore_errors=True)
            if not self.root.exists():
                return
            time.sleep(0.3)
