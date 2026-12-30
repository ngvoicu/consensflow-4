"""The person's window, as far as a check needs it: it types into a member's terminal and reads
that terminal's status, over the host's own socket (`cf_host::server::WireFrame`)."""

import base64
import errno
import json
import os
import socket
import time


def pipe_name(path):
    """The named pipe a socket's path stands for on Windows (`cf_host::wire::pipe_name`)."""
    value = 0xCBF2_9CE4_8422_2325
    for byte in str(path).replace("/", "\\").lower().encode():
        value = ((value ^ byte) * 0x0000_0100_0000_01B3) % 2**64
    return rf"\\.\pipe\consensflow4-{value:016x}"


def _opened(path):
    if os.name == "nt":
        # A pipe whose every end is taken at the moment is no failure: Python says EINVAL of it.
        for _ in range(50):
            try:
                return open(pipe_name(path), "r+b", buffering=0)
            except OSError as why:
                if why.errno != errno.EINVAL:
                    raise
                time.sleep(0.1)
        return open(pipe_name(path), "r+b", buffering=0)
    line = socket.socket(socket.AF_UNIX)
    line.settimeout(10)
    line.connect(str(path))
    return line.makefile("rwb", buffering=0)


def _answer(line, number, request):
    line.write(json.dumps({"frame": "request", "id": number, **request}).encode() + b"\n")
    held = b""
    while True:
        piece = line.readline()
        if not piece:
            raise RuntimeError("the host closed the line")
        held += piece
        if not held.endswith(b"\n"):
            continue
        frame, held = json.loads(held), b""
        if frame.get("id") != number:
            continue
        if frame["kind"] == "error":
            raise RuntimeError(frame["message"])
        return frame


def ask(path, **request):
    """One request of the host at `path`, on a line of its own, whatever protocol it speaks: the
    host is the one built beside this check."""
    hello = {"op": "hello", "protocol_version": 1000, "min_protocol": 1, "client_name": "check"}
    try:
        with _opened(path) as line:
            _answer(line, 1, hello)
            return _answer(line, 2, request)
    except OSError as why:
        raise RuntimeError(f"the host's line: {why}") from why


def types(path, pane, keys):
    ask(path, op="paneInput", pane_id=pane, data_base64=base64.b64encode(keys.encode()).decode())


def state(path, pane):
    """What the program in `pane` last said it is, or none where the terminal is gone."""
    for shown in ask(path, op="paneList")["panes"]:
        if shown["paneId"] == pane and shown["alive"]:
            return (shown["rootStatus"] or {}).get("state")
    return None
