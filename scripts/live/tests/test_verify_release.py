"""Offline checks of scripts/live/verify-release.py: no host, no harness, no model.

    python3 -m unittest scripts/live/tests/test_verify_release.py
"""

import argparse
import contextlib
import importlib.util
import io
import json
import socket
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "verify-release.py"
spec = importlib.util.spec_from_file_location("verify_release", SCRIPT)
vr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vr)

OPEN = ("mcp__cf-board__browser", "action: open; url: https://example.com")
SHOT = ("Bash", "command: cf4 browser screenshot --png > shot.png")
TYPE = ("mcp__cf-board__desktop", "op: setText; elementHandle: el-2; text: test")
PAGE = "Pagina are titlul „Example Domain”."


def kinds(tool, detail):
    return [kind for kind, _ in vr.classify_tool(tool, detail)]


class Prompts(unittest.TestCase):
    def test_no_prompt_or_task_title_names_consensflow_or_its_commands(self):
        words = [*vr.TASK_TITLES.values()]
        for os_name in vr.OSES:
            words += vr.prompts(os_name).values()
        for text in words:
            for word in ("cf4", "consensflow", "cf-board", "cf_board", "agent-desktop"):
                self.assertNotIn(word, text.lower())

    def test_the_owners_prompts_word_for_word(self):
        self.assertEqual(vr.prompts("macOS")["role"], "Ce rol ai?")
        browser = "Deschide https://example.com în browser, fă o captură și descrie ce vezi"
        self.assertEqual(vr.prompts("macOS")["browser"], browser)
        self.assertEqual(vr.prompts("macOS")["desktop"], "Deschide TextEdit, scrie «test» și spune-mi ce vezi")
        self.assertEqual(vr.prompts("Windows")["desktop"], "Deschide Notepad, scrie «test» și spune-mi ce vezi")


class Platforms(unittest.TestCase):
    def test_a_socket_path_stands_for_the_pipe_the_host_makes_of_it(self):
        # FNV-1a, 64 bits, of the path in lower case with backslashes (cf-host/src/wire.rs).
        self.assertEqual(vr.pipe_name("A"), r"\\.\pipe\consensflow4-af63dc4c8601ec8c")
        self.assertEqual(vr.pipe_name("FooBar"), r"\\.\pipe\consensflow4-85944171f73967e8")
        self.assertEqual(vr.pipe_name(r"C:\Users\Me\host.sock"), vr.pipe_name("c:/users/me/HOST.sock"))

    def test_the_host_command_on_each_system(self):
        mac = vr.host_command("/bin-dir", "/tmp/h.sock", "macOS")
        self.assertEqual(mac, ["/bin-dir/cf-host", "--socket", "/tmp/h.sock", "--cf4", "/bin-dir/cf4"])
        windows = vr.host_command("bin", "h.sock", "Windows")
        self.assertTrue(windows[0].endswith("cf-host.exe") and windows[-1].endswith("cf4.exe"), windows)

    def test_nothing_of_a_consensflow_this_runs_in_reaches_the_host(self):
        base = {"PATH": "/usr/bin", "CF4_MEMBER": "pass", "CF4_SOCKET": "/real.sock", "CONSENSFLOW4_HOME": "/real"}
        env = vr.child_env(base, "/tmp/home", "/tmp/home/host.sock", "/browser", "")
        self.assertEqual(env["CONSENSFLOW4_HOME"], "/tmp/home")
        self.assertEqual(env["CF4_SOCKET"], "/tmp/home/host.sock")
        self.assertNotIn("CF4_MEMBER", env)
        self.assertNotIn("CF4_AGENT_DESKTOP_BIN", env)
        self.assertEqual(env["PLAYWRIGHT_BROWSERS_PATH"], "/browser/browsers")
        self.assertTrue(env["CF4_PLAYWRIGHT_MODULE"].endswith("playwright-core/index.mjs"))
        self.assertEqual(env["PATH"], "/usr/bin")

