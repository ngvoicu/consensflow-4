"""A stand-in for a model on this machine, for Grok Build: no model, no key, no quota.

`Model(answer)` serves the OpenAI chat completions form on a port of its own. What each call was
sent is kept in `asked`; `answer(request)` says what to answer with: the tool call `(name, args)`,
a `Refusal`, or none for a closing word.
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Refusal(str):
    """A provider's words, as it refuses a turn (429)."""


def reply(call, number):
    """The model's answer, as one message: a tool call, or a closing word."""
    if not call:
        return {"role": "assistant", "content": "Done."}, "stop"
    function = {"name": call[0], "arguments": json.dumps(call[1])}
    called = [{"index": 0, "id": f"call_{number}", "type": "function", "function": function}]
    return {"role": "assistant", "content": None, "tool_calls": called}, "tool_calls"


class Model(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, answer):
        super().__init__(("127.0.0.1", 0), _Request)
        self.answer = answer
        self.asked = []
        self.url = f"http://127.0.0.1:{self.server_address[1]}/v1"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        """An agent that stops in the middle of an answer is no error here."""


class _Request(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        self._send(json.dumps({"object": "list", "data": [{"id": "stand-in", "object": "model"}]}))

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        self.server.asked.append(asked)
        number = len(self.server.asked)
        answer = self.server.answer(asked)
        if isinstance(answer, Refusal):
            return self._send(json.dumps({"error": {"message": answer}}), status=429)
        message, reason = reply(answer, number)
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        base = {"id": f"response_{number}", "created": 1, "model": "stand-in"}
        if not asked.get("stream"):
            choice = {"index": 0, "message": message, "finish_reason": reason}
            return self._send(json.dumps({**base, "object": "chat.completion", "choices": [choice], "usage": usage}))
        chunks = [
            {"choices": [{"index": 0, "delta": message, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]},
            {"choices": [], "usage": usage},
        ]
        events = [json.dumps({**base, "object": "chat.completion.chunk", **chunk}) for chunk in chunks]
        self._send("".join(f"data: {event}\n\n" for event in [*events, "[DONE]"]), "text/event-stream")

    def _send(self, body, kind="application/json", status=200):
        body = body.encode()
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
