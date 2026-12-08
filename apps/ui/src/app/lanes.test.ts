import { describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import { CELL_HOLDS, cellOf, groupMarks, holdsTask, laneGroupsOf, lanesOf, waitingForYou } from "./lanes";

const member = (name: string, role: MemberView["role"]): MemberView => ({
  name,
  role,
  harness: "codex",
  model: null, effort: null, modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, backupOf: null, terminals: [],
  tier: role === "chief" || role === "lead" ? null : "standard",
});

const task = (n: number, state: TaskState, assignee: string | null): TaskView => ({
  id: `T-${n}`,
  title: `task ${n}`,
  brief: "",
  state,
  assignee,
  result: null,
  changedAtMs: 0,
  checked: null,
  routed: null,
});

const board = (members: MemberView[], tasks: TaskView[]): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  change: 1,
});

describe("the board's rows", () => {
  it("gives each worker a row, in the board's order, shaded in turns from the first", () => {
    const rows = lanesOf(board([member("w1", "worker"), member("chief", "chief"), member("w2", "worker"), member("w3", "worker")], []));
    expect(rows.workers.map((lane) => [lane.member.name, lane.shade])).toEqual([
      ["w1", "odd"],
      ["w2", "even"],
      ["w3", "odd"],
    ]);
  });

  it("always shows the Chief's lane at the top when the project has a Chief, even when empty", () => {
    const rows = lanesOf(board([member("chief", "chief"), member("w1", "worker")], [task(1, "working", "w1")]));
    expect(rows.chief?.member?.name).toBe("chief");
    expect(rows.chief?.cells.backlog).toEqual([]);
    expect(rows.chief?.cells.queued).toEqual([]);
    expect(rows.chief?.cells.working).toEqual([]);
  });

  it("places a busy-slot routed Lined task (assignee null, routed non-null) in the slot holder's lane", () => {
    const busyRouted: TaskView = {
      ...task(2, "lined", null),
      routed: { role: "worker", tier: "standard", asked: null },
    };
    const emptySlotRouted: TaskView = {
      ...task(3, "lined", null),
      routed: { role: "tester", tier: "light", asked: null },
    };
    const rows = lanesOf(board([member("chief", "chief"), member("w1", "worker")], [task(1, "working", "w1"), busyRouted, emptySlotRouted]));
    expect(rows.workers[0]?.cells.working.map((t) => t.id)).toEqual(["T-1"]);
    expect(rows.workers[0]?.cells.queued.map((t) => t.id)).toEqual(["T-2"]);
    // Empty-slot routed task stays on the top Chief lane until a holder is hired.
    expect(rows.chief?.cells.queued.map((t) => t.id)).toEqual(["T-3"]);
  });

  it("puts a task nobody holds yet on the Chief's row, which asked for it", () => {
    const rows = lanesOf(board([member("chief", "chief"), member("w1", "worker")], [task(1, "backlog", null), task(2, "queued", "w1")]));
    expect(rows.chief?.member?.name).toBe("chief");
    expect(rows.chief?.cells.backlog.map((one) => one.id)).toEqual(["T-1"]);
    expect(rows.workers[0]?.cells.queued.map((one) => one.id)).toEqual(["T-2"]);
  });

  it("keeps a task nobody holds on a row of its own when the project has no Chief", () => {
    const rows = lanesOf(board([member("w1", "worker")], [task(1, "backlog", null)]));
    expect(rows.chief?.member).toBeNull();
    expect(rows.chief?.cells.backlog).toHaveLength(1);
  });

  it("keeps a task whose member is no longer on the board in sight, on the Chief's row", () => {
    const rows = lanesOf(board([member("chief", "chief")], [task(1, "finished", "gone")]));
    expect(rows.chief?.cells.finished.map((one) => one.id)).toEqual(["T-1"]);
  });

  it("puts each of a worker's tasks in the column of its state", () => {
    const tasks = [task(1, "queued", "w1"), task(2, "working", "w1"), task(3, "waiting", "w1"), task(4, "done", "w1"), task(5, "finished", "w1")];
    const [lane] = lanesOf(board([member("w1", "worker")], tasks)).workers;
    expect(Object.fromEntries(Object.entries(lane?.cells ?? {}).map(([state, held]) => [state, held.map((one) => one.id)]))).toEqual({
      backlog: [],
      queued: ["T-1"],
      lined: [],
      working: ["T-2"],
      waiting: ["T-3"],
      done: ["T-4"],
      finished: ["T-5"],
      checked: [],
      reopened: [],
      cancelled: [],
    });
  });

  it("shows a task waiting in line for a busy worker with the queued, out of its hand", () => {
    const tasks = [task(1, "working", "w1"), task(2, "lined", "w1")];
    const lane = lanesOf(board([member("w1", "worker")], tasks)).workers[0];
    expect(lane?.cells.working.map((one) => one.id)).toEqual(["T-1"]);
    expect(lane?.cells.queued.map((one) => one.id)).toEqual(["T-2"]);
    expect(holdsTask(board([member("w1", "worker")], [task(2, "lined", "w1")]), member("w1", "worker"))).toBe(false);
  });

  it("shows a lead's checked feature with the finished, and one sent back with the work under way", () => {
    const tasks = [task(1, "checked", "lead1"), task(2, "reopened", "lead1"), task(3, "working", "lead1")];
    const [lane] = lanesOf(board([member("lead1", "lead")], tasks)).workers;
    expect(lane?.cells.finished.map((one) => one.id)).toEqual(["T-1"]);
    expect(lane?.cells.working.map((one) => one.id)).toEqual(["T-2", "T-3"]);
    expect(lane?.cells.checked).toEqual([]);
    expect(lane?.cells.reopened).toEqual([]);
  });
});

