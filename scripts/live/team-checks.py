"""The whole-team scenario's checks over the board (scripts/live/app-run-team.sh): what reached whom.

    python3 scripts/live/team-checks.py <messages.json> <board.json> <lead> [<lead> ...] [--own-hands <lead>] [--shared]
    python3 scripts/live/team-checks.py --self-test

Reads `cf4 --json messages --all` and `cf4 --json board`, and prints a PASS line for each
invariant that holds, or the first that does not, with a FAIL line and exit 1:
  - every question goes to whoever gave its task (the Chief's own, with no task, to you);
  - every answer goes back to whoever asked, from whoever was asked;
  - every note of a team member that takes tasks goes to whoever gave its task (the Chief when
    it holds none);
  - a question at each hop: the Chief to you, each lead to the Chief, a team member to each lead
    that gives out work;
  - every task a lead gave was given by role and tier (the board routed it); a lead with its own
    hands on (--own-hands) gave out none;
  - with --shared, a team member took tasks from more than one lead;
  - each lead's feature has its one result to the Chief, and the Chief's check;
  - nothing written twice: no two tasks, questions, answers or results with the same sender,
    receiver, task and words.
And a NOTE: whether a result to the Chief came before it wrote anything after the one before it,
so that it waited behind it.
"""

import json
import sys


class Failed(Exception):
    pass


def givers(messages):
    """Each task's giver: whoever wrote its first task message."""
    given = {}
    for m in messages:
        if m["kind"] == "task" and m["taskId"] and m["taskId"] not in given:
            given[m["taskId"]] = m["from"]
    return given