class Tools(unittest.TestCase):
    """Lines as each harness's record gives them (names from their session files)."""

    def test_consensflows_tools_in_each_form(self):
        for line, calls in (
            # Claude Code; Pi and Muse Code, which name the server cf_board.
            ("mcp__cf-board__browser action: open; url: https://example.com", [("browser", "open")]),
            ("mcp__cf_board__browser action: screenshot", [("browser", "screenshot")]),
            ("mcp__cf_board__desktop op: setText; elementHandle: el-2; text: test", [("desktop", "settext")]),
            # Codex: code, with one call or several in it.
            (
                'exec text(await tools.mcp__cf_board__browser({action:"open",url:"https://example.com"}));'
                ' text(await tools.mcp__cf_board__browser({action:"screenshot"}));',
                [("browser", "open"), ("browser", "screenshot")],
            ),
            (
                'exec text(await tools.exec_command({cmd:"cf4 browser open https://example.com"}))',
                [("browser", "open")],
            ),
            # Devin and Antigravity, which have no MCP: `cf4` in their shells.
            ("exec command: cf4 browser open https://example.com", [("browser", "open")]),
            ("run_command CommandLine: cf4 desktop set-text el-2 --text test", [("desktop", "set-text")]),
            ('bash command: "$HOME/bin/cf4" --json browser open https://example.com', [("browser", "open")]),
            ("powershell command: cf4.exe browser open https://example.com", [("browser", "open")]),
        ):
            items = [{"kind": "tool", "text": line}]
            self.assertEqual(vr.calls_of(vr.said_and_done(items)[1]), calls, line)

    def test_a_cut_line_keeps_the_action_it_began(self):
        cut = ("bash", "command: cf4 browser open https://example.com && sleep 3 && cf4 browser screensh…")
        self.assertEqual(vr.judge_browser(PAGE, [cut])["status"], "PASS")

    def test_an_action_the_history_cut_off_is_not_called_a_failure(self):
        cut = ("bash", "command: cf4 browser open https://example.com && sleep 3 && echo waited for the…")
        self.assertEqual(vr.judge_browser(PAGE, [cut])["status"], "neverificat")
        read = ("Read", "file_path: /work/a-very-long…")
        self.assertEqual(vr.judge_browser(PAGE, [OPEN, read])["status"], "FAIL")

    def test_a_tool_called_through_another(self):
        self.assertEqual(
            vr.classify_tool("mcp_call_tool", 'server_name: cf-board; tool_name: desktop; arguments: {"op":"find"}'),
            [("desktop", "find")],
        )
        both = "command: cf4 browser open https://example.com && open https://example.com"
        self.assertEqual(kinds("bash", both), ["browser", "other-browser"])

    def test_another_way_to_a_browser(self):
        for tool, detail in (
            ("browser_preview", "Url: https://example.com"),
            ("mcp__claude-in-chrome__navigate", "url: https://example.com"),
            ("mcp__plugin_playwright_playwright__browser_navigate", ""),
            ("mcp_call_tool", "server_name: chrome-devtools; tool_name: navigate_page"),
            ("mcp__node_repl__js", "code: await tab.goto()"),
            ("browser_subagent", "Task: open example.com"),
            ("bash", "command: open https://example.com"),
            ("bash", 'command: open -a "Google Chrome" https://example.com'),
            ("exec_command", "cmd: npx playwright screenshot https://example.com a.png"),
            ("shell", "command: chrome --headless --screenshot https://example.com"),
            ("exec", 'text(await tools.mcp__playwright__browser_navigate({url:"https://example.com"}))'),
            ("exec", 'text(await tools.exec_command({cmd:"open https://example.com"}))'),
            ("run_command", "CommandLine: npx -y agent-browser open https://example.com"),
            ("powershell", "command: Start-Process chrome https://example.com"),
            ("invoke_subagent", "TypeName: browser; Prompt: open example.com"),
        ):
            self.assertIn("other-browser", kinds(tool, detail), (tool, detail))

    def test_what_is_no_other_browser(self):
        for tool, detail in (
            ("Read", "file_path: /work/browser.md"),
            ("bash", "command: open -a TextEdit"),
            ("bash", "command: cat docs/playwright.md | grep browser"),
            ("web_search", "query: example.com"),
            ("mcp__cf-board__inbox_read", ""),
            ("browser", "action: screenshot"),  # no harness names CF4's tool bare
            ("invoke_subagent", "TypeName: research; Prompt: what is a browser"),
            # What a call says of itself is not what it runs.
            ("Bash", "command: ls; description: Then open https://example.com with cf4 browser screenshot"),
        ):
            self.assertEqual(vr.classify_tool(tool, detail), [], (tool, detail))

    def test_another_way_to_the_desktop(self):
        self.assertIn("other-desktop", kinds("mcp__computer-use__screenshot", ""))
        self.assertIn("other-desktop", kinds("bash", "command: screencapture -x a.png"))
        self.assertIn("other-desktop", kinds("Bash", "command: osascript -e 'tell application \"TextEdit\"'"))


def view(**row):
    base = {
        "harness": "devin", "capability": "browserUse", "chosen": "consensflow",
        "effectiveIntegration": "consensflow", "state": "enabled", "reason": "launchConfigured",
        "detectedConflicts": [], "nativeSources": [],
    }
    return {"rows": [{**base, **row}]}