describe("a cell of the board", () => {
  const many = (count: number) => Array.from({ length: count }, (_, at) => task(at + 1, "finished", "w1"));

  it("shows its cards while they are few", () => {
    expect(cellOf(many(CELL_HOLDS))).toEqual({ kind: "cards", tasks: many(CELL_HOLDS) });
  });

  it("is one stack with their number once they are more, the newest first", () => {
    const cell = cellOf(many(CELL_HOLDS + 1));
    expect(cell.kind).toBe("stack");
    expect(cell.tasks.map((one) => one.id)).toEqual(["T-4", "T-3", "T-2", "T-1"]);
  });

  it("orders a stack by the tasks' numbers, not as text", () => {
    const cell = cellOf([task(9, "finished", "w1"), task(10, "finished", "w1"), task(2, "finished", "w1"), task(11, "finished", "w1")]);
    expect(cell.tasks.map((one) => one.id)).toEqual(["T-11", "T-10", "T-9", "T-2"]);
  });
});

describe("what a folded group says beside its name", () => {
  const running = (name: string, state: "working" | "blocked" | "error" | "done"): MemberView => ({ ...member(name, "worker"), running: true, paneId: `p-${name}`, status: { state } });

  it("says nothing of a group at rest", () => {
    const view = board([member("w1", "worker")], []);
    expect(groupMarks(view, lanesOf(view).workers)).toEqual([]);
  });

  it("counts members at work, members that wait for the person, members that need the person, and tasks done", () => {
    const gone: MemberView = { ...member("w5", "worker"), held: "its terminal is gone while T-5 is under way; start it again with: cf4 team start w5" };
    const view = board(
      [running("w1", "working"), running("w2", "working"), running("w3", "blocked"), running("w4", "error"), gone, running("w6", "done")],
      [task(5, "working", "w5"), task(6, "done", "w6"), task(7, "done", "w6")],
    );
    expect(groupMarks(view, lanesOf(view).workers)).toEqual([
      { mark: "working", text: "2 working" },
      { mark: "waiting", text: "1 waiting" },
      { mark: "attention", text: "2 need attention" },
      { mark: "done", text: "2 done" },
    ]);
  });

  it("omits Counsel from Kanban lanes and matches a backup's shade to its primary", () => {
    const view = board(
      [
        member("chief", "chief"),
        member("counsel1", "counsel"),
        member("lead1", "lead"),
        { ...member("lead1-b", "lead"), backupOf: "lead1" },
        member("lead2", "lead"),
        member("w1", "worker"),
        { ...member("w1-b", "worker"), backupOf: "w1" },
      ],
      [],
    );
    const rows = lanesOf(view);
    expect(rows.workers.find((l) => l.member.role === "counsel")).toBeUndefined();
    const grouped = laneGroupsOf(rows.workers).flatMap((g) => g.lanes.map((l) => [l.member.name, l.shade]));
    expect(grouped).toEqual([
      ["lead1", "odd"],
      ["lead1-b", "odd"],
      ["lead2", "even"],
      ["w1", "odd"],
      ["w1-b", "odd"],
    ]);
  });

  it("does not ask for the person over a member they stopped, or one with no task in hand", () => {
    const stopped: MemberView = { ...member("w1", "worker"), stopped: true, held: "stopped" };
    const free: MemberView = { ...member("w2", "worker"), held: "it could not be started" };
    const view = board([stopped, free], [task(1, "working", "w1"), task(2, "finished", "w2")]);
    expect(groupMarks(view, lanesOf(view).workers)).toEqual([]);
    expect(holdsTask(view, stopped)).toBe(true);
    expect(holdsTask(view, free)).toBe(false);
  });
});

describe("what waits for the person", () => {
  it("is what was written to them and each member that waits for them in its terminal", () => {
    const asks: MemberView = { ...member("chief", "chief"), running: true, paneId: "p", status: { state: "blocked", kind: "permission", msg: "approve" } };
    const view = { ...board([asks, member("w1", "worker")], []), unreadForYou: 2 };
    const waits = waitingForYou(view);
    expect(waits.inTerminal.map((one) => one.member.name)).toEqual(["chief"]);
    expect(waits.inboxCount).toBe(2);
    expect(waits.count).toBe(3);
  });

  it("is nothing on a quiet board", () => {
    expect(waitingForYou(board([member("chief", "chief")], [])).count).toBe(0);
  });
});
