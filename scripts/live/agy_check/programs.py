"""The board's own programs in a check: built, put in the box, waited for."""

import os
import shutil
import subprocess
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
EXE = ".exe" if os.name == "nt" else ""
# What a terminal of Windows needs beside the host to carry a harness's status (`cf_panes::conpty`).
CONPTY = ("conpty.dll", "OpenConsole.exe")


def built():
    subprocess.run(["cargo", "build", "-q", "-p", "cf-host", "-p", "cf4"], cwd=REPO, check=True)
    return Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target")) / "debug"


def copy_programs(source, target):
    target.mkdir()
    for name in ("cf-host" + EXE, "cf4" + EXE, *CONPTY):
        if name in CONPTY and not (source / name).is_file():
            continue
        shutil.copy2(source / name, target / name)


def wait(seconds, what, until, host):
    """What `until` gives, once it gives something. It may fail with a `RuntimeError` meanwhile."""
    end = time.monotonic() + seconds
    while True:
        try:
            if given := until():
                return given
        except RuntimeError:
            pass
        if host.poll() is not None:
            raise TimeoutError(f"the host ended while waiting for {what}")
        if time.monotonic() > end:
            raise TimeoutError(f"gave up after {seconds} s waiting for {what}")
        time.sleep(0.2)