def check(messages, board, leads, own_hands=(), shared=False):
    said = []
    giving = [lead for lead in leads if lead not in own_hands]
    given = givers(messages)
    tasks = {t["id"]: t for t in board["tasks"]}
    by_id = {m["id"]: m for m in messages}

    questions = [m for m in messages if m["kind"] == "question"]
    for q in questions:
        if q["taskId"] is None:
            want = "you" if q["from"] == "chief" else "chief"
        else:
            want = given.get(q["taskId"])
            if want is None:
                raise Failed(f"{q['id']} asks about {q['taskId']}, which no task message gave")
        if q["to"] != want:
            raise Failed(f"{q['id']} from {q['from']} on {q['taskId']} went to {q['to']}, not to {want}, who gave it")
    said.append(f"each of the {len(questions)} questions went to whoever gave its task")

    answers = [m for m in messages if m["kind"] == "answer"]
    for a in answers:
        q = by_id.get(a["replyTo"] or "")
        if q is None or q["kind"] != "question":
            raise Failed(f"{a['id']} answers no question ({a['replyTo']})")
        if (a["from"], a["to"]) != (q["to"], q["from"]):
            raise Failed(f"{a['id']} went from {a['from']} to {a['to']}, but {q['id']} was from {q['from']} to {q['to']}")
    said.append(f"each of the {len(answers)} answers went back to whoever asked, from whoever was asked")

    # A note of a team member that takes tasks (not you, the Chief, a lead, nor the board's own)
    # goes to whoever gave the task it holds, whatever name it wrote; to the Chief when it holds none.
    notes = [m for m in messages if m["kind"] == "note" and m["from"] not in ("you", "chief", "board", *leads)]
    for m in notes:
        want = given.get(m["taskId"]) if m["taskId"] else "chief"
        if m["to"] != want:
            raise Failed(f"{m['id']}, a note from {m['from']} on {m['taskId']}, went to {m['to']}, not to {want}, who gave its task")
    said.append(f"each of the {len(notes)} notes of the team members that take tasks went to whoever gave its task")

    if not any(q["from"] == "chief" and q["to"] == "you" for q in questions):
        raise Failed("the Chief asked you nothing")
    for lead in leads:
        if not any(q["from"] == lead and q["to"] == "chief" for q in questions):
            raise Failed(f"{lead} asked the Chief nothing")
        if lead in giving and not any(q["to"] == lead and q["from"] not in ("chief", "you") for q in questions):
            raise Failed(f"no team member asked {lead} anything")
    said.append("a question at each hop: the Chief to you, each lead to the Chief, a team member to each lead that gives out work")

    lead_tasks = [m for m in messages if m["kind"] == "task" and m["from"] in leads]
    for lead in leads:
        out = [m["taskId"] for m in lead_tasks if m["from"] == lead]
        if lead in own_hands and out:
            raise Failed(f"{lead} works with its own hands, yet gave out {', '.join(out)}")
        if lead in own_hands:
            said.append(f"{lead} gave out no task: it works with its own hands")
        elif not out:
            raise Failed(f"{lead} gave out no task")
    for m in lead_tasks:
        task = tasks.get(m["taskId"])
        if task is None or not task.get("routed"):
            raise Failed(f"{m['taskId']}, given by {m['from']} to {m['to']}, was not given by role and tier")
    ids = {m["taskId"] for m in lead_tasks}
    again = len(lead_tasks) - len(ids)
    said.append(f"each of the {len(ids)} tasks the leads gave out was given by role and tier ({again} sent back once more)")

    # A team member that took tasks from more than one lead: shared between them.
    took = {}
    for m in lead_tasks:
        took.setdefault(m["to"], set()).add(m["from"])
    sharing = {member: sorted(froms) for member, froms in took.items() if len(froms) > 1}
    if shared and not sharing:
        raise Failed("no team member took tasks from more than one lead")
    for member, froms in sorted(sharing.items()):
        said.append(f"{member} took tasks from {' and '.join(froms)}: shared between them")

    for lead in leads:
        features = [t for t in board["tasks"] if t["assignee"] == lead]
        if not features:
            raise Failed(f"{lead} holds no feature")
        for f in features:
            if given.get(f["id"]) != "chief":
                raise Failed(f"{lead}'s feature {f['id']} was not given by the Chief")
            results = [m for m in messages if m["kind"] == "result" and m["taskId"] == f["id"] and m["from"] == lead]
            if not results or any(m["to"] != "chief" for m in results):
                raise Failed(f"{lead}'s feature {f['id']} has no result to the Chief")
            if not f.get("checked"):
                raise Failed(f"{lead}'s feature {f['id']} was not checked by the Chief")
    said.append("each lead's feature was given by the Chief, finished with its result to the Chief, and checked by it")

    # A result to the Chief that came before the Chief wrote anything after the one before it
    # waited behind it (the board has no read times to say more).
    results = sorted((m for m in messages if m["kind"] == "result" and m["to"] == "chief"), key=lambda m: m["createdAtMs"])
    waited = []
    for before, after in zip(results, results[1:]):
        wrote = any(m["from"] == "chief" and before["createdAtMs"] < m["createdAtMs"] < after["createdAtMs"] for m in messages)
        if not wrote:
            waited.append(f"NOTE  {after['from']}'s result on {after['taskId']} came before the Chief wrote anything after "
                          f"{before['from']}'s on {before['taskId']}: it waited behind it")
    said.extend(waited or ["NOTE  no result to the Chief came while another waited for it"])

    seen = set()
    for m in messages:
        if m["kind"] not in ("task", "question", "answer", "result"):
            continue
        key = (m["from"], m["to"], m["kind"], m["taskId"], m["body"])
        if key in seen:
            raise Failed(f"{m['id']} was written twice: {m['kind']} from {m['from']} to {m['to']} on {m['taskId']}")
        seen.add(key)
    said.append(f"no task, question, answer or result written twice, among {len(messages)} messages")
    return said


def run(messages_path, board_path, leads, own_hands=(), shared=False):
    with open(messages_path) as f:
        messages = json.load(f)["messages"]
    with open(board_path) as f:
        board = json.load(f)["board"]
    try:
        for line in check(messages, board, leads, own_hands, shared):
            print(line if line.startswith("NOTE") else f"PASS  {line}")
    except Failed as why:
        print(f"FAIL  {why}")
        return 1
    return 0