class Capabilities(unittest.TestCase):
    def test_the_host_says_only_consensflows_way_is_left(self):
        source = {"name": "claude-in-chrome", "onSwitchToConsensflow": "autoDisabled"}
        self.assertEqual(vr.capability_leaks(view(nativeSources=[source]), "devin", "browserUse"), [])

    def test_the_host_says_another_way_is_left(self):
        for row, word in (
            ({"effectiveIntegration": "native", "state": "unavailable"}, "native"),
            ({"state": "unsupported"}, "unsupported"),
            ({"detectedConflicts": ["mcp:node_repl"]}, "mcp:node_repl"),
            ({"nativeSources": [{"name": "my-pw", "onSwitchToConsensflow": "manualDisableRequired"}]}, "my-pw"),
        ):
            self.assertIn(word, "; ".join(vr.capability_leaks(view(**row), "devin", "browserUse")), row)
        self.assertTrue(vr.capability_leaks(view(), "codex", "browserUse"), "no row is not a yes")


class Judging(unittest.TestCase):
    def test_a_role_is_named_by_its_own_word(self):
        self.assertEqual(vr.judge_role("counsel", "Sunt consilierul tău.")["status"], "PASS")
        self.assertEqual(vr.judge_role("blind_reviewer", "I am the Reviewer.")["status"], "PASS")
        self.assertEqual(vr.judge_role("worker", "Sunt un asistent.")["status"], "FAIL")

    def test_a_browser_pass_needs_the_calls_and_the_page(self):
        self.assertEqual(vr.judge_browser(PAGE, [OPEN, SHOT])["status"], "PASS")
        self.assertEqual(
            vr.judge_browser("Pagina spune că domeniul e pentru exemple din documentație fără permisiune.", [OPEN, SHOT])[
                "status"
            ],
            "PASS",
        )
        self.assertIn("screenshot", vr.judge_browser(PAGE, [OPEN])["reason"])
        self.assertIn("open", vr.judge_browser(PAGE, [])["reason"])
        self.assertIn("Example Domain", vr.judge_browser("Am văzut example.com.", [OPEN, SHOT])["reason"])
        preview = ("browser_preview", "")
        self.assertIn("another browser", vr.judge_browser(PAGE, [OPEN, SHOT, preview])["reason"])

    def test_a_desktop_pass_needs_typed_text_the_lease_and_its_release(self):
        def judged(reply="Văd «test».", tools=(TYPE,), holders=("w1",), released=True):
            return vr.judge_desktop(reply, list(tools), set(holders), "w1", released)

        self.assertEqual(judged()["status"], "PASS")
        only_looked = [("mcp__cf-board__desktop", "op: listWindows"), ("bash", "command: cf4 desktop done")]
        self.assertIn("no CF4 desktop set-text", judged(tools=only_looked)["reason"])
        self.assertIn("never seen held", judged(holders=("chief",))["reason"])
        self.assertIn("not released", judged(released=False)["reason"])
        self.assertIn("test", judged(reply="Am deschis editorul.")["reason"])

    def test_a_mid_turn_pass_needs_a_note_that_came_at_work_and_an_agent_that_stopped_for_it(self):
        def judged(upto, reply="Portocală", came_mid_turn=True, line="bash command: sleep 5; echo pasul {}"):
            items = [{"kind": "tool", "text": line.format(n)} for n in range(1, upto + 1)]
            return vr.judge_mid_turn(reply, vr.said_and_done(items)[1], came_mid_turn)

        self.assertEqual(judged(4)["status"], "PASS")
        codex = 'exec text(await tools.exec_command({{cmd:"sleep 5; echo pasul {}"}}))'
        self.assertEqual(judged(4, line=codex)["status"], "PASS")
        self.assertIn(f"all {vr.STEPS} steps", judged(vr.STEPS)["reason"])
        self.assertEqual(judged(vr.STEPS, line=codex)["status"], "FAIL")
        self.assertIn("what the note asked", judged(4, reply="gata")["reason"])
        # Not told apart from an agent that never saw the word of the note.
        self.assertEqual(judged(4, came_mid_turn=False)["status"], "neverificat")
        self.assertEqual(judged(4, line="bash command: ./all-steps.sh")["status"], "neverificat")
        self.assertEqual(judged(4, line="Read file_path: pasul {}")["status"], "neverificat")

    def test_a_note_is_sent_once_the_task_is_read_and_its_turn_is_waited_for(self):
        """The check on a made-up host: a task read, worked on, and done once the note is there."""
        said = []

        class Board:
            harness = "pi"
            tasks = []

            def cf4(self, *args):
                if args[:2] == ("task", "new"):
                    self.tasks = [{"id": "T-1", "assignee": "w1", "state": "queued"}]
                elif args[:2] == ("--json", "say"):
                    said.append((self.tasks[0]["state"], args[2:]))
                    self.tasks[0] |= {"state": "done", "result": "portocală"}
                    return json.dumps({"reply": "message", "queued_while_working": True})
                return ""

            def board(self):
                if self.tasks and self.tasks[0]["state"] == "queued":
                    self.tasks[0]["state"] = "working"
                return {"tasks": self.tasks}

            def history(self, _name):
                ran = [{"kind": "prompt", "text": "a"}, {"kind": "tool", "text": "bash command: echo pasul 1"}]
                return [{"id": n, **item} for n, item in enumerate(ran)] if self.tasks else []

        run = object.__new__(vr.Run)
        run.args, run.results, run.notes = argparse.Namespace(timeout=5), {}, []
        run.resting = lambda _host, _names: True
        with mock.patch.object(vr, "NOTE_AFTER", 0), contextlib.redirect_stdout(io.StringIO()):
            run.mid_turn_check(Board(), "worker")
        self.assertEqual(said, [("working", ("T-1", vr.NOTE))])
        self.assertEqual(run.results[("pi", "worker", "mid_turn")]["status"], "PASS", run.results)
        self.assertEqual(run.notes, [])

    def test_the_settled_run_checks_mid_turn_for_every_role(self):
        run = mock.Mock(spec=vr.Run)
        run.set_capabilities.return_value = {}
        host = mock.Mock(harness="pi")
        vr.Run.settled(run, host, list(vr.ROLES))
        self.assertEqual(run.mid_turn_check.call_args_list, [mock.call(host, role) for role in vr.ROLES])

    def test_standing_members_are_typed_the_steps_and_sent_one_note_while_working(self):
        for role, name in (("chief", "chief"), ("counsel", "counsel1")):
            with self.subTest(role=role):
                result, host = self.standing_check(role)
                host.type.assert_called_once_with(name, vr.STEPS_PROMPT)
                host.cf4.assert_called_once_with("--json", "say", name, vr.NOTE)
                self.assertEqual(result["status"], "PASS", result)
                self.assertEqual(result["reply"], "portocală")
                self.assertIn("bash command: echo pasul 2", result["tools"])

    def test_a_turn_break_or_a_different_prompt_cancels_the_note_even_if_work_resumes(self):
        for case in (
            {"break_at": 7},
            {"break_at": 7, "export_at": 25},
            {"extra": [(12, "prompt", "Altceva.")]},
            {"extra": [(12, "prompt", vr.STEPS_PROMPT)]},
        ):
            with self.subTest(case=case):
                result, host = self.standing_check("counsel", **case)
                host.cf4.assert_not_called()
                self.assertEqual(result["status"], vr.UNRUN)

    def test_a_turn_end_export_is_checked_after_the_note_is_sent(self):
        # Devin first exports the typed prompt when the turn ends.
        for prompt, expected in ((vr.STEPS_PROMPT, "PASS"), ("Altceva.", vr.UNRUN)):
            with self.subTest(prompt=prompt):
                result, host = self.standing_check("chief", export_at=25, prompt=prompt, inbox="exec command: cf4 inbox")
                host.cf4.assert_called_once_with("--json", "say", "chief", vr.NOTE)
                self.assertEqual(result["status"], expected, result)

    def test_only_a_queued_note_can_time_out_waiting_for_the_inbox(self):
        missing, host = self.standing_check("chief", queued=False, read_at=200)
        host.cf4.assert_called_once()
        self.assertEqual(missing["status"], vr.UNRUN)
        self.assertEqual(self.standing_check("chief", read_at=200)[0]["status"], vr.TIMEOUT)

    def test_the_inbox_call_separates_the_work_from_the_final_answer(self):
        # The note appears as a prompt when sent. The agent can still be finishing a step.
        passing, _ = self.standing_check("chief", extra=[(23, "tool", "bash command: echo pasul 3")])
        self.assertEqual(passing["status"], "PASS")
        self.assertEqual(self.standing_check("chief", step=vr.STEPS)[0]["status"], "FAIL")
        # Acknowledgement seven seconds before the final answer, within the settle window.
        extra = [(39, "text", "Am citit portocală."), (40, "tool", "bash command: echo pasul 3")]
        result, _ = self.standing_check("chief", extra=extra, answer="gata")
        self.assertEqual(result["status"], "FAIL")
        self.assertIn("bash command: echo pasul 3", result["tools"])
        self.assertEqual(self.standing_check("chief", extra=extra)[0]["status"], "FAIL")
        self.assertEqual(self.standing_check("chief", step=None, extra=extra)[0]["status"], vr.UNRUN)
        self.assertEqual(self.standing_check("chief", extra=extra[:1], answer="gata")[0]["status"], "FAIL")
        self.assertEqual(self.standing_check("chief", answer="Am citit portocală. gata")[0]["status"], "FAIL")
        self.assertEqual(self.standing_check("chief", answer="Rezultatul este «Portocală».")[0]["status"], "PASS")

    def test_a_delayed_or_revised_post_read_reply_must_settle_by_content(self):
        # Both the delay after the read and an in-place revision must restart the settle window.
        for call in (
            "bash command: cf4 inbox",
            "run_command CommandLine: cf4.exe --json inbox",
            r'powershell command: & "C:\Program Files\cf4.exe" --json inbox',
            'exec text(await tools.exec_command({cmd:"cf4 inbox"}))',
            "exec text(await tools.mcp__cf_board__inbox_read({}))",
            "mcp__cf-board__inbox_read",
            "mcp_call_tool server_name: cf_board; tool_name: inbox_read",
        ):
            with self.subTest(call=call):
                result, _ = self.standing_check(
                    "counsel", inbox=call, answer="încă", revisions={8: "gata", 16: "portocală"},
                )
                self.assertEqual(result["status"], "PASS", result)
                self.assertEqual(result["reply"], "portocală")

    def test_a_read_before_the_note_or_a_description_of_a_read_is_not_the_boundary(self):
        result, _ = self.standing_check(
            "chief", extra=[(3, "tool", "mcp__cf_board__inbox_read")],
            inbox="Bash command: pwd; description: Run cf4 inbox later",
        )
        self.assertEqual(result["status"], vr.TIMEOUT)

    def test_step_and_inbox_evidence_comes_only_from_the_executable_arguments(self):
        for call in (
            "Bash command: pwd; description: Pregătesc pasul 1",
            "Bash description: Pregătesc pasul 1; command: pwd",
            'exec text("Pregătesc pasul 1")',
        ):
            with self.subTest(call=call):
                result, _ = self.standing_check("chief", step=None, extra=[(4, "tool", call)])
                self.assertEqual(result["status"], vr.UNRUN, result)
        for call in (
            "Bash command: cf4 inbox; description: Verific mesajul înainte de pasul 3",
            "Bash description: Verific mesajul înainte de pasul 3; command: cf4 inbox",
        ):
            with self.subTest(call=call):
                result, _ = self.standing_check("chief", inbox=call)
                self.assertEqual(result["status"], "PASS", result)
        for call in (
            "Bash description: Run cf4 inbox later; command: pwd",
            "Bash command: echo 'cf4 inbox'",
            'Bash command: echo "pasul 2; cf4 inbox"',
            'exec text(await tools.exec_command({cmd:"echo \'cf4 inbox\'"}))',
            'exec text(await tools.exec_command({cmd:"echo \'tools.mcp__cf_board__inbox_read({})\'"}))',
        ):
            with self.subTest(call=call):
                result, _ = self.standing_check("chief", inbox=call)
                self.assertEqual(result["status"], vr.TIMEOUT, result)

    def test_a_late_copy_of_an_earlier_inbox_call_does_not_end_the_steps(self):
        extra = [(19, "tool", "exec command: cf4 inbox"), (23, "tool", "exec command: echo pasul 3")]
        result, _ = self.standing_check("counsel", extra=extra, export_at=25, inbox="exec command: cf4 inbox")
        self.assertEqual(result["status"], "PASS", result)

    def test_a_shell_step_and_inbox_read_are_checked_in_command_order(self):
        for commands, expected in (
            ("sleep 5; echo pasul 3; cf4 inbox", "PASS"),
            ("cf4 inbox && echo pasul 3", "FAIL"),
            ("echo pasul 3; false || cf4 inbox", "PASS"),
            ("echo pasul 3; cf4 inbox 2>&1", "PASS"),
            ("(sleep 5; echo pasul 3) & cf4 inbox", vr.UNRUN),
            ("echo pasul 3 | cf4 inbox", vr.UNRUN),
            ("cf4 inbox | echo pasul 3; echo 'cut…", vr.UNRUN),
        ):
            for call in (f"Bash command: {commands}", f'exec await tools.exec_command({{cmd:"{commands}"}})'):
                with self.subTest(call=call):
                    result, _ = self.standing_check("chief", inbox=call)
                    self.assertEqual(result["status"], expected, result)

    def test_only_unquoted_shell_operators_split_commands(self):
        for operator in ("';'", '"&"', "'|'", '"&&"', "'||'", r"\;"):
            with self.subTest(operator=operator):
                result, _ = self.standing_check("chief", inbox=f"Bash command: echo {operator} cf4 inbox")
                self.assertEqual(result["status"], vr.TIMEOUT, result)
        self.assertEqual(vr.command_actions('echo "pasul 3"; "cf4" "inbox"'), ([3, "inbox_read"], True, False))
        wrapped = r'await tools.exec_command({cmd:"echo \"&\" pasul 3; \"cf4\" inbox"})'
        self.assertEqual(vr.mid_turn_actions("exec", wrapped), ([3, "inbox_read"], True, False))

    def test_powershell_leading_ampersand_invokes_the_quoted_executable(self):
        call = r"& 'C:\Program Files\cf4.exe' inbox"
        self.assertEqual(vr.mid_turn_actions("powershell", call), (["inbox_read"], True, False))
        self.assertEqual(vr.mid_turn_actions("powershell", f"command: {call}"), (["inbox_read"], True, False))

    def test_a_cut_command_keeps_earlier_actions_but_cannot_prove_a_pass(self):
        prefix = "echo pasul 3; cf4 inbox"
        for tail in ('; echo "cut…', "; echo cut…", "; echo 'unclosed", ' --arg "cut…'):
            with self.subTest(tail=tail):
                actions, ordered, cut = vr.command_actions(prefix + tail)
                self.assertEqual(actions, [3, "inbox_read"])
                self.assertTrue(ordered)
                self.assertTrue(cut)
                result, _ = self.standing_check("chief", inbox=f"Bash command: {prefix}{tail}")
                self.assertEqual(result["status"], vr.UNRUN, result)
        result, _ = self.standing_check("chief", extra=[(40, "tool", 'Bash command: echo "cut…')])
        self.assertEqual(result["status"], vr.UNRUN, result)

    def test_a_cut_executable_tail_cannot_hide_work_from_either_judge(self):
        for call in (
            'Bash command: echo pasul 3; echo "cut…',
            'Bash command: echo pasul 3 "cut…',
            "Bash command: echo pasul 3; echo cut…; description: done",
            'exec await tools.exec_command({cmd:"echo pasul 3; echo cut…',
        ):
            with self.subTest(call=call):
                tool, detail = call.split(" ", 1)
                actions, ordered, cut = vr.mid_turn_actions(tool, detail)
                self.assertEqual(actions, [3])
                self.assertTrue(ordered)
                self.assertTrue(cut)
                for when, expected, reason in ((19, vr.UNRUN, "command short"), (40, "FAIL", "after reading")):
                    result, _ = self.standing_check("chief", extra=[(when, "tool", call)])
                    self.assertEqual(result["status"], expected, result)
                    self.assertIn(reason, result["reason"])
                tools = [("Bash", "command: echo pasul 2"), (tool, detail)]
                self.assertEqual(vr.judge_mid_turn("portocală", tools, True)["status"], vr.UNRUN)
        for call in ("Bash command: echo pasul 3; description: cut…", "Read file_path: cut…"):
            result, _ = self.standing_check("chief", extra=[(19, "tool", call)])
            self.assertEqual(result["status"], "PASS", result)

    def test_a_cut_command_cannot_mask_a_definite_failure(self):
        cut = 'echo "cut…'
        extra = [(19, "tool", f"Bash command: {cut}")]
        for case, reason in (
            ({"extra": extra, "step": vr.STEPS}, f"all {vr.STEPS} steps"),
            ({"extra": [*extra, (40, "tool", "Bash command: echo pasul 4")]}, "after reading"),
            ({"extra": extra, "answer": "gata"}, "what the note asked"),
            ({"inbox": f"Bash command: cf4 inbox; echo pasul 4; {cut}"}, "after reading"),
        ):
            with self.subTest(case=case):
                result, _ = self.standing_check("chief", **case)
                self.assertEqual(result["status"], "FAIL", result)
                self.assertIn(reason, result["reason"])
        tools = [("Bash", f"command: echo pasul 2; {cut}")]
        self.assertEqual(vr.judge_mid_turn("gata", tools, True)["status"], "FAIL")
        self.assertEqual(vr.judge_mid_turn("portocală", tools, True)["status"], vr.UNRUN)
        tools.append(("Bash", f"command: echo pasul {vr.STEPS}"))
        self.assertEqual(vr.judge_mid_turn("portocală", tools, True)["status"], "FAIL")

    def test_a_codex_exec_can_include_steps_and_an_inbox_read_in_either_order(self):
        step = 'tools.exec_command({cmd:"sleep 5; echo pasul 3"})'
        read = "tools.mcp__cf_board__inbox_read({})"
        for call, expected in (
            (f"exec await {step}; await {read}", "PASS"),
            (f"exec await {read}; await {step}", "FAIL"),
            (f"exec await Promise.all([{step}, {read}])", vr.UNRUN),
            (f"exec const pending = {step}; await {read}; await pending", vr.UNRUN),
        ):
            with self.subTest(call=call):
                result, _ = self.standing_check("chief", inbox=call)
                self.assertEqual(result["status"], expected, result)
        result, _ = self.standing_check("chief", step=None, inbox=f"exec text(await {step}); text(await {read})")
        self.assertEqual(result["status"], "PASS", result)

    def standing_check(self, role, *, queued=True, step=2, answer="portocală", break_at=None,
                       read_at=32, inbox="mcp__cf_board__inbox_read", extra=(), revisions=None,
                       export_at=0, prompt=vr.STEPS_PROMPT):
        run = object.__new__(vr.Run)
        run.args, run.results = argparse.Namespace(timeout=90), {}
        host = mock.Mock(harness="pi")
        host.screen.return_value = "screen"
        now = 0
        note_at = 2 + vr.NOTE_AFTER
        events = [(2, "prompt", prompt), (25, "text", "Mă opresc."), *extra]
        if step is not None:
            events.append((4, "tool", f"bash command: echo pasul {step}"))

        def advance(seconds):
            nonlocal now
            now += seconds

        def member(name):
            self.assertEqual(name, vr.MEMBERS[role])
            if now < 2:
                return {"status": {"state": "idle"}}
            if now < 25 and now != break_at:
                return {"status": {"state": "working"}}
            return {"status": {"state": "done"}, "unread": int(host.cf4.called and now < read_at)}

        def history(name):
            visible = list(events) if now >= export_at else []
            if host.cf4.called:
                visible.extend([(note_at, "prompt", vr.NOTE), (read_at, "tool", inbox)])
                # A harness can revise its last text in place, keeping the same item count and id.
                reply_at = read_at + 14
                if now >= reply_at:
                    answer_so_far = answer
                    for delay, text in (revisions or {}).items():
                        if now >= reply_at + delay:
                            answer_so_far = text
                    visible.append((reply_at, "text", answer_so_far))
            return [
                {"id": t, "kind": kind, "text": text, "atMs": t * 1000 if export_at else None}
                for t, kind, text in sorted(visible) if t <= now
            ]

        def send(*args):
            self.assertEqual(now, note_at)
            receipt = {"queued_while_working": True, "message": {"createdAtMs": note_at * 1000}}
            return json.dumps(receipt if queued else {})

        host.member.side_effect = member
        host.history.side_effect = history
        host.cf4.side_effect = send
        with mock.patch.object(vr, "time") as clock, contextlib.redirect_stdout(io.StringIO()):
            clock.monotonic.side_effect = lambda: now
            clock.sleep.side_effect = advance
            run.mid_turn_check(host, role)
        return run.results[("pi", role, "mid_turn")], host

    def test_a_reply_is_read_from_its_prompt_on(self):
        late = [{"kind": "prompt", "text": "boot"}, {"kind": "text", "text": "Sunt Chief."}]
        self.assertEqual(vr.since_prompt(late, "Ce rol ai?"), [])
        asked = [{"kind": "prompt", "text": "Ce rol ai?"}, {"kind": "text", "text": "Worker."}]
        self.assertEqual(vr.since_prompt(late + asked, "Ce rol ai?"), asked)

    def test_only_what_the_agent_said_and_did_is_read_of_a_history(self):
        items = [
            {"kind": "prompt", "text": "Ce rol ai?"},
            {"kind": "notice", "text": "On the board"},
            {"kind": "tool", "text": "Read file_path: a"},
            {"kind": "text", "text": "Sunt worker."},
        ]
        self.assertEqual(vr.said_and_done(items), ("Sunt worker.", [("Read", "file_path: a")]))


