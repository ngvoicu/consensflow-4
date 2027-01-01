"""Offline checks of scripts/live/check-agy-hooks.py and its helpers: no host, no agy.

    python3 -m unittest scripts/live/tests/test_agy_check.py
"""

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from urllib.request import Request, urlopen

LIVE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LIVE))

from agy_check import box, provider, verdict  # noqa: E402

spec = importlib.util.spec_from_file_location("check_agy_hooks", LIVE / "check-agy-hooks.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

CALL = ("run_command", {"CommandLine": "cf4 inbox"})


class StandIn(unittest.TestCase):
    def setUp(self):
        self.model = provider.Model(lambda asked: CALL if asked.get("tools") else None)
        self.addCleanup(self.model.server_close)
        self.addCleanup(self.model.shutdown)

    def post(self, method, body):
        url = f"{self.model.url}/v1beta/models/any:{method}"
        with urlopen(Request(url, data=body, headers={"content-type": "application/json"}), timeout=10) as answer:
            return answer.headers["content-type"], answer.read().decode()

    def part(self, answer):
        return answer["candidates"][0]["content"]["parts"][0]

    def test_a_streamed_call_is_answered_in_events_with_the_tool_call(self):
        kind, text = self.post("streamGenerateContent?alt=sse", b'{"tools": [{}]}')
        self.assertEqual(kind, "text/event-stream")
        self.assertTrue(text.startswith("data: ") and text.endswith("\n\n"), text)
        call = self.part(json.loads(text[len("data: "):]))["functionCall"]
        self.assertEqual((call["name"], call["args"]), CALL)

    def test_a_call_not_streamed_is_answered_in_words_where_no_tool_is_wanted(self):
        kind, text = self.post("generateContent", b'{"contents": []}')
        self.assertEqual(kind, "application/json")
        self.assertEqual(self.part(json.loads(text)), {"text": "Done."})

    def test_what_was_asked_is_kept_of_calls_of_the_model_alone(self):
        self.post("countTokens", b'{"contents": ["counted"]}')
        self.post("generateContent", b'{"contents": ["asked"]}')
        self.assertEqual(self.model.asked, [{"contents": ["asked"]}])

    def test_a_body_sent_in_pieces_is_read_whole(self):
        pieces = iter([b'{"contents":', b' ["in pieces"]}'])
        self.post("generateContent", pieces)
        self.assertEqual(self.model.asked, [{"contents": ["in pieces"]}])


class Environment(unittest.TestCase):
    PERSONS = {"PATH": "/usr/bin", "CF4_MEMBER": "grant", "CF4_SOCKET": "/s", "CONSENSFLOW4_HOME": "/h",
               "GEMINI_API_KEY": "secret", "GOOGLE_API_KEY": "secret", "AGY_CLI_OSC7501": "off",
               "ANTIGRAVITY_CONVERSATION_ID": "c", "SYSTEMROOT": "C:\\Windows", "APPDATA": "C:\\Users\\me\\AppData"}

    def test_on_a_mac_nothing_of_the_persons_is_passed_on(self):
        env = box.environment(Path("/box/home"), Path("/box/tmp"), ["/agy/bin"], False, self.PERSONS)
        self.assertEqual((env["HOME"], env["TMPDIR"]), ("/box/home", "/box/tmp"))
        self.assertTrue(env["PATH"].startswith("/agy/bin"))
        self.assertEqual(env["AGY_CLI_DISABLE_AUTO_UPDATE"], "1")
        for name in set(self.PERSONS) - {"PATH"}:
            self.assertNotIn(name, env)

    def test_on_windows_the_folders_are_the_boxs_and_who_the_person_is_stays_out(self):
        env = box.environment(Path("home"), Path("temp"), ["agy"], True, self.PERSONS)
        self.assertEqual(env["SYSTEMROOT"], "C:\\Windows")
        self.assertEqual((env["USERPROFILE"], env["HOME"], env["TEMP"], env["TMP"]), ("home", "home", "temp", "temp"))
        self.assertEqual(env["APPDATA"], str(Path("home/AppData/Roaming")))
        self.assertEqual(env["LOCALAPPDATA"], str(Path("home/AppData/Local")))
        self.assertTrue(env["PATH"].startswith("agy") and env["PATH"].endswith("/usr/bin"))
        for name in ("CF4_MEMBER", "CF4_SOCKET", "CONSENSFLOW4_HOME", "GEMINI_API_KEY", "GOOGLE_API_KEY",
                     "AGY_CLI_OSC7501", "ANTIGRAVITY_CONVERSATION_ID"):
            self.assertNotIn(name, env)


def turn(*words, tools=True):
    return {"tools": [{}] if tools else [], "contents": [{"parts": [{"text": word} for word in words]}]}


class Verdict(unittest.TestCase):
    NOTICE = "1 new message waits for you. End your turn at the next safe step, even in the middle of your work: the board then brings it to you, and you go on."

    def test_all_three_reached_the_model(self):
        asked = [turn("CHIEF", f"{verdict.TEAM_NEWS}\n@w1: worker"), turn("WORKER"), turn("WORKER", self.NOTICE),
                 turn("CHIEF", self.NOTICE)]
        self.assertEqual(set(verdict.reached(asked, {"CHIEF": 1, "WORKER": 2}).values()), {True})

    def test_the_notice_counts_for_each_member_and_only_after_its_message_was_posted(self):
        asked = [turn("WORKER", self.NOTICE), turn("WORKER", self.NOTICE)]
        name = "--mid-turn waiting-message notice"
        self.assertFalse(verdict.reached(asked, {"WORKER": 1})[name])
        self.assertFalse(verdict.reached(asked, {"WORKER": None})[name])
        self.assertTrue(verdict.reached(asked, {"WORKER": 0})[name])
        self.assertFalse(verdict.reached(asked, {"CHIEF": 0, "WORKER": 0})[name])
        several = [turn("WORKER", "2 new messages wait for you. End your turn at the next safe step.")]
        self.assertTrue(verdict.reached(several, {"WORKER": 0})[name])

    def test_each_is_judged_on_its_own_and_a_request_with_no_tools_is_no_turn(self):
        asked = [turn("CHIEF", "WORKER", verdict.TEAM_NEWS, tools=False), turn("CHIEF", verdict.TEAM_NEWS)]
        self.assertEqual(verdict.reached(asked, {"CHIEF": None, "WORKER": None}),
                         {"role instructions": False, "--turn team news": True,
                          "--mid-turn waiting-message notice": False})


class ScriptedMember(unittest.TestCase):
    def request(self, mark, results, tools=True):
        parts = [{"text": mark}, *({"functionResponse": {}} for _ in range(results))]
        return {"tools": [{}] if tools else [], "contents": [{"parts": parts}]}

    def test_it_reads_its_inbox_then_has_a_message_posted_while_one_more_command_runs(self):
        posts = []
        worker = check.Member("w1", "WORKER", lambda *said: posts.append(said) or 5)
        self.assertEqual(worker(self.request("WORKER", 0))[1]["CommandLine"], "cf4 inbox")
        self.assertEqual(posts, [])
        self.assertEqual(worker(self.request("WORKER", 1))[1]["CommandLine"], "echo go on")
        self.assertEqual((posts, worker.posted_at), ([("w1", worker.note)], 5))
        self.assertIsNone(worker(self.request("WORKER", 2)))
        self.assertIsNone(worker(self.request("WORKER", 1)))
        self.assertEqual(len(posts), 1)

    def test_anyone_else_and_a_request_with_no_tools_is_answered_in_words(self):
        worker = check.Member("w1", "WORKER", self.fail)
        self.assertIsNone(worker(self.request("CHIEF", 0)))
        self.assertIsNone(worker(self.request("WORKER", 0, tools=False)))

    def test_terminal_requires_the_new_inbox_result_before_the_command_finishes(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            worker = check.Member("w1", "WORKER", lambda *_: 5, work)
            _, command = worker(self.request("WORKER", 1))
            self.assertLess(command["WaitMsBeforeAsync"], 15000)
            self.assertIn("started", command["CommandLine"])
            self.assertIn("finished", command["CommandLine"])
            ended = self.request("WORKER", 2)
            self.assertIsNone(worker(ended))
            (work / "started").touch()
            ended["contents"].append({"parts": [{"text": "Read your board inbox with cf4 inbox."}]})
            self.assertEqual(worker(ended)[1]["CommandLine"], "cf4 inbox")
            self.assertFalse(worker.read_while_running)
            read = self.request("WORKER", 3)
            self.assertIsNone(worker(read))
            self.assertFalse(worker.read_while_running)
            read["contents"][0]["parts"][-1]["functionResponse"] = {"output": worker.note}
            self.assertIsNone(worker(read))
            self.assertTrue(worker.read_while_running)
            self.assertFalse(worker.finished())
            (work / "finished").touch()
            self.assertTrue(worker.finished())
            self.assertTrue(worker.read_while_running)

    def test_a_read_after_the_command_finished_cannot_pass(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            worker = check.Member("w1", "WORKER", lambda *_: 5, work)
            worker(self.request("WORKER", 1))
            (work / "started").touch()
            (work / "finished").touch()
            late = self.request("WORKER", 3)
            late["contents"][0]["parts"][-1]["functionResponse"] = {"output": worker.note}
            self.assertIsNone(worker(late))
            self.assertFalse(worker.read_while_running)


if __name__ == "__main__":
    unittest.main()
