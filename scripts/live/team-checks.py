"""The whole-team scenario's checks over the board (scripts/live/app-run-team.sh): what reached whom.

    python3 scripts/live/team-checks.py <messages.json> <board.json>
    python3 scripts/live/team-checks.py --self-test

Reads `cf4 --json messages --all` and `cf4 --json board`, and prints a PASS line for each
invariant that holds, or the first that does not, with a FAIL line and exit 1:
  - every question goes to whoever gave its task (the Chief's own, with no task, to you);
  - every answer goes back to whoever asked, from whoever was asked;
  - every note of a team member that takes tasks goes to whoever gave its task (the Chief when
    it holds none);
  - a question at each hop: the Chief to you, and a team member to the Chief;
  - every task the Chief gave was given by role and tier (the board routed it);
  - every task held by a team member was given by the Chief, has its result to the Chief, and
    is finished (accepted);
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


def check(messages, board):
    said = []
    given = givers(messages)
    tasks = {t["id"]: t for t in board["tasks"]}
    by_id = {m["id"]: m for m in messages}
    counsels = {m["name"] for m in board.get("members", []) if m.get("role") == "counsel"}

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

    # A note of a team member that takes tasks (not you, the Chief, Counsel, nor the board's own)
    # goes to whoever gave the task it holds, whatever name it wrote; to the Chief when it holds none.
    notes = [m for m in messages if m["kind"] == "note" and m["from"] not in ("you", "chief", "board", *counsels)]
    for m in notes:
        want = given.get(m["taskId"]) if m["taskId"] else "chief"
        if m["to"] != want:
            raise Failed(f"{m['id']}, a note from {m['from']} on {m['taskId']}, went to {m['to']}, not to {want}, who gave its task")
    said.append(f"each of the {len(notes)} notes of the team members that take tasks went to whoever gave its task")

    if not any(q["from"] == "chief" and q["to"] == "you" for q in questions):
        raise Failed("the Chief asked you nothing")
    if not any(q["to"] == "chief" and q["from"] not in ("chief", "you", *counsels) for q in questions):
        raise Failed("no team member asked the Chief anything")
    said.append("a question at each hop: the Chief to you, and a team member to the Chief")

    chief_tasks = [m for m in messages if m["kind"] == "task" and m["from"] == "chief"]
    if not chief_tasks:
        raise Failed("the Chief gave out no task")
    for m in chief_tasks:
        task = tasks.get(m["taskId"])
        if task is None or not task.get("routed"):
            raise Failed(f"{m['taskId']}, given by chief to {m['to']}, was not given by role and tier")
    ids = {m["taskId"] for m in chief_tasks}
    again = len(chief_tasks) - len(ids)
    said.append(f"each of the {len(ids)} tasks the Chief gave out was given by role and tier ({again} sent back once more)")

    if not board["tasks"]:
        raise Failed("the board has no tasks")
    for task in board["tasks"]:
        if given.get(task["id"]) != "chief":
            raise Failed(f"{task['id']} was not given by the Chief")
        results = [m for m in messages if m["kind"] == "result" and m["taskId"] == task["id"] and m["from"] == task["assignee"]]
        if not results or any(m["to"] != "chief" for m in results):
            raise Failed(f"{task['id']} has no result to the Chief")
        if task["state"] != "finished":
            raise Failed(f"{task['id']} is {task['state']}, not finished")
    said.append("each task was given by the Chief, reported with its result to the Chief, and finished")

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


def run(messages_path, board_path):
    with open(messages_path) as f:
        messages = json.load(f)["messages"]
    with open(board_path) as f:
        board = json.load(f)["board"]
    try:
        for line in check(messages, board):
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

    def good():
        nonlocal n
        n = iter(range(1, 1000))
        ms = [m("you", "chief", "note", body="brief")]
        ms.append(m("chief", "you", "question", body="name?"))
        ms.append(m("you", "chief", "answer", body="textkit", reply="m-2"))
        for worker, task in (("w1", "T-1"), ("w2", "T-2")):
            ms.append(m("chief", worker, "task", task, body=f"{task} brief"))
            q = m(worker, "chief", "question", task, body=f"{worker} asks")
            ms.append(q)
            ms.append(m("chief", worker, "answer", task, body=f"{worker} told", reply=q["id"]))
            ms.append(m(worker, "chief", "note", task, body=f"{worker} tells chief"))
            ms.append(m(worker, "chief", "result", task, body=f"{task} done"))
        ms.append(m("counsel", "you", "note", body="private counsel note"))
        board = {
            "members": [
                {"name": "chief", "role": "chief"},
                {"name": "counsel", "role": "counsel"},
                {"name": "w1", "role": "worker"},
                {"name": "w2", "role": "tester"},
            ],
            "tasks": [
                {"id": "T-1", "assignee": "w1", "state": "finished", "routed": {"role": "worker", "tier": "standard"}},
                {"id": "T-2", "assignee": "w2", "state": "finished", "routed": {"role": "tester", "tier": "standard"}},
            ],
        }
        for at, one in enumerate(ms):
            one["createdAtMs"] = 1000 * (at + 1)
        return ms, board

    ms, board = good()
    assert len([line for line in check(ms, board) if not line.startswith("NOTE")]) == 7

    def fails(change, words):
        ms, board = good()
        change(ms, board)
        try:
            check(ms, board)
        except Failed as why:
            assert words in str(why), f"{words!r} not in {why}"
            return
        raise AssertionError(f"passed, though it should fail with {words!r}")

    def find(ms, frm, to, kind):
        return next(x for x in ms if (x["from"], x["to"], x["kind"]) == (frm, to, kind))

    # A worker's note that did not reach the Chief.
    fails(lambda ms, b: find(ms, "w2", "chief", "note").update(to="you"), "not to chief, who gave its task")
    # A worker's question that went to you, past the Chief.
    fails(lambda ms, b: find(ms, "w1", "chief", "question").update(to="you"), "not to chief, who gave it")
    # An answer to someone who did not ask.
    fails(lambda ms, b: find(ms, "chief", "w1", "answer").update(to="w2"), "went from chief to w2")
    # No question from the Chief to you.
    fails(lambda ms, b: ms.remove(find(ms, "chief", "you", "question")) or ms.remove(find(ms, "you", "chief", "answer")),
          "the Chief asked you nothing")
    # No question from any worker to the Chief.
    fails(lambda ms, b: [ms.remove(x) for x in list(ms) if x["kind"] in ("question", "answer") and x["to"] in ("w1", "w2", "chief") and x["from"] in ("w1", "w2", "chief")],
          "no team member asked the Chief anything")
    # A task given by name, not by role and tier.
    fails(lambda ms, b: b["tasks"][1].update(routed=None), "was not given by role and tier")
    # A task never finished, or result sent to you instead of the Chief.
    fails(lambda ms, b: b["tasks"][0].update(state="done"), "is done, not finished")
    fails(lambda ms, b: find(ms, "w2", "chief", "result").update(to="you"), "has no result to the Chief")
    # A message written twice.
    fails(lambda ms, b: ms.append(dict(find(ms, "chief", "w1", "task"), id="m-99")), "was written twice")

    # A result to the Chief that came before the Chief wrote anything after the one before it:
    # it waited behind that one, and that is noted (a NOTE, not a failure).
    ms, board = good()
    said = check(ms, board)
    assert [line for line in said if line.startswith("NOTE")] == ["NOTE  no result to the Chief came while another waited for it"], said
    at = {x["taskId"]: x["createdAtMs"] for x in ms if x["kind"] == "result" and x["to"] == "chief"}
    for x in ms:
        if x["from"] == "chief" and at["T-1"] < x["createdAtMs"] < at["T-2"]:
            x["createdAtMs"] = at["T-2"] + 1
    said = check(ms, board)
    assert "NOTE  w2's result on T-2 came before the Chief wrote anything after w1's on T-1: it waited behind it" in said, said
    print("self-test: the checks pass a good board and fail each of 9 wrong ones")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    sys.exit(run(sys.argv[1], sys.argv[2]))
