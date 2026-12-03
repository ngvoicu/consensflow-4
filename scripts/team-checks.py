"""The whole-team scenario's checks over the board (scripts/app-run-team.sh): what reached whom.

    python3 scripts/team-checks.py <messages.json> <board.json> <lead> [<lead> ...]
    python3 scripts/team-checks.py --self-test

Reads `cf4 --json messages --all` and `cf4 --json board`, and prints a PASS line for each
invariant that holds, or the first that does not, with a FAIL line and exit 1:
  - every question goes to whoever gave its task (the Chief's own, with no task, to you);
  - every answer goes back to whoever asked, from whoever was asked;
  - every note of a team member that takes tasks goes to whoever gave its task (the Chief when
    it holds none);
  - a question at each hop: the Chief to you, each lead to the Chief, a team member to each lead;
  - every task a lead gave was given by role and tier (the board routed it);
  - each lead's feature has its one result to the Chief, and the Chief's check;
  - nothing written twice: no two tasks, questions, answers or results with the same sender,
    receiver, task and words.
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


def check(messages, board, leads):
    said = []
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
        if not any(q["to"] == lead and q["from"] not in ("chief", "you") for q in questions):
            raise Failed(f"no team member asked {lead} anything")
    said.append("a question at each hop: the Chief to you, each lead to the Chief, a team member to each lead")

    lead_tasks = [m for m in messages if m["kind"] == "task" and m["from"] in leads]
    for lead in leads:
        if not any(m["from"] == lead for m in lead_tasks):
            raise Failed(f"{lead} gave out no task")
    for m in lead_tasks:
        task = tasks.get(m["taskId"])
        if task is None or not task.get("routed"):
            raise Failed(f"{m['taskId']}, given by {m['from']} to {m['to']}, was not given by role and tier")
    ids = {m["taskId"] for m in lead_tasks}
    again = len(lead_tasks) - len(ids)
    said.append(f"each of the {len(ids)} tasks the leads gave out was given by role and tier ({again} sent back once more)")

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


def run(messages_path, board_path, leads):
    with open(messages_path) as f:
        messages = json.load(f)["messages"]
    with open(board_path) as f:
        board = json.load(f)["board"]
    try:
        for line in check(messages, board, leads):
            print(f"PASS  {line}")
    except Failed as why:
        print(f"FAIL  {why}")
        return 1
    return 0


def self_test():
    """The checks on a made-up team's board that passes, and on each kind of wrong one."""
    n = iter(range(1, 1000))

    def m(frm, to, kind, task=None, body="x", reply=None):
        return {"id": f"m-{next(n)}", "from": frm, "to": to, "kind": kind, "taskId": task, "body": body, "replyTo": reply}

    def good():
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
        board = {
            "tasks": [
                {"id": "T-1", "assignee": "lead1", "routed": None, "checked": {"what": "ran"}},
                {"id": "T-2", "assignee": "lead2", "routed": None, "checked": {"what": "ran"}},
                {"id": "T-3", "assignee": "w1", "routed": {"role": "worker"}, "checked": None},
                {"id": "T-4", "assignee": "w1", "routed": {"role": "worker"}, "checked": None},
            ]
        }
        return ms, board

    leads = ["lead1", "lead2"]
    ms, board = good()
    assert len(check(ms, board, leads)) == 7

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
    print("self-test: the checks pass a good board and fail each of 8 wrong ones")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    sys.exit(run(sys.argv[1], sys.argv[2], sys.argv[3:]))