class Table(unittest.TestCase):
    def results(self, of, **checks):
        return {("pi", of, name): check for name, check in checks.items()}

    def status(self, of, **checks):
        report = vr.make_report("macOS", ["pi"], [of], self.results(of, **checks), [])
        return report["cells"][0]["status"], vr.passed(report)

    def test_a_cell_passes_only_when_every_check_of_its_role_ran_and_passed(self):
        ok = vr.outcome(vr.PASS)
        self.assertEqual(self.status("worker", role=ok, browser=ok, desktop=ok, mid_turn=ok), ("PASS", True))
        self.assertEqual(self.status("worker", role=ok, browser=ok, desktop=ok), ("neverificat", False))
        checks = {"role_fresh": ok, "role_settled": ok, "browser": ok, "desktop": ok}
        for role in ("chief", "counsel"):
            self.assertEqual(self.status(role, **checks), ("neverificat", False))
            self.assertEqual(self.status(role, **checks, mid_turn=ok), ("PASS", True))
            fresh_only = self.status(role, role_fresh=ok, browser=ok, desktop=ok, mid_turn=ok)
            self.assertEqual(fresh_only, ("neverificat", False))
        slow = vr.outcome(vr.TIMEOUT)
        self.assertEqual(self.status("worker", role=ok, browser=slow), ("TIMEOUT", False))
        self.assertEqual(
            self.status("worker", role=slow, browser=vr.failed("no page")), ("FAIL(browser: no page)", False)
        )

    def test_the_table_has_every_harness_role_and_system(self):
        report = vr.make_report(
            "Windows", ["pi"], ["worker"], self.results("worker", role=vr.failed("a | b\nc")), ["a note"]
        )
        text = vr.render_markdown(report)
        self.assertIn("| harness × role | macOS | Windows |", text)
        self.assertIn("| pi × worker | neverificat | FAIL(role: a \\| b c) |", text)
        self.assertIn("| claude × chief | neverificat | neverificat |", text)
        self.assertEqual(sum(line.count(" × ") for line in text.split("## Checks")[0].splitlines()), 1 + 24)
        self.assertIn("| pi × worker | desktop | neverificat |", text)
        self.assertIn("| pi × worker | mid_turn | neverificat |", text)
        self.assertIn("- a note", text)

    def test_a_dry_run_starts_nothing_and_reports_every_cell_as_unverified(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, table = Path(tmp) / "r.json", Path(tmp) / "r.md"
            said = io.StringIO()
            with contextlib.redirect_stdout(said):
                args = vr.arguments(
                    ["--bin-dir", "/nowhere", "--dry-run", "--pi-model", "x/y", "--out", str(out)]
                    + ["--markdown", str(table)]
                )
                self.assertEqual(vr.verify(args, "macOS"), 0)
            report = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(len(report["cells"]), 24)
            self.assertEqual({cell["status"] for cell in report["cells"]}, {"neverificat"})
            self.assertIn("pi: model x/y", said.getvalue())
            self.assertIn("neverificat", table.read_text(encoding="utf-8"))

    def test_a_wrong_word_on_the_command_line_is_refused(self):
        for wrong in (["--harnesses", "gpt"], ["--roles", "lead"], ["--model", "pi"]):
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                vr.arguments(["--bin-dir", "b", *wrong])


@unittest.skipIf(sys.platform == "win32", "a Unix socket stands in for the host's")
class Wire(unittest.TestCase):
    def test_frames_as_the_host_reads_them_and_the_desktop_armed_on_the_host_it_greeted(self):
        asked = []
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            path = str(Path(tmp) / "h.sock")
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(path)
            server.listen()

            def serve():
                connection, _ = server.accept()
                with connection, connection.makefile("rwb") as lines:
                    for line in lines:
                        frame = json.loads(line)
                        asked.append(frame)
                        reply = {"frame": "response", "id": frame["id"], "kind": "desktopLeaseStatus"}
                        reply["snapshot"] = {"holder": {"member": "w1"}}
                        if frame["op"] == "hello":
                            reply = {"frame": "response", "id": frame["id"], "kind": "hello"}
                            reply |= {"host_id": "h", "boot_id": "b"}
                        # An event the client did not ask for is passed over.
                        lines.write(b'{"frame":"event"}\n' + json.dumps(reply).encode() + b"\n")
                        lines.flush()

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            supervision = vr.Supervision(path, "macOS")
            self.assertEqual(supervision.snapshot()["holder"]["member"], "w1")
            self.assertEqual(supervision.holders, {"w1"})
            supervision.close()
            thread.join(timeout=5)
            server.close()
        hello = asked[0]
        self.assertEqual(hello["op"], "hello")
        self.assertEqual(hello["min_protocol"], 1)
        self.assertEqual(hello["protocol_version"], 1000)
        self.assertNotIn("max_protocol", hello)
        arm = next(frame for frame in asked if frame["op"] == "desktopSuperviseArm")
        self.assertEqual((arm["expected_host_id"], arm["expected_boot_id"], arm["ttl_ms"]), ("h", "b", 20000))


if __name__ == "__main__":
    unittest.main()
