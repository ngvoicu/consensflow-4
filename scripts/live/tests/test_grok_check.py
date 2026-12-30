"""Offline checks of scripts/live/check-grok-hooks.py's helpers: no host, no Grok Build.

    python3 -m unittest scripts/live/tests/test_grok_check.py
"""

import json
import sys
import unittest
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from grok_check import provider, script, window  # noqa: E402

TOOLS = [{}] * (script.TURN_TOOLS + 1)


def person(text):
    return {"role": "user", "content": text}


def called(line):
    return {"role": "assistant", "tool_calls": [{"function": {"arguments": json.dumps({"command": line})}}]}


def told(text):
    return {"role": "tool", "content": text}


def turn(*messages):
    return {"tools": TOOLS, "messages": list(messages)}


class StandIn(unittest.TestCase):
    def asks(self, answer, **asked):
        model = provider.Model(lambda _: answer)
        self.addCleanup(model.server_close)
        self.addCleanup(model.shutdown)
        with urlopen(Request(f"{model.url}/chat/completions", json.dumps(asked).encode()), timeout=10) as reply:
            return reply.read().decode()

    def test_a_streamed_answer_is_events_with_the_tool_call(self):
        events = [event.removeprefix("data: ") for event in self.asks(script.shell("cf4 inbox"), stream=True).split("\n\n")]
        self.assertEqual(events[-2:], ["[DONE]", ""])
        call = json.loads(events[0])["choices"][0]["delta"]["tool_calls"][0]["function"]
        self.assertEqual((call["name"], json.loads(call["arguments"])), ("Shell", {"command": "cf4 inbox"}))

    def test_an_answer_with_no_call_is_a_closing_word(self):
        choice = json.loads(self.asks(None))["choices"][0]
        self.assertEqual((choice["message"]["content"], choice["finish_reason"]), ("Done.", "stop"))

    def test_a_refusal_is_a_429_with_its_words(self):
        with self.assertRaises(HTTPError) as refused:
            self.asks(provider.Refusal("no more"), stream=True)
        with refused.exception as answer:
            self.assertEqual((answer.code, json.load(answer)), (429, {"error": {"message": "no more"}}))


class Scripted(unittest.TestCase):
    def setUp(self):
        self.script = script.Script()
        self.script.plans["MARK-1"] = [script.shell("one"), lambda: script.shell("two")]

    def test_a_turn_calls_its_plan_and_then_ends(self):
        asked = [person("MARK-1 go on")]
        for line in ("one", "two"):
            self.assertEqual(self.script(turn(*asked)), script.shell(line))
            asked += [called(line), told("done")]
        self.assertIsNone(self.script(turn(*asked)))

    def test_the_boards_line_is_answered_by_the_inbox_and_then_the_plan_it_brings(self):
        asked = [person(script.INBOX_LINES[0])]
        self.assertEqual(self.script(turn(*asked)), script.shell("cf4 inbox"))
        asked += [called("cf4 inbox"), told("MARK-1 Hello.")]
        self.assertEqual(self.script(turn(*asked)), script.shell("one"))

    def test_a_role_that_is_pointed_to_is_read_once_unless_the_turn_is_careless(self):
        asked = [person("MARK-1 go on"), called("one"), told(""), called("two"), told(script.READ_ROLE + "cf4 role")]
        self.assertEqual(self.script(turn(*asked)), script.shell("cf4 role"))
        self.assertIsNone(self.script(turn(*asked, called("cf4 role"), told("the role"))))
        self.script.careless.add("MARK-1")
        self.assertIsNone(self.script(turn(*asked)))

    def test_the_tools_a_turn_is_offered_are_named(self):
        self.assertEqual(script.tools({"tools": [{"function": {"name": "Shell"}}]}), {"Shell"})

    def test_only_a_turn_of_the_member_with_the_rule_is_refused(self):
        self.script.refused["RULE-1"] = provider.Refusal("no more")
        self.assertEqual(self.script(turn(person("RULE-1"))), "no more")
        self.assertIsNone(self.script(turn(person("RULE-2"))))
        self.assertIsNone(self.script({"messages": [person("RULE-1")]}), "a title is no turn")


class Window(unittest.TestCase):
    def test_a_pipe_is_named_by_the_host_folder_as_the_host_names_it(self):
        self.assertEqual(window.pipe_name(r"C:\Users\A\host.sock"), window.pipe_name("c:/users/a/HOST.sock"))
        self.assertTrue(window.pipe_name(r"C:\a").startswith("\\\\.\\pipe\\consensflow4-"))


if __name__ == "__main__":
    unittest.main()