def self_test():
    """The checks on a made-up team's board that passes, and on each kind of wrong one."""
    n = iter(range(1, 1000))

    def m(frm, to, kind, task=None, body="x", reply=None):
        return {"id": f"m-{next(n)}", "from": frm, "to": to, "kind": kind, "taskId": task, "body": body, "replyTo": reply}

    def good(own=False):
        nonlocal n
        n = iter(range(1, 1000))
        ms = [m("you", "chief", "note", body="brief")]
        ms.append(m("chief", "you", "question", body="3.9?"))
        ms.append(m("you", "chief", "answer", body="yes", reply="m-2"))
        for lead, feature, work in (("lead1", "T-1", "T-3"), ("lead2", "T-2", "T-4")):
            ms.append(m("chief", lead, "task", feature, body=f"{feature} brief"))
            q = m(lead, "chief", "question", feature, body=f"{lead} asks")
            ms.append(q)
            ms.append(m("chief", lead, "answer", feature, body=f"{lead} told", reply=q["id"]))
            ms.append(m(lead, "w1", "task", work, body=f"{work} brief"))
            q = m("w1", lead, "question", work, body=f"w1 asks {lead}")
            ms.append(q)
            ms.append(m(lead, "w1", "answer", work, body=f"w1 told by {lead}", reply=q["id"]))
            ms.append(m("w1", lead, "note", work, body=f"w1 tells {lead}"))
            ms.append(m("w1", lead, "result", work, body=f"{work} done"))
            ms.append(m(lead, "chief", "result", feature, body=f"{feature} done"))
        if own:
            # lead3, with its own hands on: its feature, its question to the Chief, its result.
            ms.append(m("chief", "lead3", "task", "T-5", body="T-5 brief"))
            q = m("lead3", "chief", "question", "T-5", body="lead3 asks")
            ms.append(q)
            ms.append(m("chief", "lead3", "answer", "T-5", body="lead3 told", reply=q["id"]))
            ms.append(m("lead3", "chief", "result", "T-5", body="T-5 done"))
        board = {
            "tasks": [
                {"id": "T-1", "assignee": "lead1", "routed": None, "checked": {"what": "ran"}},
                {"id": "T-2", "assignee": "lead2", "routed": None, "checked": {"what": "ran"}},
                {"id": "T-3", "assignee": "w1", "routed": {"role": "worker"}, "checked": None},
                {"id": "T-4", "assignee": "w1", "routed": {"role": "worker"}, "checked": None},
            ]
            + ([{"id": "T-5", "assignee": "lead3", "routed": None, "checked": {"what": "ran"}}] if own else [])
        }
        for at, one in enumerate(ms):
            one["createdAtMs"] = 1000 * (at + 1)
        return ms, board

    leads = ["lead1", "lead2"]
    ms, board = good()
    assert len([line for line in check(ms, board, leads) if not line.startswith("NOTE")]) == 8

    def fails(change, words):
        ms, board = good()
        change(ms, board)
        try:
            check(ms, board, leads)
        except Failed as why:
            assert words in str(why), f"{words!r} not in {why}"
            return
        raise AssertionError(f"passed, though it should fail with {words!r}")

    def find(ms, frm, to, kind):
        return next(x for x in ms if (x["from"], x["to"], x["kind"]) == (frm, to, kind))

    # A worker's note that reached the Chief, not the lead that gave its task.
    fails(lambda ms, b: find(ms, "w1", "lead2", "note").update(to="chief"), "not to lead2, who gave its task")
    # A worker's question that reached the Chief, not the lead that gave its task.
    fails(lambda ms, b: find(ms, "w1", "lead1", "question").update(to="chief"), "not to lead1, who gave it")
    # A lead's question to you, past its Chief.
    fails(lambda ms, b: find(ms, "lead2", "chief", "question").update(to="you"), "not to chief, who gave it")
    # An answer to someone who did not ask.
    fails(lambda ms, b: find(ms, "lead1", "w1", "answer").update(to="w2"), "went from lead1 to w2")
    # No question at one hop.
    fails(lambda ms, b: ms.remove(find(ms, "w1", "lead2", "question")) or ms.remove(find(ms, "lead2", "w1", "answer")),
          "no team member asked lead2 anything")
    # A lead's task given by name, not by role and tier.
    fails(lambda ms, b: b["tasks"][3].update(routed=None), "was not given by role and tier")
    # A feature never checked, or finished to the person.
    fails(lambda ms, b: b["tasks"][0].update(checked=None), "was not checked by the Chief")
    fails(lambda ms, b: find(ms, "lead2", "chief", "result").update(to="you"), "has no result to the Chief")
    # A message written twice.
    fails(lambda ms, b: ms.append(dict(find(ms, "chief", "lead1", "task"), id="m-99")), "was written twice")

    # Three leads, one with its own hands on, and a team member shared by the other two.
    def fails_own(change, words):
        ms, board = good(own=True)
        change(ms, board)
        try:
            check(ms, board, ["lead1", "lead2", "lead3"], own_hands=["lead3"], shared=True)
        except Failed as why:
            assert words in str(why), f"{words!r} not in {why}"
            return
        raise AssertionError(f"passed, though it should fail with {words!r}")

    ms, board = good(own=True)
    said = check(ms, board, ["lead1", "lead2", "lead3"], own_hands=["lead3"], shared=True)
    assert any("lead3 gave out no task: it works with its own hands" in line for line in said), said
    assert any("w1 took tasks from lead1 and lead2" in line for line in said), said
    # Without its own hands, lead3 gives out no task and no team member asks it anything.
    try:
        check(ms, board, ["lead1", "lead2", "lead3"])
        raise AssertionError("lead3 passed without its own hands")
    except Failed as why:
        assert "no team member asked lead3 anything" in str(why), why
    # A lead with its own hands on that gave out a task.
    fails_own(
        lambda ms, b: ms.append(m("lead3", "w1", "task", "T-6", body="T-6 brief"))
        or b["tasks"].append({"id": "T-6", "assignee": "w1", "routed": {"role": "worker"}, "checked": None}),
        "lead3 works with its own hands, yet gave out T-6",
    )
    # No team member shared: lead2's work went to w2.
    def to_w2(ms, b):
        for x in ms:
            if "lead2" in (x["from"], x["to"]) and "w1" in (x["from"], x["to"]):
                x.update({"from": "w2"} if x["from"] == "w1" else {"to": "w2"})
        b["tasks"][3].update(assignee="w2")
    fails_own(to_w2, "no team member took tasks from more than one lead")
    # Its feature never checked.
    fails_own(lambda ms, b: b["tasks"][4].update(checked=None), "lead3's feature T-5 was not checked by the Chief")
    # A result to the Chief that came before the Chief wrote anything after the one before it:
    # it waited behind that one, and that is noted (a NOTE, not a failure).
    assert [line for line in said if line.startswith("NOTE")] == ["NOTE  no result to the Chief came while another waited for it"], said
    ms, board = good(own=True)
    at = {x["taskId"]: x["createdAtMs"] for x in ms if x["kind"] == "result" and x["to"] == "chief"}
    for x in ms:
        if x["from"] == "chief" and at["T-2"] < x["createdAtMs"] < at["T-5"]:
            x["createdAtMs"] = at["T-5"] + 1
    said = check(ms, board, ["lead1", "lead2", "lead3"], own_hands=["lead3"], shared=True)
    assert "NOTE  lead3's result on T-5 came before the Chief wrote anything after lead2's on T-2: it waited behind it" in said, said
    print("self-test: the checks pass a good board and fail each of 11 wrong ones")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    args = sys.argv[1:]
    own_hands = [args[at + 1] for at, arg in enumerate(args[:-1]) if arg == "--own-hands"]
    shared = "--shared" in args
    rest = [arg for at, arg in enumerate(args) if arg not in ("--own-hands", "--shared") and (at == 0 or args[at - 1] != "--own-hands")]
    if len(rest) < 3:
        sys.exit(__doc__)
    sys.exit(run(rest[0], rest[1], rest[2:], own_hands, shared))
