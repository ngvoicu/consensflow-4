import { describe, expect, it } from "vitest";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import { CELL_HOLDS, cellOf, gaveUpOn, groupMarks, holdsTask, laneGroupsOf, lanesOf, queueLabel, waitingForYou } from "./lanes";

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
  stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, terminals: [],
  tier: role === "chief" || role === "counsel" ? null : "standard",
});

const task = (n: number, state: TaskState, assignee: string | null): TaskView => ({
  id: `T-${n}`,
  title: `task ${n}`,
  brief: "",
  state,
  assignee,
  result: null,
  changedAtMs: 0,
  routed: null,
});

const board = (members: MemberView[], tasks: TaskView[]): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  defaultTeamDiffering: [],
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
  const marks = (view: BoardView) => groupMarks(view, lanesOf(view).workers);
  const link = (state: BoardLinkView["state"], task: string | null, action: BoardLinkView["action"]): BoardLinkView =>
    ({ task, state, action, sinceMs: 1_800_000_000_000 });

  it("board link lost after a failed second read", () => {
    const first = { task: "T-1", paneId: "p-w1", status: { state: "working" }, running: true, held: null } as const;
    const second = { ...first, task: "T-2", paneId: "p2", status: { state: "idle" } } as const;
    const tasks = [task(1, "working", "w1"), task(2, "working", "w1")];
    const ready = { ...running("w1", "working"), unread: 4, terminals: [first, second] };
    const lost = {
      ...ready, boardLinks: [link("lost", second.task, "personInspect")],
      terminals: [first, { ...second, held: "board link lost; see: cf4 screen w1 T-2" }],
    };
    const working = { mark: "working", text: "1 working" };
    expect(marks(board([ready], tasks))).toEqual([working]);
    const held = board([lost], tasks);
    expect(marks(held)).toEqual([working, { mark: "attention", text: "1 needs attention" }]);
    expect(waitingForYou(held).count).toBe(0);
    // Ready removes the entry, even with those same messages still unread.
    expect(marks(board([ready], tasks))).toEqual([working]);
  });

  it("counts a member with several closed board links once through pause and Resume, then clears on Start or Stop", () => {
    const tasks = [task(1, "working", "w1"), task(2, "working", "w1")];
    const idle = member("w1", "worker");
    const boardLinks = [link("lost", "T-1", "personInspect"), link("unverified", "T-2", "personInspect")];
    const once = [{ mark: "attention", text: "1 needs attention" }];
    const paused = board([{ ...idle, off: "paused", boardLinks }, { ...member("w2", "worker"), off: "paused" }], tasks);
    paused.project.paused = true;
    expect(marks(paused)).toEqual(once);
    expect(marks(board([{ ...idle, off: "ended", boardLinks }], tasks))).toEqual(once);
    expect(marks(board([{ ...idle, off: "ended", unread: 2, boardLinks }], tasks))).toEqual(once);
    expect(marks(board([{ ...idle, off: "stopped", stopped: true }], tasks))).toEqual([]);
    expect(marks(board([running("w1", "working")], tasks))).toEqual([{ mark: "working", text: "1 working" }]);
  });

  it("counts a missing or retained board link screen once beside a working sibling", () => {
    const first = { task: "T-1", paneId: "p-w1", status: { state: "working" }, running: true, held: null } as const;
    const ended = { task: "T-2", paneId: "p2", status: null, running: false, held: "harness exited during startup" };
    const boardLinks = [link("restartFailed", "T-2", "personInspect")];
    for (const terminals of [[first], [first, ended]]) {
      const who = { ...running("w1", "working"), terminals, boardLinks };
      const view = board([who], [task(1, "working", "w1"), task(2, "working", "w1")]);
      expect(marks(view)).toEqual([{ mark: "working", text: "1 working" }, { mark: "attention", text: "1 needs attention" }]);
      expect(waitingForYou(view).count).toBe(0);
    }
  });

  it.each([
    ["connecting", "none", false],
    ["awaitingReceipt", "none", false],
    ["promptHeld", "personInspect", true],
    ["unverified", "personInspect", true],
    ["lost", "personInspect", true],
    ["restarting", "none", false],
    ["endUnconfirmed", "personStopThenStart", true],
    ["restartFailed", "personInspect", true],
  ] as const)("board link %s counts correctly without unread messages or a pane", (state, action, attention) => {
    const who: MemberView = { ...member("w1", "worker"), off: "ended", boardLinks: [link(state, "T-2", action)] };
    expect(marks(board([who], [task(2, "working", "w1")]))).toEqual(attention ? [{ mark: "attention", text: "1 needs attention" }] : []);
  });

  it("board link lost counts each affected member once alongside a real error", () => {
    const worker = { ...running("w1", "error"), boardLinks: [link("lost", "T-1", "personInspect"), link("promptHeld", "T-2", "personInspect")] };
    const designer = { ...member("d1", "designer"), boardLinks: [link("lost", "T-3", "personInspect")] };
    expect(marks(board([worker, designer], []))).toEqual([{ mark: "attention", text: "2 need attention" }]);
    expect(marks(board([running("w1", "error")], []))).toEqual([{ mark: "attention", text: "1 needs attention" }]);
  });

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

  it("counts a member by every task terminal it runs, not by its oldest task's alone (m-4326)", () => {
    const terminal = (n: number, state: "working" | "blocked" | "error" | "idle"): TerminalView =>
      ({ task: `T-${n}`, paneId: `p${n}`, running: true, status: { state, ...(state === "blocked" ? { blockedSeq: 1 } : {}) }, held: null });
    // The member's own summary is its oldest task's terminal, as the host fills it.
    const of = (name: string, ...terminals: TerminalView[]): MemberView =>
      ({ ...member(name, "worker"), running: true, paneId: terminals[0]!.paneId, status: terminals[0]!.status, terminals });
    const tasks = [task(1, "working", "w1"), task(2, "working", "w1")];
    const one = (mark: string, text: string) => ({ mark, text });
    // Its second task's terminal waits for the person while the first works: both are said.
    const waits = board([of("w1", terminal(1, "working"), terminal(2, "blocked"))], tasks);
    expect(marks(waits)).toEqual([one("working", "1 working"), one("waiting", "1 waiting")]);
    expect(waitingForYou(waits).inTerminal.map(({ task }) => task)).toEqual(["T-2"]);
    // Its second works while the first is idle, or fails while the first works.
    expect(marks(board([of("w1", terminal(1, "idle"), terminal(2, "working"))], tasks))).toEqual([one("working", "1 working")]);
    expect(marks(board([of("w1", terminal(1, "working"), terminal(2, "error"))], tasks))).toEqual([
      one("working", "1 working"),
      one("attention", "1 needs attention"),
    ]);
    // Two of its terminals at the same thing are one member at it.
    expect(marks(board([of("w1", terminal(1, "blocked"), terminal(2, "blocked"))], tasks))).toEqual([one("waiting", "1 waiting")]);
    expect(marks(board([of("w1", terminal(1, "working"), terminal(2, "working"))], tasks))).toEqual([one("working", "1 working")]);
    expect(marks(board([of("w1", terminal(1, "error"), terminal(2, "error"))], tasks))).toEqual([one("attention", "1 needs attention")]);
    // A terminal that ended says nothing, whatever it last reported.
    const ended = { ...terminal(2, "blocked"), running: false };
    expect(marks(board([of("w1", terminal(1, "working"), ended)], tasks))).toEqual([one("working", "1 working")]);
    // Members are still counted apart.
    const two = board([of("w1", terminal(1, "working"), terminal(2, "blocked")), { ...of("w2", terminal(3, "blocked")), name: "w2" }], tasks);
    expect(marks(two)).toEqual([one("working", "1 working"), one("waiting", "2 waiting")]);
  });

  it("omits Counsel from Kanban lanes and alternates independent member rows", () => {
    const view = board(
      [
        member("chief", "chief"),
        member("counsel1", "counsel"),
        member("w1", "worker"),
        { ...member("w1-b", "worker") },
        member("d1", "designer"),
        { ...member("d2", "designer") },
        member("d3", "designer"),
      ],
      [],
    );
    const rows = lanesOf(view);
    expect(rows.workers.find((l) => l.member.role === "counsel")).toBeUndefined();
    const grouped = laneGroupsOf(rows.workers).flatMap((g) => g.lanes.map((l) => [l.member.name, l.shade]));
    expect(grouped).toEqual([
      ["w1", "odd"],
      ["w1-b", "even"],
      ["d1", "odd"],
      ["d2", "even"],
      ["d3", "odd"],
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

// The host's own words (`cf_engine::delivery::Hold::reason`), as `cf-host`'s `terminal_shown` says
// them to the person of a live terminal: the six it gave up on (`Hold::gave_up`), `Silent`,
// `ScreenOpen`, `DraftUnsure` and `ThreadUnconfirmed` end with where to look.
describe("a delivery the board gave up on (BUC-A1)", () => {
  // The three of `GaveUp::Unconfirmed`; the first has a "; " of its own.
  const REMINDER_UNRESOLVED = "notified once, and that notice is not confirmed; nothing more is sent until it reads its inbox, or after a stop and start";
  const DOOR_FAILED = "its harness's own delivery command could not be started";
  const NEVER_REPORTED = "its harness has not reported its status since it started";
  const GAVE_UP = [
    "notified twice without reading its inbox",
    "notified, but no turn started",
    "harness has not picked up the queued message",
    REMINDER_UNRESOLVED,
    DOOR_FAILED,
    NEVER_REPORTED,
  ];
  const SCREEN = "see: cf4 screen w1 T-1";
  const QUIET = [
    "working",
    "waiting for harness to become ready",
    "just became idle; waiting to settle",
    "you are typing in the terminal",
    "you have unsent text in the terminal; send it, or clear it and press Enter",
    "harness stopped reporting status; see: cf4 screen w1 T-1",
    "a harness menu or command may still be open in the terminal; press Esc; see: cf4 screen w1 T-1",
    `the terminal's input may still hold text or an attachment; press Enter there to send it, or to confirm it is empty; ${SCREEN}`,
    `the conversation in this terminal is not confirmed; it is told after its next turn there, or after a stop and start; ${SCREEN}`,
  ];
  const once = [{ mark: "attention", text: "1 needs attention" }];
  const marks = (view: BoardView) => groupMarks(view, lanesOf(view).workers);
  const pane = (task: string | null, held: string | null, state = "idle"): TerminalView =>
    ({ task, paneId: `p-${task ?? "own"}`, running: true, status: { state } as TerminalView["status"], held });
  /** A member as the host shows it: `paneId`, `running`, `status` and `held` are its first terminal's. */
  const live = (name: string, role: MemberView["role"], terminals: TerminalView[], over: Partial<MemberView> = {}): MemberView => {
    const [first] = terminals;
    return { ...member(name, role), unread: 2, paneId: first!.paneId, running: true, status: first!.status, held: first!.held, terminals, ...over };
  };

  it.each(GAVE_UP.flatMap((why) => ["idle", "done"].map((state) => [why, state] as const)))(
    "counts a member with an active task, a live %s pane that reports %s and unread messages once",
    (why, state) => {
      const stuck = live("w1", "worker", [pane("T-1", `${why}; see: cf4 screen w1 T-1`, state)]);
      const view = board([stuck], [task(1, "working", "w1")]);
      expect(marks(view)).toEqual(once);
      expect(gaveUpOn(view.members)).toEqual([{ name: "w1", why }]);
      // The person is not asked a question in a terminal: nothing is added to "For you".
      expect(waitingForYou(view).count).toBe(0);
    },
  );

  it("counts a designer that does not read its inbox, and a task's terminal that is not the member's first", () => {
    const designer = live("d1", "designer", [pane("T-3", `${GAVE_UP[0]}; see: cf4 screen d1 T-3`)]);
    const second = live("w1", "worker", [pane("T-1", null, "working"), pane("T-2", `${GAVE_UP[1]}; see: cf4 screen w1 T-2`)]);
    const view = board([designer, second], [task(1, "working", "w1"), task(2, "working", "w1"), task(3, "working", "d1")]);
    expect(groupMarks(view, lanesOf(view).workers.filter((lane) => lane.member.role === "designer"))).toEqual(once);
    expect(groupMarks(view, lanesOf(view).workers.filter((lane) => lane.member.role === "worker"))).toEqual([{ mark: "working", text: "1 working" }, ...once]);
    expect(gaveUpOn(view.members)).toEqual([{ name: "d1", why: GAVE_UP[0] }, { name: "w1", why: GAVE_UP[1] }]);
  });

  it("counts it behind a board link that itself needs nobody, and once with one that does or with an error", () => {
    const link = (state: BoardLinkView["state"], action: BoardLinkView["action"]): BoardLinkView => ({ task: "T-1", state, action, sinceMs: 1 });
    const own = `${GAVE_UP[0]}; see: cf4 screen w1 T-1`;
    const unread = live("w1", "worker", [pane("T-1", `board link connected; its first message is not read yet; ${own}`)], { boardLinks: [link("awaitingReceipt", "none")] });
    const lost = live("w1", "worker", [pane("T-1", `board link lost; see: cf4 screen w1 T-1; ${own}`)], { boardLinks: [link("lost", "personInspect")] });
    const errored = live("w1", "worker", [pane("T-1", null, "error"), pane("T-2", `${GAVE_UP[2]}; see: cf4 screen w1 T-2`)]);
    for (const one of [unread, lost, errored]) {
      expect(marks(board([one], [task(1, "working", "w1"), task(2, "working", "w1")]))).toEqual(once);
    }
  });

  it.each(GAVE_UP)("finds \"%s\" alone, before its screen and behind its board link", (why) => {
    const links = ["board link connected; its first message is not read yet", `board link lost; ${SCREEN}`];
    const said = [why, `${why}; ${SCREEN}`, ...links.flatMap((link) => [`${link}; ${why}`, `${link}; ${why}; ${SCREEN}`])];
    for (const held of said) {
      expect(gaveUpOn([live("w1", "worker", [pane("T-1", held)])]), held).toEqual([{ name: "w1", why }]);
    }
  });

  it("takes no part of a reason, and no longer text, for the reason", () => {
    const partly = [
      ...REMINDER_UNRESOLVED.split("; "),
      ...REMINDER_UNRESOLVED.split("; ").map((half) => `board link lost; ${SCREEN}; ${half}; ${SCREEN}`),
      `${DOOR_FAILED} yet; ${SCREEN}`,
      `board link lost; ${SCREEN}; because ${DOOR_FAILED}`,
      `${GAVE_UP[0]}, once more`,
    ];
    for (const held of partly) {
      const quiet = live("w1", "worker", [pane("T-1", held)]);
      expect(gaveUpOn([quiet]), held).toEqual([]);
      expect(marks(board([quiet], [task(1, "working", "w1")])), held).toEqual([]);
    }
  });

  it.each(QUIET)("stays quiet over a live pane held for \"%s\"", (held) => {
    const state = held === "working" ? "working" : "idle";
    const quiet = live("w1", "worker", [pane("T-1", held, state)]);
    const view = board([quiet], [task(1, "working", "w1")]);
    expect(marks(view)).toEqual(state === "working" ? [{ mark: "working", text: "1 working" }] : []);
    expect(gaveUpOn(view.members)).toEqual([]);
  });

  it("leaves a question in its terminal to the waiting mark, and the Chief and Counsel to their own columns", () => {
    const asks = live("w1", "worker", [pane("T-1", "waiting for input in its terminal", "blocked")]);
    expect(marks(board([asks], [task(1, "working", "w1")]))).toEqual([{ mark: "waiting", text: "1 waiting" }]);
    const own = (name: string, role: MemberView["role"]) => live(name, role, [pane(null, `${GAVE_UP[0]}; see: cf4 screen ${name}`)]);
    expect(gaveUpOn([own("chief", "chief"), own("counsel1", "counsel")])).toEqual([]);
  });
});

describe("a line that several members share (BUC-A2)", () => {
  const routed = (n: number, role: MemberView["role"], tier: NonNullable<MemberView["tier"]>, state: TaskState = "lined"): TaskView =>
    ({ ...task(n, state, null), routed: { role, tier, asked: null } });
  const tiered = (name: string, tier: NonNullable<MemberView["tier"]>, over: Partial<MemberView> = {}): MemberView => ({ ...member(name, "worker"), tier, ...over });
  const ids = (tasks: TaskView[] | undefined) => tasks?.map((one) => one.id);
  /** Where each task is: a member's name, a shared line's name, or the Chief's row. */
  const placed = (view: BoardView) => {
    const rows = lanesOf(view);
    const at = new Map<string, string>();
    const put = (where: string, cells: Record<TaskState, TaskView[]>) => Object.values(cells).flat().forEach((one) => at.set(one.id, where));
    rows.workers.forEach((lane) => put(`@${lane.member.name}`, lane.cells));
    rows.queues.forEach((queue) => put(queueLabel(queue), queue.cells));
    if (rows.chief) put("Chief", rows.chief.cells);
    return Object.fromEntries([...at].sort());
  };

  it("matches Image designers by BOTH role and tier with separate shared queues per tier", () => {
    const designers = [
      tiered("d1", "complex", { role: "designer" }),
      tiered("d2", "complex", { role: "designer" }),
      tiered("d3", "standard", { role: "designer" }),
      tiered("d4", "standard", { role: "designer" }),
      tiered("d5", "light", { role: "designer" }),
    ];
    const tasks = [
      task(1, "working", "d1"),
      routed(2, "designer", "complex"),
      routed(3, "designer", "standard"),
      routed(4, "designer", "light"),
      task(5, "lined", "d2"),
      routed(6, "designer", "critical"),
    ];
    const where = {
      "T-1": "@d1",
      "T-2": "Complex image designers queue",
      "T-3": "Standard image designers queue",
      "T-4": "@d5",
      "T-5": "@d2",
      "T-6": "Chief",
    };
    expect(placed(board([member("chief", "chief"), ...designers], tasks))).toEqual(where);
    expect(placed(board([member("chief", "chief"), ...designers].reverse(), tasks))).toEqual(where);
    const rows = lanesOf(board(designers, tasks));
    expect(rows.queues.map((q) => [q.role, q.tier, q.holders, ids(q.cells.queued)])).toEqual([
      ["designer", "complex", ["d1", "d2"], ["T-2"]],
      ["designer", "standard", ["d3", "d4"], ["T-3"]],
    ]);
  });

  it("keeps a tier's task in that tier's line whichever of its workers is first, and a lone holder's on its row", () => {
    const members = [member("chief", "chief"), tiered("w1", "complex"), tiered("w2", "standard"), tiered("w3", "standard"), member("t1", "tester")];
    const tasks = [routed(1, "worker", "standard"), routed(2, "worker", "complex"), routed(3, "tester", "standard"), task(4, "lined", "w3"), routed(5, "worker", "light")];
    const where = { "T-1": "Standard workers queue", "T-2": "@w1", "T-3": "@t1", "T-4": "@w3", "T-5": "Chief" };
    expect(placed(board(members, tasks))).toEqual(where);
    expect(placed(board([...members].reverse(), tasks))).toEqual(where);
  });

  it("counts each independent member of a shared line including stopped members", () => {
    const tasks = [routed(1, "worker", "standard")];
    const peer = tiered("w1-b", "standard", {});
    expect(placed(board([tiered("w1", "standard"), peer], tasks))).toEqual({ "T-1": "Standard workers queue" });
    const stopped = tiered("w2", "standard", { stopped: true, off: "stopped" });
    expect(placed(board([tiered("w1", "standard"), peer, stopped], tasks))).toEqual({ "T-1": "Standard workers queue" });
    expect(lanesOf(board([tiered("w1", "standard"), peer, stopped], tasks)).queues[0]?.holders).toEqual(["w1", "w1-b", "w2"]);
  });

  it("gives each role's group its lines, the most critical tier first, and leaves the folded band's counts as they were", () => {
    const members = [
      tiered("w1", "light"),
      tiered("w2", "light"),
      tiered("w3", "complex"),
      tiered("w4", "complex"),
      tiered("d1", "standard", { role: "designer" }),
      tiered("d2", "standard", { role: "designer" }),
    ];
    const tasks = [
      routed(1, "worker", "light"),
      routed(2, "worker", "complex"),
      routed(3, "designer", "standard"),
      routed(4, "worker", "complex", "cancelled"),
      task(5, "done", "w1"),
    ];
    const view = board(members, tasks);
    const rows = lanesOf(view);
    const groups = laneGroupsOf(rows.workers, rows.queues);
    expect(groups.map((group) => [group.label, group.queues.map(queueLabel), group.lanes.map((lane) => lane.member.name)])).toEqual([
      ["Workers", ["Complex workers queue", "Light workers queue"], ["w3", "w4", "w1", "w2"]],
      ["Image designers", ["Standard image designers queue"], ["d1", "d2"]],
    ]);
    const complex = groups[0]?.queues[0];
    expect([ids(complex?.cells.queued), ids(complex?.cells.finished)]).toEqual([["T-2"], ["T-4"]]);
    // A line is no member: a band still counts its members, and what they did.
    expect(groups.map((group) => groupMarks(view, group.lanes))).toEqual([[{ mark: "done", text: "1 done" }], []]);
    expect(laneGroupsOf(rows.workers).every((group) => group.queues.length === 0)).toBe(true);
  });

  it("holds Architects and members hired as Advisors in one group and one line a tier, whichever word a task was routed by", () => {
    const architect = { ...member("ar1", "architect"), tier: "complex" as const };
    const advisor = { ...member("ad1", "advisor"), tier: "complex" as const };
    const stored = { ...member("ad2", "architect"), storedRole: "advisor" as const, tier: "light" as const };
    const members = [member("chief", "chief"), architect, member("r1", "reviewer"), advisor, stored, member("t1", "tester")];
    const tasks = [routed(1, "architect", "complex"), routed(2, "advisor", "complex"), routed(3, "advisor", "light"), task(4, "working", "ad1")];
    const view = board(members, tasks);
    // Two hold the complex slot between them, so its line is shared; the light slot has one holder.
    expect(placed(view)).toEqual({
      "T-1": "Complex architects / advisors queue",
      "T-2": "Complex architects / advisors queue",
      "T-3": "@ad2",
      "T-4": "@ad1",
    });
    const rows = lanesOf(view);
    expect(rows.queues).toHaveLength(1);
    expect(rows.queues[0]).toMatchObject({ role: "architect", tier: "complex", holders: ["ar1", "ad1"] });
    const groups = laneGroupsOf(rows.workers, rows.queues);
    expect(groups.map((group) => [group.role, group.label, group.lanes.map((lane) => lane.member.name)])).toEqual([
      ["architect", "Architects / Advisors", ["ar1", "ad1", "ad2"]],
      ["reviewer", "Reviewers", ["r1"]],
      ["tester", "Testers", ["t1"]],
    ]);
    expect(groups.some((group) => (group.role as string) === "advisor" || /^advisors?$/i.test(group.label))).toBe(false);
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
