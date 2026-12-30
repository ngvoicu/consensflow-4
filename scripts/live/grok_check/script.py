"""What the stand-in model does, and what of its requests is a turn of a member's.

A prompt typed in a check begins with a mark of its own, and `Script.plans` says which tools the
turn of that mark calls; so does the mark in a message or a task that an inbox read brings. Beyond its
plan the stand-in does what the board's words ask an agent to: it reads its inbox where a typed line
says so, and its role where it is told to read it first.
"""

import json

# Grok's own requests (a title, a summary) offer the model one tool or none.
TURN_TOOLS = 5
# What the pointer to the role brief says, where a session is not known to hold it (`cf4 role`).
READ_ROLE = "Read it now, before anything else, with: "
RULES_NOW = "The user changed the rules that apply to you."
BOARDS_MARK = "<cf4-board>"
SUB_AGENT = "You are running as a subagent"
# What Grok tells the model of a call that a hook denied, and why the board's hook denies one.
GUARDED = "Rejected: the board is for the team member that started you"
INBOX_LINES = ("Read your board inbox with cf4 inbox.", "Run cf4 inbox once to load your role")


def shell(line):
    return "Shell", {"command": line}


def text_of(message):
    content = message.get("content")
    if isinstance(content, list):
        return "\n".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def is_turn(asked):
    return len(asked.get("tools") or []) > TURN_TOOLS


def tools(asked):
    return {tool["function"]["name"] for tool in asked["tools"]}


def is_sub_agents(asked):
    return any(SUB_AGENT in text_of(message) for message in asked["messages"])


def whole(asked):
    return "\n".join(map(text_of, asked["messages"]))


def _calls(message):
    return [json.loads(call["function"]["arguments"] or "{}") for call in message.get("tool_calls") or []]


class Script:
    def __init__(self):
        self.plans = {}
        # The marks of turns that leave the pointer to the role unread.
        self.careless = set()
        # By a word of a member's rules: the refusal each of its turns is answered with.
        self.refused = {}

    def __call__(self, asked):
        if not is_turn(asked):
            return None
        if refusal := next((words for rule, words in self.refused.items() if rule in whole(asked)), None):
            return refusal
        messages = asked["messages"]
        mark, at = self._turn_of(messages)
        since = messages[at:]
        called = [call for message in since for call in _calls(message)]
        plan = self.plans.get(mark, [])
        if any(line in text_of(messages[at]) for line in INBOX_LINES):
            read = "\n".join(map(text_of, since))
            brought = next((plan for mark, plan in self.plans.items() if mark in read), [])
            plan = [shell("cf4 inbox"), *brought]
        if len(called) < len(plan):
            step = plan[len(called)]
            return step() if callable(step) else step
        told = max((n for n, message in enumerate(since) if READ_ROLE in text_of(message)), default=None)
        if told is None or mark in self.careless:
            return None
        read = any(call.get("command") == "cf4 role" for message in since[told:] for call in _calls(message))
        return None if read else shell("cf4 role")

    def _turn_of(self, messages):
        """The mark of the turn under way, and where in `messages` it begins: the last prompt that
        has a mark or is a line of the board's. What a hook adds as the person is none."""
        for at in range(len(messages) - 1, -1, -1):
            if messages[at].get("role") != "user":
                continue
            said = text_of(messages[at])
            for mark in self.plans:
                if mark in said:
                    return mark, at
            if any(line in said for line in INBOX_LINES):
                return None, at
        return None, max(len(messages) - 1, 0)
