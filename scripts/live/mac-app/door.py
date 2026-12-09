#!/usr/bin/env python3
"""Runs a piece of script in the page of a ConsensFlow 4 window built with the `test-door`
feature and started with CF4_TEST_DOOR=<socket> (apps/desktop/src/test_door.rs), and prints
what it said back. For tests only: no build the person runs has the door.

    scripts/live/mac-app/door.py <socket> '<script body: its value is returned>'
"""
import json, socket, sys

def run(path: str, js: str) -> dict:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.connect(path)
        s.sendall((json.dumps({"js": js}) + "\n").encode())
        data = b""
        while not data.endswith(b"\n"):
            chunk = s.recv(65536)
            if not chunk:
                break
            data += chunk
    return json.loads(data or b'{"ok": false, "value": "no answer"}')

if __name__ == "__main__":
    said = run(sys.argv[1], sys.argv[2])
    print(said["value"] if said.get("ok") else "FAILED: " + said.get("value", ""))
    sys.exit(0 if said.get("ok") else 1)
