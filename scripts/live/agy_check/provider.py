"""A stand-in for the Gemini API on this machine, for agy: no model, no key, no quota.

`Model(answer)` serves it on a port of its own. What each call of the model was sent is kept in
`asked`, so that one can see what a model would have been told; `answer(request)` says what to
answer with: the tool call `(name, args)`, or none for a closing word.

Adapted from Cadenza's `probe/provider.py` (MIT, Copyright (c) 2026 Gabriel Voicu).
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def reply(call, number):
    """The model's answer in Gemini's form: a tool call, or a closing word."""
    part = (
        {"functionCall": {"name": call[0], "args": call[1], "id": f"call_{number}"}}
        if call
        else {"text": "Done."}
    )
    return {
        "candidates": [{"index": 0, "content": {"role": "model", "parts": [part]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15},
        "modelVersion": "stand-in",
        "responseId": f"response_{number}",
    }


class Model(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, answer):
        super().__init__(("127.0.0.1", 0), _Request)
        self.answer = answer
        self.asked = []
        self.url = f"http://127.0.0.1:{self.server_address[1]}"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        """An agent that stops in the middle of an answer is no error here."""


class _Request(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        self._send(json.dumps({"models": []}))

    def do_POST(self):
        path = self.path.split("?")[0]
        body = self._body()
        streamed = path.endswith(":streamGenerateContent")
        if not (streamed or path.endswith(":generateContent")):
            return self._send(json.dumps({"totalTokens": 10}))
        asked = json.loads(body)
        self.server.asked.append(asked)
        answer = json.dumps(reply(self.server.answer(asked), len(self.server.asked)))
        if streamed:
            return self._send(f"data: {answer}\n\n", "text/event-stream")
        self._send(answer)

    def _body(self):
        if self.headers.get("transfer-encoding") != "chunked":
            return self.rfile.read(int(self.headers.get("content-length") or 0))
        whole = b""
        while size := int(self.rfile.readline().strip() or b"0", 16):
            whole += self.rfile.read(size)
            self.rfile.readline()
        self.rfile.readline()
        return whole

    def _send(self, body, kind="application/json"):
        body = body.encode()
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
