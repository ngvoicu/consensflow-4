"""A scratch MCP server over stdio, for probing whether a harness loads a server it was given.

One tool, probe_word, which answers with the word in PROBE_WORD. Each request is logged, by
method only, to PROBE_LOG, so a run shows whether the harness started the server at all.
"""
import json
import os
import sys

WORD = os.environ.get("PROBE_WORD", "unset")
LOG = os.environ.get("PROBE_LOG")


def log(line):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as out:
            out.write(line + "\n")


def reply(id_, result):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": id_, "result": result}) + "\n")
    sys.stdout.flush()


log("started")
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        msg = json.loads(raw)
    except ValueError:
        continue
    method = msg.get("method", "")
    log("asked " + method)
    if "id" not in msg:
        continue
    if method == "initialize":
        asked = (msg.get("params") or {}).get("protocolVersion", "2025-03-26")
        reply(msg["id"], {"protocolVersion": asked, "capabilities": {"tools": {}},
                          "serverInfo": {"name": "probe", "version": "1"}})
    elif method == "tools/list":
        reply(msg["id"], {"tools": [{"name": "probe_word",
                                     "description": "Gives the probe's word. Call it when asked for the probe's word.",
                                     "inputSchema": {"type": "object", "properties": {}}}]})
    elif method == "tools/call":
        reply(msg["id"], {"content": [{"type": "text", "text": "The probe's word is " + WORD + "."}]})
    else:
        reply(msg["id"], {})
