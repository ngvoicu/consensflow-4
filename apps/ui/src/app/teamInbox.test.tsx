// @vitest-environment jsdom
// A task's message thread in its drawer, and the Team inbox: every board message, read a page
// at a time with `logPage` (which marks nothing read), with how each stands on its way to its
// recipient.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import {
  compareTaskIds,
  deliveryStatusOf,
  deliverySummary,
  filterBoardMessages,
  filtersActive,
  formatLocalTime,
  formatUtcTime,
  KIND_LABELS,
  LOG_PAGE_LIMIT,
  mergeLatestPage,
  NO_FILTERS,
  sortTaskIds,
} from "./boardMessages";
import { BoardMessageEntry, TeamInboxDialog } from "./ProjectDialogs";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const BASE = Date.UTC(2026, 11, 9, 14, 0);

const msg = (n: number, over: Partial<MessageView> = {}): MessageView => ({
  id: `m-${n}`,
  from: "chief",
  fromRole: "chief",
  to: "w1",
  taskId: "T-1",
  kind: "note",
  body: `body ${n}`,
  replyTo: null,
  createdAtMs: BASE + n * 60_000,
  ...over,
});

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
  model: null,
  effort: null,
  modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" as const },
  tier: over.role === "chief" || over.role === "counsel" ? null : "standard",
  terminals: [],
  ...over,
});

const task = (id: string, state: TaskView["state"] = "working", over: Partial<TaskView> = {}): TaskView => ({
  id,
  title: `Title of ${id}`,
  brief: `Brief for ${id}`,
  state,
  assignee: "w1",
  result: null,
  changedAtMs: 1,
  routed: null,
  ...over,
});

const makeBoard = (tasks: TaskView[], change = 1, members: MemberView[] = [member("chief", { role: "chief" }), member("w1"), member("w2")]): BoardView => ({
  project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change,
});

/** A mixed log, oldest first: a multi-turn T-1 thread with every delivery status, plus other traffic. */
const LOG: MessageView[] = [
  msg(1, { kind: "task", from: "chief", to: "w1", body: "Build the parser", readAtMs: BASE + 90_000 }),
  msg(2, { kind: "question", from: "w1", to: "chief", body: "Which grammar? See https://example.com/spec", readAtMs: BASE + 200_000 }),
  msg(3, { kind: "answer", from: "chief", to: "w1", body: "The ABNF one", replyTo: "m-2" }),
  msg(4, { kind: "note", from: "you", to: "w1", body: "Remember the tests", unreached: true }),
  msg(5, { kind: "task", from: "chief", to: "w2", taskId: "T-2", body: "Write docs", readAtMs: BASE + 400_000 }),
  msg(6, { kind: "note", from: "counsel", to: "chief", taskId: null, body: "Draft advice", withheld: "pending" }),
  msg(7, { kind: "result", from: "w1", to: "chief", body: "Parser done, first cut", withheld: "replaced", readAtMs: BASE + 1 }),
  msg(8, { kind: "nudge", from: "board", to: "w1", body: "Still working?", withheld: "declined", unreached: true }),
  msg(9, { kind: "result", from: "w1", to: "chief", body: "Parser done, final", readAtMs: BASE + 700_000 }),
  msg(10, { kind: "handover", from: "board", to: "lead1", taskId: "T-10", body: "Hand-over of T-10" }),
];

// --- A host that answers `logPage`, now or when told -------------------------------------------

type Pending = { call: BoardCall; resolve: (response: HostResponse) => void };
type LogPageCall = Extract<BoardCall, { call: "logPage" }>;

/** One page of `messages` as the host reads it: the task's only when named, those before `before_id`, the latest `limit` of them oldest first. */
function pageOf(messages: readonly MessageView[], call: BoardCall): { messages: MessageView[]; has_more: boolean } {
  if (call.call !== "logPage") throw new Error(`not a page: ${call.call}`);
  const { task_id, before_id, limit = LOG_PAGE_LIMIT }: LogPageCall = call;
  const number = (id: string) => Number(id.slice(2));
  const before = before_id === undefined ? Number.POSITIVE_INFINITY : number(before_id);
  const left = messages.filter((one) => (task_id === undefined || one.taskId === task_id) && number(one.id) < before);
  return { messages: left.slice(Math.max(0, left.length - limit)), has_more: left.length > limit };
}

function makeHost(options: { log?: MessageView[] | "defer" | string } = {}) {
  const calls: BoardCall[] = [];
  const pending: Pending[] = [];
  let log: MessageView[] | "defer" | string = options.log ?? LOG;
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return Promise.resolve({ kind: "ok" });
      }
      calls.push(request.call);
      if (request.call.call === "logPage") {
        if (log === "defer") {
          const call = request.call;
          return new Promise((resolve) => pending.push({ call, resolve }));
        }
        if (typeof log === "string") {
          return Promise.resolve({ kind: "error", code: "refused", message: log });
        }
        return Promise.resolve({ kind: "board", reply: { reply: "logPage", ...pageOf(log, request.call) } });
      }
      if (request.call.call === "taskAccept") {
        return Promise.resolve({ kind: "board", reply: { reply: "accept", task: request.call.task_id } as never });
      }
      if (request.call.call === "counselCopy") {
        const { to, body, source } = request.call;
        const formatted = source ? `[Copy shared by the user — ${source}]\n\n${body}` : `[Copy shared by the user]\n\n${body}`;
        return Promise.resolve({
          kind: "board",
          reply: {
            reply: "message",
            message: msg(99, { from: "you", fromRole: null, to, taskId: null, kind: "note", body: formatted }),
          },
        });
      }
      return Promise.resolve({ kind: "ok" });
    },
  };
  return {
    bridge,
    calls,
    pending,
    setLog: (next: MessageView[] | "defer" | string) => {
      log = next;
    },
    logCalls: () => calls.filter((one) => one.call === "logPage").length,
  };
}

const answerLog = (messages: MessageView[], has_more = false): HostResponse => ({ kind: "board", reply: { reply: "logPage", messages, has_more } });
/** The page `call` asks of `messages`, as the host would answer it. */
const answerPage = (messages: readonly MessageView[], call: BoardCall | undefined): HostResponse => {
  if (!call) throw new Error("no call waits");
  return { kind: "board", reply: { reply: "logPage", ...pageOf(messages, call) } };
};

/** A long log of `count` messages numbered from 1, each on the task `taskOf` gives; read up to `readUpTo`, unread after. */
const longLog = (count: number, readUpTo = count - 1, taskOf: (n: number) => string | null = () => "T-1"): MessageView[] =>
  Array.from({ length: count }, (_, at) => {
    const n = at + 1;
    return n <= readUpTo ? msg(n, { taskId: taskOf(n), readAtMs: BASE }) : msg(n, { taskId: taskOf(n) });
  });

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function mount(element: React.ReactElement): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  return page;
}

const settle = async () => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
};

// A message is an `li[data-id]`: a dense row in the Team inbox, a conversation entry in a task's drawer.
const ids = (scope: ParentNode) => [...scope.querySelectorAll("li[data-id]")].map((one) => one.getAttribute("data-id"));
const statuses = (scope: ParentNode) => [...scope.querySelectorAll("li[data-id]")].map((one) => one.getAttribute("data-delivery"));
const discussionCount = (scope: ParentNode) => scope.querySelector("[data-section='discussion'] .thread-count")?.textContent;
const button = (scope: ParentNode, words: string) => [...scope.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);

function choose(select: HTMLSelectElement | null, value: string) {
  if (!select) throw new Error("no such select");
  act(() => {
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
    setter?.call(select, value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

function type(input: HTMLInputElement | null, value: string) {
  if (!input) throw new Error("no such input");
  act(() => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    setter?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

// --- The pure helpers --------------------------------------------------------------------------

describe("how a board message stands", () => {
  it("puts withheld before read and unreached, and read before unreached", () => {
    expect(deliveryStatusOf(msg(1, { withheld: "pending", readAtMs: 5, unreached: true }))).toBe("pending");
    expect(deliveryStatusOf(msg(1, { withheld: "declined", readAtMs: 5 }))).toBe("declined");
    expect(deliveryStatusOf(msg(1, { withheld: "replaced", unreached: true }))).toBe("replaced");
    expect(deliveryStatusOf(msg(1, { readAtMs: 5, unreached: true }))).toBe("read");
    expect(deliveryStatusOf(msg(1, { readAtMs: 0 }))).toBe("read");
    expect(deliveryStatusOf(msg(1, { unreached: true }))).toBe("unreached");
    expect(deliveryStatusOf(msg(1, { unreached: false }))).toBe("unread");
    expect(deliveryStatusOf(msg(1))).toBe("unread");
  });

  it("names kinds as the board does", () => {
    expect(KIND_LABELS.nudge).toBe("reminder");
    expect(KIND_LABELS.handover).toBe("hand-over");
    expect(KIND_LABELS.question).toBe("question");
  });

  it("counts unread, unreached and withheld apart", () => {
    expect(deliverySummary(LOG)).toEqual({ total: 10, unread: 2, unreached: 1, withheld: 3 });
    expect(deliverySummary([])).toEqual({ total: 0, unread: 0, unreached: 0, withheld: 0 });
  });

  it("formats times as UTC minutes", () => {
    expect(formatUtcTime(BASE)).toBe("2026-12-09 14:00");
    expect(formatUtcTime(0)).toBe("1970-01-01 00:00");
  });

  it("says a time it cannot place as a dash, never as NaN", () => {
    expect(formatUtcTime(Number.NaN)).toBe("—");
    expect(formatUtcTime(Number.POSITIVE_INFINITY)).toBe("—");
    expect(formatUtcTime(Number.NEGATIVE_INFINITY)).toBe("—");
    // Past the last day a Date can hold (±8.64e15 ms).
    expect(formatUtcTime(1e16)).toBe("—");
  });
});

describe("a board message whose times cannot be placed", () => {
  it("still shows, with no machine time and no dash called UTC", () => {
    const page = mount(
      <ol>
        <BoardMessageEntry message={msg(1, { createdAtMs: Number.NaN, readAtMs: 1e16 })} />
        <BoardMessageEntry message={msg(2, { createdAtMs: 1e16 })} />
      </ol>,
    );
    const times = [...page.querySelectorAll("time")];
    expect(times.map((one) => one.textContent)).toEqual(["—", "—"]);
    expect(times.every((one) => !one.hasAttribute("datetime"))).toBe(true);
    expect(times.map((one) => one.getAttribute("title"))).toEqual(["Sent at an unknown time · read at an unknown time", "Sent at an unknown time"]);
    expect(page.querySelector("[data-id='m-1'] .board-message-status")?.getAttribute("title")).toBe("Read at an unknown time");
    expect(page.textContent).not.toContain("— UTC");
  });

  it("keeps the machine time and UTC words for a time it can place, the epoch included", () => {
    const page = mount(
      <ol>
        <BoardMessageEntry message={msg(1, { createdAtMs: 0, readAtMs: BASE })} />
      </ol>,
    );
    const time = page.querySelector("time");
    expect(time?.getAttribute("datetime")).toBe("1970-01-01T00:00:00.000Z");
    expect(time?.getAttribute("title")).toBe("Sent 1970-01-01 00:00 UTC · read 2026-12-09 14:00 UTC");
    expect(page.querySelector(".board-message-status")?.getAttribute("title")).toBe("Read 2026-12-09 14:00 UTC");
  });
});

describe("filtering board messages", () => {
  const of = (filters: Parameters<typeof filterBoardMessages>[1]) => filterBoardMessages(LOG, { order: "oldest", ...filters }).map((one) => one.id);

  it("narrows by delivery status", () => {
    expect(of({ status: "undelivered" })).toEqual(["m-3", "m-4", "m-6", "m-7", "m-8", "m-10"]);
    expect(of({ status: "read" })).toEqual(["m-1", "m-2", "m-5", "m-9"]);
    expect(of({ status: "unread" })).toEqual(["m-3", "m-10"]);
    expect(of({ status: "unreached" })).toEqual(["m-4"]);
    expect(of({ status: "withheld" })).toEqual(["m-6", "m-7", "m-8"]);
    expect(of({ status: "pending" })).toEqual(["m-6"]);
    expect(of({ status: "declined" })).toEqual(["m-8"]);
    expect(of({ status: "replaced" })).toEqual(["m-7"]);
    expect(of({ status: "all" })).toHaveLength(10);
  });

  it("narrows by member on either end, by task, and by kind", () => {
    expect(of({ member: "w2" })).toEqual(["m-5"]);
    expect(of({ member: "you" })).toEqual(["m-4"]);
    expect(of({ member: "counsel" })).toEqual(["m-6"]);
    expect(of({ task: "none" })).toEqual(["m-6"]);
    expect(of({ task: "T-2" })).toEqual(["m-5"]);
    expect(of({ task: "T-1" })).toEqual(["m-1", "m-2", "m-3", "m-4", "m-7", "m-8", "m-9"]);
    expect(of({ kind: "result" })).toEqual(["m-7", "m-9"]);
    expect(of({ kind: "nudge" })).toEqual(["m-8"]);
    expect(of({ member: "w1", kind: "result", status: "read" })).toEqual(["m-9"]);
  });

  it("searches number, words, names and task, trimmed and in any case", () => {
    expect(of({ query: "  PARSER  " })).toEqual(["m-1", "m-7", "m-9"]);
    expect(of({ query: "m-10" })).toEqual(["m-10"]);
    expect(of({ query: "lead1" })).toEqual(["m-10"]);
    expect(of({ query: "t-2" })).toEqual(["m-5"]);
    expect(of({ query: "   " })).toHaveLength(10);
  });

  it("orders newest first by default, and oldest first on asking, keeping the log's sequence", () => {
    const same = [msg(1, { createdAtMs: 5 }), msg(2, { createdAtMs: 5 }), msg(3, { createdAtMs: 5 })];
    expect(filterBoardMessages(same).map((one) => one.id)).toEqual(["m-3", "m-2", "m-1"]);
    expect(filterBoardMessages(same, { order: "oldest" }).map((one) => one.id)).toEqual(["m-1", "m-2", "m-3"]);
    expect(same.map((one) => one.id)).toEqual(["m-1", "m-2", "m-3"]);
  });

  it("knows when any filter narrows the list, the order aside", () => {
    expect(filtersActive(NO_FILTERS)).toBe(false);
    expect(filtersActive({ ...NO_FILTERS, order: "oldest" })).toBe(false);
    expect(filtersActive({ ...NO_FILTERS, query: "  " })).toBe(false);
    expect(filtersActive({ ...NO_FILTERS, kind: "task" })).toBe(true);
  });

  it("sorts task ids by their numbers", () => {
    expect(sortTaskIds(["T-10", "T-2", "T-1", "T-2", "X"])).toEqual(["T-1", "T-2", "T-10", "X"]);
    expect(compareTaskIds("T-9", "T-11")).toBeLessThan(0);
  });
});

// --- A task's thread in its drawer -------------------------------------------------------------

describe("a task's message thread in its drawer", () => {
  it("reads this task's page of the log and shows only its messages, oldest first, with how each stands", async () => {
    const host = makeHost();
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([task("T-1"), task("T-2")])} task={task("T-1")} onClose={() => undefined} onChanged={() => undefined} />);
    expect(page.querySelector("[data-section='discussion'] .drawer-hint")?.textContent).toBe("Reading messages…");
    await settle();

    expect(host.calls).toEqual([{ call: "logPage", task_id: "T-1", limit: LOG_PAGE_LIMIT }]);
    const section = page.querySelector("[data-section='discussion']")!;
    expect(section.querySelector(".drawer-section-head")?.textContent).toBe("Discussion");
    expect(section.hasAttribute("hidden")).toBe(false);
    expect(discussionCount(page)).toBe("7 messages");
    expect(section.querySelector(".thread-bar-hint")?.textContent).toContain("1 unreached");
    expect(ids(section)).toEqual(["m-1", "m-2", "m-3", "m-4", "m-7", "m-8", "m-9"]);
    expect(statuses(section)).toEqual(["read", "read", "unread", "unreached", "replaced", "declined", "read"]);
    expect([...section.querySelectorAll(".thread-status")].map((one) => one.textContent)).toEqual(["Read", "Read", "Unread", "Unreached", "Replaced", "Declined", "Read"]);
    // Every kind is on its entry; the thread names it when it is more than a note.
    expect([...section.querySelectorAll("li[data-id]")].map((one) => one.getAttribute("data-kind"))).toEqual(["task", "question", "answer", "note", "result", "nudge", "result"]);
    expect([...section.querySelectorAll(".thread-kind")].map((one) => one.textContent)).toEqual(["task", "question", "answer", "result", "reminder", "result"]);

    // Who spoke, to whom: the task's holder apart from those who coordinate it, and the person.
    const answer = section.querySelector("[data-id='m-3']")!;
    expect(answer.getAttribute("data-speaker")).toBe("chief");
    expect(answer.querySelector(".thread-author")?.textContent).toBe("@chief");
    expect(answer.querySelector(".thread-to")?.textContent).toBe("to @w1");
    expect(answer.querySelector(".thread-to")?.getAttribute("title")).toBe("chief → w1");
    expect(answer.querySelector(".thread-reply")?.textContent).toBe("reply to m-2");
    expect(answer.querySelector(".thread-id")?.textContent).toBe("m-3");
    expect(section.querySelector("[data-id='m-1'] .thread-reply")).toBeNull();
    expect(section.querySelector("[data-id='m-2']")?.getAttribute("data-speaker")).toBe("assignee");
    expect(section.querySelector("[data-id='m-2'] .thread-role")?.textContent).toMatch(/· assignee$/);
    expect(section.querySelector("[data-id='m-4']")?.getAttribute("data-speaker")).toBe("you");
    expect(section.querySelector("[data-id='m-4'] .thread-author")?.textContent).toBe("You");
    expect(section.querySelector("[data-id='m-8']")?.getAttribute("data-speaker")).toBe("board");
    // When it was sent, in local time; local and UTC, sent and read, when pointed at.
    const sent = BASE + 60_000;
    const read = BASE + 90_000;
    const time = section.querySelector("[data-id='m-1'] time");
    expect(time?.textContent).toBe(formatLocalTime(sent).slice(11));
    expect(time?.getAttribute("dateTime")).toBe(new Date(sent).toISOString());
    expect(time?.getAttribute("title")).toBe(`Sent ${formatLocalTime(sent)} local · 2026-12-09 14:01 UTC\nRead ${formatLocalTime(read)} local · 2026-12-09 14:01 UTC`);
    expect(section.querySelector("[data-id='m-1'] .thread-status")?.getAttribute("title")).toBe(`Read ${formatLocalTime(read)} local · 2026-12-09 14:01 UTC`);
    expect(section.querySelector("[data-id='m-3'] .thread-status")?.getAttribute("title")).toBe("Not read yet");
    // Links in its words are links; no task badge in a task's own thread.
    expect(section.querySelector("[data-id='m-2'] a.md-link")?.getAttribute("href")).toBe("https://example.com/spec");
    expect(section.querySelector(".board-message-task")).toBeNull();
    // Others' messages are not here.
    expect(page.textContent).not.toContain("Write docs");
    expect(page.textContent).not.toContain("Draft advice");
  });

  it("omits the discussion when the task has no messages", async () => {
    const host = makeHost();
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([task("T-3")])} task={task("T-3")} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    expect(page.querySelector("[data-section='discussion']")).toBeNull();
    expect(page.querySelector("[data-section='brief'] .drawer-text")?.textContent).toBe("Brief for T-3");
  });

  it("reads again when the board changes, keeping what it shows until the new answer comes", async () => {
    const host = makeHost();
    const one = task("T-1");
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one], 1)} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    expect(ids(page)).toHaveLength(7);

    host.setLog("defer");
    act(() => root?.render(<TaskDrawer bridge={host.bridge} board={makeBoard([one], 2)} task={one} onClose={() => undefined} onChanged={() => undefined} />));
    expect(host.logCalls()).toBe(2);
    // Still shown while the read is under way.
    expect(ids(page)).toHaveLength(7);
    expect(page.querySelector("[data-section='discussion']")?.getAttribute("aria-busy")).toBe("true");

    await act(async () => host.pending[0]?.resolve(answerLog([...LOG, msg(11, { body: "one more", readAtMs: BASE })])));
    await settle();
    expect(ids(page)).toHaveLength(8);
    expect(discussionCount(page)).toBe("8 messages");
  });

  it("says a failed read inside the thread only, and the task's buttons go on working", async () => {
    const host = makeHost({ log: "the board is busy" });
    const done = task("T-1", "done", { result: "it works" });
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([done])} task={done} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();

    const failed = page.querySelector("[data-section='discussion'] .drawer-thread-problem");
    expect(failed?.getAttribute("role")).toBe("alert");
    expect(failed?.textContent).toContain("Could not read the messages: the board is busy");
    expect(page.querySelector(".drawer-top .problem")).toBeNull();
    expect(page.querySelector("[data-section='result'] .drawer-text")?.textContent).toBe("it works");

    const accept = page.querySelector<HTMLButtonElement>("[data-accept] .primary-button");
    expect(accept?.disabled).toBe(false);
    await act(async () => accept?.click());
    expect(host.calls.some((one) => one.call === "taskAccept")).toBe(true);
    expect(page.querySelector(".drawer-top .problem")).toBeNull();

    // Trying again reads again, and an answer then shows the thread.
    host.setLog(LOG);
    await act(async () => button(page, "Try again")?.click());
    await settle();
    expect(page.querySelector(".drawer-thread-problem")).toBeNull();
    expect(ids(page)).toHaveLength(7);
  });

  it("keeps the thread shown when a later read fails, and says so beside it", async () => {
    const host = makeHost();
    const one = task("T-1");
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one], 1)} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    host.setLog("gone");
    act(() => root?.render(<TaskDrawer bridge={host.bridge} board={makeBoard([one], 2)} task={one} onClose={() => undefined} onChanged={() => undefined} />));
    await settle();
    expect(ids(page)).toHaveLength(7);
    expect(page.querySelector(".drawer-thread-problem")?.textContent).toContain("Could not refresh the messages: gone");
  });

  it("lets a stale answer that comes late land nowhere when the task is switched", async () => {
    const host = makeHost({ log: "defer" });
    const first = task("T-1");
    const second = task("T-2");
    const tasks = [first, second];
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard(tasks, 1)} task={first} onClose={() => undefined} onChanged={() => undefined} />);
    act(() => root?.render(<TaskDrawer bridge={host.bridge} board={makeBoard(tasks, 2)} task={second} onClose={() => undefined} onChanged={() => undefined} />));
    expect(host.pending).toHaveLength(2);

    // The newer read answers first; the older one comes after, with what was then the log.
    await act(async () => host.pending[1]?.resolve(answerLog([msg(5, { taskId: "T-2", body: "fresh" }), msg(6, { taskId: "T-2", body: "fresher" })])));
    await act(async () => host.pending[0]?.resolve(answerLog([msg(5, { taskId: "T-2", body: "stale" })])));
    await settle();
    expect(ids(page)).toEqual(["m-5", "m-6"]);
    expect(page.textContent).toContain("fresh");
    expect(page.textContent).not.toContain("stale");
  });

  it("opens the Team inbox narrowed to this task when asked, and offers it only when it can", async () => {
    const host = makeHost();
    const one = task("T-1");
    const opened: string[] = [];
    const page = mount(
      <TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} onOpenTeamInbox={(id) => opened.push(id)} />,
    );
    await settle();
    const header = page.querySelector("[data-section='discussion'] .drawer-section-bar")!;
    act(() => button(header, "Open in Team inbox")?.click());
    expect(opened).toEqual(["T-1"]);

    act(() => root?.render(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />));
    expect(button(page, "Open in Team inbox")).toBeUndefined();
  });
});

// --- A long thread, a page at a time --------------------------------------------------------------

describe("a fresh latest page over what is loaded", () => {
  const run = (from: number, to: number, over: Partial<MessageView> = {}) => Array.from({ length: to - from + 1 }, (_, at) => msg(from + at, over));
  const idsOf = (messages: MessageView[]) => messages.map((one) => one.id);

  it("keeps the earlier pages in front and takes the page's receipts for the messages it shares", () => {
    const merged = mergeLatestPage({ messages: run(1, 6), hasMore: true, extended: true }, [msg(4, { readAtMs: 9 }), ...run(5, 7)], false);
    expect(idsOf(merged.messages)).toEqual(["m-1", "m-2", "m-3", "m-4", "m-5", "m-6", "m-7"]);
    expect(merged.messages[3]?.readAtMs).toBe(9);
    // Whether more are older is the oldest page's word, not the latest's.
    expect(merged.hasMore).toBe(true);
    expect(merged.extended).toBe(true);
  });

  it("is the page alone when nothing earlier was loaded, nothing is shared, or it reaches back past all", () => {
    expect(mergeLatestPage({ messages: run(1, 3), hasMore: false, extended: false }, run(2, 4), true)).toEqual({ messages: run(2, 4), hasMore: true, extended: false });
    expect(mergeLatestPage({ messages: run(1, 3), hasMore: false, extended: true }, run(300, 302), true)).toEqual({ messages: run(300, 302), hasMore: true, extended: false });
    expect(mergeLatestPage({ messages: run(2, 3), hasMore: true, extended: true }, run(1, 4), false)).toEqual({ messages: run(1, 4), hasMore: false, extended: false });
  });
});

describe("a task's long thread, a page at a time", () => {
  const drawer = (host: ReturnType<typeof makeHost>, one: TaskView, change = 1) => (
    <TaskDrawer bridge={host.bridge} board={makeBoard([task("T-1"), task("T-2")], change)} task={one} onClose={() => undefined} onChanged={() => undefined} />
  );
  const more = (page: HTMLElement) => page.querySelector("[data-section='discussion'] .board-messages-more");

  it("can page back from a hidden result and keeps a later assignment even when it starts a page", async () => {
    const one = task("T-1", "done", { result: "Done" });
    const host = makeHost({ log: "defer" });
    const page = mount(drawer(host, one));
    await act(async () => host.pending[0]?.resolve(answerLog([msg(4, { kind: "result", body: "Done" })], true)));
    expect(ids(page)).toEqual([]);
    act(() => button(page, "Load earlier messages")?.click());
    expect(host.calls.at(-1)).toMatchObject({ call: "logPage", task_id: one.id, before_id: "m-4" });

    await act(async () => host.pending[1]?.resolve(answerLog([msg(3, { kind: "task", body: one.brief })], true)));
    expect(ids(page)).toEqual(["m-3"]);
    act(() => button(page, "Load earlier messages")?.click());
    expect(host.calls.at(-1)).toMatchObject({ call: "logPage", task_id: one.id, before_id: "m-3" });

    await act(async () => host.pending[2]?.resolve(answerLog([msg(1, { kind: "task", body: one.brief }), msg(2, { kind: "result", body: "Done" })])));
    expect(ids(page)).toEqual(["m-2", "m-3"]);
    expect(discussionCount(page)).toBe("2 messages");
    expect(more(page)).toBeNull();
  });

  it("reads only the task's latest page, says older ones are left, and puts them in front on asking", async () => {
    const long = longLog(250);
    const host = makeHost({ log: long });
    const page = mount(drawer(host, task("T-1")));
    await settle();
    expect(host.calls).toEqual([{ call: "logPage", task_id: "T-1", limit: LOG_PAGE_LIMIT }]);
    expect(discussionCount(page)).toBe("200+ messages");
    expect(ids(page)[0]).toBe("m-51");
    expect(ids(page).at(-1)).toBe("m-250");
    // The way to earlier messages is above the oldest-first thread.
    expect(more(page)?.getAttribute("data-at")).toBe("top");
    expect(more(page)?.nextElementSibling?.classList.contains("thread-day")).toBe(true);

    host.setLog("defer");
    act(() => button(page, "Load earlier messages")?.click());
    expect(host.calls.at(-1)).toEqual({ call: "logPage", task_id: "T-1", before_id: "m-51", limit: LOG_PAGE_LIMIT });
    expect(button(page, "Loading…")?.disabled).toBe(true);
    expect(host.pending).toHaveLength(1);

    await act(async () => host.pending[0]?.resolve(answerPage(long, host.pending[0]?.call)));
    await settle();
    expect(ids(page)).toEqual(long.map((one) => one.id));
    expect(discussionCount(page)).toBe("250 messages");
    expect(more(page)).toBeNull();
  });

  it("keeps the earlier pages when the board changes, the newer messages with fresh receipts", async () => {
    const host = makeHost({ log: longLog(250) });
    const one = task("T-1");
    const page = mount(drawer(host, one, 1));
    await settle();
    await act(async () => button(page, "Load earlier messages")?.click());
    await settle();
    expect(ids(page)).toHaveLength(250);
    expect(page.querySelector("[data-id='m-250']")?.getAttribute("data-delivery")).toBe("unread");

    // m-250 is read, and m-251 comes: the latest page now starts at m-52.
    host.setLog(longLog(251, 250));
    act(() => root?.render(drawer(host, one, 2)));
    await settle();
    expect(host.calls.at(-1)).toEqual({ call: "logPage", task_id: "T-1", limit: LOG_PAGE_LIMIT });
    expect(ids(page)).toEqual(longLog(251).map((each) => each.id));
    expect(page.querySelector("[data-id='m-250']")?.getAttribute("data-delivery")).toBe("read");
    expect(page.querySelector("[data-id='m-251']")?.getAttribute("data-delivery")).toBe("unread");
    expect(discussionCount(page)).toBe("251 messages");
    expect(more(page)).toBeNull();

    // More new messages than a page came since: nothing joins them up, so the latest page is all there is.
    host.setLog(longLog(500));
    act(() => root?.render(drawer(host, one, 3)));
    await settle();
    expect(ids(page)[0]).toBe("m-301");
    expect(ids(page)).toHaveLength(200);
    expect(discussionCount(page)).toBe("200+ messages");
    expect(button(page, "Load earlier messages")?.disabled).toBe(false);
  });

  it("joins an earlier page up with a newer latest page that landed while it was on its way", async () => {
    const host = makeHost({ log: longLog(250) });
    const one = task("T-1");
    const page = mount(drawer(host, one, 1));
    await settle();
    host.setLog("defer");
    act(() => button(page, "Load earlier messages")?.click());
    act(() => root?.render(drawer(host, one, 2)));
    expect(host.pending.map((each) => each.call)).toEqual([
      { call: "logPage", task_id: "T-1", before_id: "m-51", limit: LOG_PAGE_LIMIT },
      { call: "logPage", task_id: "T-1", limit: LOG_PAGE_LIMIT },
    ]);
    // m-251 came: the latest page lands first, then the earlier one.
    const newer = longLog(251);
    await act(async () => host.pending[1]?.resolve(answerPage(newer, host.pending[1]?.call)));
    await act(async () => host.pending[0]?.resolve(answerPage(newer, host.pending[0]?.call)));
    await settle();
    expect(ids(page)).toEqual(newer.map((each) => each.id));
    expect(discussionCount(page)).toBe("251 messages");
  });

  it("says an earlier page that failed beside its button, keeps the thread, and may be pressed again", async () => {
    const long = longLog(250);
    const host = makeHost({ log: long });
    const page = mount(drawer(host, task("T-1")));
    await settle();
    host.setLog("the board is busy");
    await act(async () => button(page, "Load earlier messages")?.click());
    await settle();
    expect(more(page)?.querySelector("[role='alert']")?.textContent).toBe("Could not load them: the board is busy");
    expect(ids(page)).toHaveLength(200);
    // Not a failed read of the thread itself.
    expect(page.querySelector(".drawer-thread-problem")).toBeNull();

    host.setLog(long);
    await act(async () => button(page, "Load earlier messages")?.click());
    await settle();
    expect(ids(page)).toHaveLength(250);
    expect(page.querySelector("[data-section='discussion'] [role='alert']")).toBeNull();
  });

  it("lets an earlier page still on its way land nowhere when another task is shown", async () => {
    // Odd messages are T-1's, even ones T-2's: 250 each.
    const long = longLog(500, 499, (n) => (n % 2 === 1 ? "T-1" : "T-2"));
    const host = makeHost({ log: long });
    const page = mount(drawer(host, task("T-1")));
    await settle();
    host.setLog("defer");
    act(() => button(page, "Load earlier messages")?.click());
    act(() => root?.render(drawer(host, task("T-2"))));
    expect(host.pending.map((one) => one.call)).toEqual([
      { call: "logPage", task_id: "T-1", before_id: "m-101", limit: LOG_PAGE_LIMIT },
      { call: "logPage", task_id: "T-2", limit: LOG_PAGE_LIMIT },
    ]);

    await act(async () => host.pending[1]?.resolve(answerPage(long, host.pending[1]?.call)));
    await act(async () => host.pending[0]?.resolve(answerPage(long, host.pending[0]?.call)));
    await settle();
    expect(ids(page)).toHaveLength(200);
    expect(ids(page).every((id) => Number(id?.slice(2)) % 2 === 0)).toBe(true);
    expect(discussionCount(page)).toBe("200+ messages");
    expect(button(page, "Load earlier messages")?.disabled).toBe(false);
  });

  it("lets an earlier page still on its way through the last bridge land nowhere, and asks the new bridge again", async () => {
    const long = longLog(250);
    const first = makeHost({ log: long });
    const next = makeHost({ log: long });
    const one = task("T-1");
    const page = mount(drawer(first, one));
    await settle();
    first.setLog("defer");
    act(() => button(page, "Load earlier messages")?.click());
    expect(button(page, "Loading…")?.disabled).toBe(true);
    expect(first.pending).toHaveLength(1);

    // The same task, through another bridge.
    act(() => root?.render(drawer(next, one)));
    await settle();
    expect(next.calls).toEqual([{ call: "logPage", task_id: "T-1", limit: LOG_PAGE_LIMIT }]);
    expect(button(page, "Load earlier messages")?.disabled).toBe(false);

    // The last bridge's answer comes late, one that would show if it landed.
    await act(async () => first.pending[0]?.resolve(answerLog([msg(7)], false)));
    await settle();
    expect(ids(page)).toHaveLength(200);
    expect(ids(page)[0]).toBe("m-51");
    expect(button(page, "Load earlier messages")?.disabled).toBe(false);

    await act(async () => button(page, "Load earlier messages")?.click());
    await settle();
    expect(next.calls.at(-1)).toEqual({ call: "logPage", task_id: "T-1", before_id: "m-51", limit: LOG_PAGE_LIMIT });
    expect(ids(page)).toEqual(long.map((each) => each.id));
  });
});

// --- The Team inbox ----------------------------------------------------------------------------

describe("the Team inbox", () => {
  const dialogOf = (page: HTMLElement) => page.querySelector("dialog")!;
  const select = (page: HTMLElement, label: string) => page.querySelector<HTMLSelectElement>(`select[aria-label='${label}']`);
  const count = (page: HTMLElement) => page.querySelector(".team-inbox-count")?.textContent;

  function open(host = makeHost(), extra: { initialTaskId?: string; onOpenTask?: (id: string) => void; board?: BoardView } = {}) {
    const board = extra.board ?? makeBoard([task("T-1"), task("T-2"), task("T-3")]);
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={board} initialTaskId={extra.initialTaskId} onOpenTask={extra.onOpenTask} onClose={() => undefined} />);
    return { page, host, board };
  }

  it("reads the whole board's page of the log, never the inbox, and shows every message newest first", async () => {
    const { page, host } = open();
    expect(page.querySelector(".team-inbox-empty")?.textContent).toBe("Reading…");
    await settle();
    expect(host.calls).toEqual([{ call: "logPage", limit: LOG_PAGE_LIMIT }]);
    expect(host.calls.some((one) => one.call === "inbox")).toBe(false);
    expect(dialogOf(page).querySelector("h2")?.textContent).toBe("Team inbox");
    // The search takes the keyboard as the dialog opens.
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Search messages");
    expect(dialogOf(page).querySelector(".dialog-help")?.textContent).toContain("marks nothing as read");
    expect(ids(page)).toEqual(["m-10", "m-9", "m-8", "m-7", "m-6", "m-5", "m-4", "m-3", "m-2", "m-1"]);
    expect(count(page)).toBe("10 of 10 messages");
    expect([...page.querySelectorAll(".team-inbox-chip")].map((one) => one.textContent)).toEqual(["2 unread", "1 unreached", "3 withheld"]);

    act(() => button(page, "Newest first")?.click());
    expect(ids(page)).toEqual(["m-1", "m-2", "m-3", "m-4", "m-5", "m-6", "m-7", "m-8", "m-9", "m-10"]);
    expect(button(page, "Oldest first")).toBeDefined();
  });

  it("filters by every status", async () => {
    const { page } = open();
    await settle();
    const statusSelect = select(page, "Filter by status");
    expect([...statusSelect!.options].map((one) => one.textContent)).toEqual([
      "All statuses",
      "Not read / withheld",
      "Read",
      "Unread",
      "Unreached",
      "Withheld (all)",
      "Pending approval",
      "Declined",
      "Replaced",
    ]);
    const cases: Array<[string, string[]]> = [
      ["undelivered", ["m-10", "m-8", "m-7", "m-6", "m-4", "m-3"]],
      ["read", ["m-9", "m-5", "m-2", "m-1"]],
      ["unread", ["m-10", "m-3"]],
      ["unreached", ["m-4"]],
      ["withheld", ["m-8", "m-7", "m-6"]],
      ["pending", ["m-6"]],
      ["declined", ["m-8"]],
      ["replaced", ["m-7"]],
    ];
    for (const [value, expected] of cases) {
      choose(statusSelect, value);
      expect(ids(page), value).toEqual(expected);
    }
    expect(count(page)).toBe("1 of 10 messages");
    // A narrowing select is lit.
    expect(statusSelect?.closest(".team-inbox-field")?.getAttribute("data-active")).toBe("true");
  });

  it("filters by member, task, kind and words, and clears them", async () => {
    const { page } = open();
    await settle();
    const clear = () => [...page.querySelectorAll<HTMLButtonElement>(".team-inbox-filter-row button")].find((one) => one.textContent === "Clear filters")!;
    expect(clear().disabled).toBe(true);

    const members = [...select(page, "Filter by member")!.options].map((one) => one.value);
    expect(members).toEqual(["all", "board", "chief", "counsel", "lead1", "w1", "w2", "you"]);
    choose(select(page, "Filter by member"), "w2");
    expect(ids(page)).toEqual(["m-5"]);
    expect(clear().disabled).toBe(false);
    choose(select(page, "Filter by member"), "all");

    const taskOptions = [...select(page, "Filter by task")!.options].map((one) => one.textContent);
    expect(taskOptions).toEqual(["All tasks", "No task", "T-1 · Title of T-1", "T-2 · Title of T-2", "T-3 · Title of T-3", "T-10"]);
    choose(select(page, "Filter by task"), "none");
    expect(ids(page)).toEqual(["m-6"]);
    choose(select(page, "Filter by task"), "T-2");
    expect(ids(page)).toEqual(["m-5"]);
    choose(select(page, "Filter by task"), "all");

    expect([...select(page, "Filter by kind")!.options].map((one) => one.textContent)).toEqual(["All kinds", "task", "result", "question", "answer", "note", "reminder", "hand-over"]);
    choose(select(page, "Filter by kind"), "handover");
    expect(ids(page)).toEqual(["m-10"]);
    choose(select(page, "Filter by kind"), "all");

    type(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']"), "PARSER");
    expect(ids(page)).toEqual(["m-9", "m-7", "m-1"]);
    choose(select(page, "Filter by status"), "read");
    expect(ids(page)).toEqual(["m-9", "m-1"]);

    type(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']"), "nothing like this");
    expect(page.querySelector(".team-inbox-empty p")?.textContent).toBe("No messages match these filters.");
    act(() => clear().click());
    expect(ids(page)).toHaveLength(10);
    expect(select(page, "Filter by status")?.value).toBe("all");
    expect(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']")?.value).toBe("");
    expect(clear().disabled).toBe(true);
  });

  it("narrows by a status from its count, and back", async () => {
    const { page } = open();
    await settle();
    const chip = () => [...page.querySelectorAll<HTMLButtonElement>(".team-inbox-chip")].find((one) => one.textContent === "1 unreached")!;
    act(() => chip().click());
    expect(ids(page)).toEqual(["m-4"]);
    expect(chip().getAttribute("aria-pressed")).toBe("true");
    expect(select(page, "Filter by status")?.value).toBe("unreached");
    act(() => chip().click());
    expect(ids(page)).toHaveLength(10);
  });

  it("opens narrowed to a task, and holds that pick while the log is still being read", async () => {
    const host = makeHost({ log: "defer" });
    const { page } = open(host, { initialTaskId: "T-1" });
    expect(select(page, "Filter by task")?.value).toBe("T-1");
    await act(async () => host.pending[0]?.resolve(answerLog(LOG)));
    await settle();
    expect(select(page, "Filter by task")?.value).toBe("T-1");
    expect(ids(page)).toEqual(["m-9", "m-8", "m-7", "m-4", "m-3", "m-2", "m-1"]);
    expect(count(page)).toBe("7 of 10 messages");
  });

  it("keeps a task gone from the board pickable when opened narrowed to it", async () => {
    const { page } = open(makeHost({ log: [] }), { initialTaskId: "T-99" });
    await settle();
    expect(select(page, "Filter by task")?.value).toBe("T-99");
    expect(page.querySelector(".team-inbox-empty")?.textContent).toBe("No messages on this board yet.");
  });

  it("opens a task still on the board from its badge, and only names one that is gone", async () => {
    const opened: string[] = [];
    const { page } = open(makeHost(), { onOpenTask: (id) => opened.push(id) });
    await settle();
    const live = page.querySelector<HTMLButtonElement>("[data-id='m-5'] button.board-message-task");
    expect(live?.textContent).toBe("T-2");
    act(() => live?.click());
    expect(opened).toEqual(["T-2"]);

    const gone = page.querySelector("[data-id='m-10'] .board-message-task");
    expect(gone?.tagName).toBe("SPAN");
    expect(gone?.getAttribute("data-gone")).toBe("true");
    expect(gone?.textContent).toBe("T-10");
    // A message with no task has no badge.
    expect(page.querySelector("[data-id='m-6'] .board-message-task")).toBeNull();
  });

  it("reads again on Refresh and when the board changes", async () => {
    const host = makeHost();
    const board = makeBoard([task("T-1")], 1);
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={board} onClose={() => undefined} />);
    await settle();
    expect(host.logCalls()).toBe(1);

    host.setLog([...LOG, msg(11, { taskId: null, body: "newer" })]);
    await act(async () => button(page, "Refresh")?.click());
    await settle();
    expect(host.logCalls()).toBe(2);
    expect(ids(page)[0]).toBe("m-11");

    host.setLog([msg(12, { body: "only this" })]);
    act(() => root?.render(<TeamInboxDialog bridge={host.bridge} board={{ ...board, change: 2 }} onClose={() => undefined} />));
    await settle();
    expect(host.logCalls()).toBe(3);
    expect(ids(page)).toEqual(["m-12"]);
    expect(host.calls.every((one) => one.call === "logPage" && one.task_id === undefined && one.before_id === undefined)).toBe(true);
  });

  it("keeps its filters while its key stands, and starts afresh under a new project's key", async () => {
    const host = makeHost();
    const board = makeBoard([task("T-1"), task("T-2")]);
    const other: BoardView = { ...makeBoard([task("T-1")], 5), project: { slug: "q", name: "Other", dir: "/q", description: null, paused: false } };
    const draw = (shown: BoardView, initialTaskId?: string) => (
      <TeamInboxDialog key={`${shown.project.slug}:${initialTaskId ?? ""}`} bridge={host.bridge} board={shown} initialTaskId={initialTaskId} onClose={() => undefined} />
    );
    const page = mount(draw(board, "T-1"));
    await settle();
    choose(select(page, "Filter by member"), "w2");
    type(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']"), "docs");

    // The same key, a newer board: what was picked stays.
    act(() => root?.render(draw({ ...board, change: 2 }, "T-1")));
    await settle();
    expect(select(page, "Filter by member")?.value).toBe("w2");
    expect(select(page, "Filter by task")?.value).toBe("T-1");

    // Another project's key: nothing of the last project's picks is carried over.
    act(() => root?.render(draw(other)));
    await settle();
    expect(select(page, "Filter by member")?.value).toBe("all");
    expect(select(page, "Filter by task")?.value).toBe("all");
    expect(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']")?.value).toBe("");
    expect(ids(page)).toHaveLength(10);
  });

  it("says why it could not read, and what it holds when only a refresh failed", async () => {
    const host = makeHost({ log: "no board" });
    const { page } = open(host);
    await settle();
    expect(page.querySelector(".team-inbox-list [role='alert']")?.textContent).toBe("Could not read the board's messages: no board");
    expect(page.querySelector(".board-message")).toBeNull();

    host.setLog(LOG);
    await act(async () => button(page, "Refresh")?.click());
    await settle();
    expect(ids(page)).toHaveLength(10);
    host.setLog("flaky");
    await act(async () => button(page, "Refresh")?.click());
    await settle();
    expect(ids(page)).toHaveLength(10);
    expect(page.querySelector(".team-inbox-list [role='alert']")?.textContent).toBe("Could not refresh the messages: flaky");
  });
});

describe("the Team inbox over a long log", () => {
  const count = (page: HTMLElement) => page.querySelector(".team-inbox-count")?.textContent;
  const list = (page: HTMLElement) => page.querySelector(".team-inbox-list")!;
  const partial = (page: HTMLElement) => page.querySelector(".team-inbox-partial");

  it("reads the whole board's latest page even narrowed to a task, and loads older ones where the list goes back in time", async () => {
    // m-1 to m-100 are T-1's, m-101 to m-230 T-2's.
    const long = longLog(230, 229, (n) => (n <= 100 ? "T-1" : "T-2"));
    const host = makeHost({ log: long });
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={makeBoard([task("T-1"), task("T-2")])} initialTaskId="T-1" onClose={() => undefined} />);
    await settle();
    expect(host.calls).toEqual([{ call: "logPage", limit: LOG_PAGE_LIMIT }]);
    // The latest page is m-31 to m-230: 70 of them T-1's.
    expect(count(page)).toBe("70 of 200+ messages");
    expect(partial(page)?.textContent).toBe("Filters and counts cover loaded messages only");
    // Newest first, older ones come last; oldest first, they come first.
    expect(list(page).lastElementChild?.getAttribute("data-at")).toBe("bottom");
    expect(list(page).lastElementChild?.textContent).toBe("Load older messages");
    act(() => button(page, "Newest first")?.click());
    expect(list(page).firstElementChild?.getAttribute("data-at")).toBe("top");
    expect(list(page).lastElementChild?.classList.contains("board-messages")).toBe(true);
    act(() => button(page, "Oldest first")?.click());

    // Narrowed past what is loaded (T-1's m-12 is older), it still offers the older ones.
    type(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']"), "body 12");
    expect(page.querySelector(".team-inbox-empty p")?.textContent).toBe("No loaded messages match these filters.");
    expect(button(page, "Load older messages")).toBeDefined();
    type(page.querySelector<HTMLInputElement>("input[aria-label='Search messages']"), "");

    host.setLog("defer");
    act(() => button(page, "Load older messages")?.click());
    expect(host.calls.at(-1)).toEqual({ call: "logPage", before_id: "m-31", limit: LOG_PAGE_LIMIT });
    expect(button(page, "Loading…")?.disabled).toBe(true);
    await act(async () => host.pending[0]?.resolve(answerPage(long, host.pending[0]?.call)));
    await settle();
    expect(count(page)).toBe("100 of 230 messages");
    expect(ids(page)[0]).toBe("m-100");
    expect(ids(page).at(-1)).toBe("m-1");
    expect(partial(page)).toBeNull();
    expect(button(page, "Load older messages")).toBeUndefined();
  });

  it("lets an older page still on its way land nowhere when another project is shown", async () => {
    const long = longLog(230);
    const host = makeHost({ log: long });
    const other: BoardView = { ...makeBoard([task("T-1")], 5), project: { slug: "q", name: "Other", dir: "/q", description: null, paused: false } };
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={makeBoard([task("T-1")])} onClose={() => undefined} />);
    await settle();
    host.setLog("defer");
    act(() => button(page, "Load older messages")?.click());
    act(() => root?.render(<TeamInboxDialog bridge={host.bridge} board={other} onClose={() => undefined} />));
    expect(host.pending.map((one) => one.call)).toEqual([
      { call: "logPage", before_id: "m-31", limit: LOG_PAGE_LIMIT },
      { call: "logPage", limit: LOG_PAGE_LIMIT },
    ]);

    // The other project's short log lands first; the last project's older page after it.
    await act(async () => host.pending[1]?.resolve(answerLog([msg(1, { body: "q's only" })])));
    await act(async () => host.pending[0]?.resolve(answerPage(long, host.pending[0]?.call)));
    await settle();
    expect(ids(page)).toEqual(["m-1"]);
    expect(page.textContent).toContain("q's only");
    expect(count(page)).toBe("1 of 1 messages");
    expect(button(page, "Load older messages")).toBeUndefined();
    expect(button(page, "Loading…")).toBeUndefined();
  });
});

// --- The top bar -------------------------------------------------------------------------------

describe("the Team inbox on the top bar", () => {
  it("sits beside the person's own Inbox and opens over the board without reading the inbox", async () => {
    const current = makeBoard([task("T-1"), task("T-2")]);
    const calls: BoardCall[] = [];
    const state: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.13", since: 1 };
    const link: Link = {
      state: () => state,
      onState: () => () => undefined,
      onEvent: (_fn: (event: HostEvent) => void) => () => undefined,
      request: async (request: HostRequest): Promise<HostResponse> => {
        if (request.op !== "board") return { kind: "ok" };
        calls.push(request.call);
        if (request.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [current.project] } };
        if (request.call.call === "show") return { kind: "board", reply: { reply: "board", board: current } };
        if (request.call.call === "logPage") return answerPage(LOG, request.call);
        return { kind: "ok" };
      },
    };
    const page = mount(<App link={link} />);
    await settle();
    await settle();

    const bar = page.querySelector(".command-bar")!;
    const words = [...bar.querySelectorAll("button")].map((one) => one.textContent?.trim());
    const inboxAt = words.indexOf("Inbox");
    expect(inboxAt).toBeGreaterThanOrEqual(0);
    expect(words[inboxAt + 1]).toBe("Team inbox");

    await act(async () => button(bar, "Team inbox")?.click());
    await settle();
    const dialog = page.querySelector("dialog");
    expect(dialog?.querySelector("h2")?.textContent).toBe("Team inbox");
    expect(ids(dialog!)).toHaveLength(10);
    expect(calls.some((one) => one.call === "inbox")).toBe(false);

    // A badge opens its task's drawer, and the dialog goes.
    await act(async () => dialog?.querySelector<HTMLButtonElement>("[data-id='m-5'] button.board-message-task")?.click());
    await settle();
    expect(page.querySelector("dialog")).toBeNull();
    expect(page.querySelector(".drawer")?.getAttribute("aria-label")).toBe("Task T-2");

    // From the drawer, the Team inbox opens narrowed to that task.
    await act(async () => button(page.querySelector(".drawer")!, "Open in Team inbox")?.click());
    await settle();
    expect(page.querySelector<HTMLSelectElement>("dialog select[aria-label='Filter by task']")?.value).toBe("T-2");
    expect(ids(page.querySelector("dialog")!)).toEqual(["m-5"]);
  });
});

// --- When the shown project goes away ----------------------------------------------------------

describe("the shown project removed from elsewhere", () => {
  it("shows the next project with neither the gone project's task drawer nor its Team inbox", async () => {
    const proj = (slug: string): BoardView["project"] => ({ slug, name: slug.toUpperCase(), dir: `/${slug}`, description: null, paused: false });
    const boards: Record<string, BoardView> = {
      p: { ...makeBoard([task("T-1"), task("T-2")]), project: proj("p") },
      // The next project has a task of the same number: a drawer left open would show it.
      q: { ...makeBoard([task("T-1"), task("T-2")], 7), project: proj("q") },
    };
    let listed = ["p", "q"];
    const listeners = new Set<(event: HostEvent) => void>();
    const state: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.14", since: 1 };
    const link: Link = {
      state: () => state,
      onState: () => () => undefined,
      onEvent: (fn: (event: HostEvent) => void) => {
        listeners.add(fn);
        return () => listeners.delete(fn);
      },
      request: async (request: HostRequest): Promise<HostResponse> => {
        if (request.op !== "board") return { kind: "ok" };
        if (request.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: listed.map((slug) => boards[slug]!.project) } };
        if (request.call.call === "show") {
          const shown = request.project ? boards[request.project] : undefined;
          return shown ? { kind: "board", reply: { reply: "board", board: shown } } : { kind: "error", code: "refused", message: "no such project" };
        }
        if (request.call.call === "logPage") return answerPage(LOG, request.call);
        return { kind: "ok" };
      },
    };
    const page = mount(<App link={link} />);
    await settle();
    await settle();
    const current = () => page.querySelector(".project-select[aria-current='true']")?.closest(".project")?.getAttribute("data-slug");
    expect(current()).toBe("p");

    // On p: a task's drawer, and the Team inbox opened from it.
    await act(async () => button(page.querySelector(".command-bar")!, "Team inbox")?.click());
    await settle();
    await act(async () => page.querySelector<HTMLButtonElement>("dialog [data-id='m-5'] button.board-message-task")?.click());
    await settle();
    expect(page.querySelector(".drawer")?.getAttribute("aria-label")).toBe("Task T-2");
    await act(async () => button(page.querySelector(".drawer")!, "Open in Team inbox")?.click());
    await settle();
    expect(page.querySelector<HTMLSelectElement>("dialog select[aria-label='Filter by task']")?.value).toBe("T-2");

    // p is removed elsewhere; the host says the list changed.
    listed = ["q"];
    await act(async () => {
      for (const fn of listeners) fn({ event: "boardChanged", project: "q", change: 8, listed: true });
    });
    await settle();
    await settle();
    expect(current()).toBe("q");
    expect(page.querySelector(".drawer")).toBeNull();
    expect(page.querySelector("dialog")).toBeNull();

    // The top bar goes on working on the project now shown, its Team inbox opening afresh.
    await act(async () => button(page.querySelector(".command-bar")!, "Team inbox")?.click());
    await settle();
    expect(page.querySelector<HTMLSelectElement>("dialog select[aria-label='Filter by task']")?.value).toBe("all");
  });
});

describe("the last project removed from elsewhere", () => {
  const proj = (slug: string): BoardView["project"] => ({ slug, name: slug.toUpperCase(), dir: `/${slug}`, description: null, paused: false });

  /** A host whose project list the test sets, telling the window when it changes; it starts projects too. */
  function hostWith(first: string[]) {
    let listed = first;
    const listeners = new Set<(event: HostEvent) => void>();
    const shown: Array<string | null> = [];
    const state: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.16", since: 1 };
    const link: Link = {
      state: () => state,
      onState: () => () => undefined,
      onEvent: (fn: (event: HostEvent) => void) => {
        listeners.add(fn);
        return () => listeners.delete(fn);
      },
      request: async (request: HostRequest): Promise<HostResponse> => {
        if (request.op !== "board") return { kind: "ok" };
        const call = request.call;
        if (call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: listed.map(proj) } };
        if (call.call === "show") {
          shown.push(request.project);
          return { kind: "board", reply: { reply: "board", board: { ...makeBoard([task("T-1"), task("T-2")]), project: proj(request.project ?? "?") } } };
        }
        if (call.call === "logPage") return answerPage(LOG, call);
        if (call.call === "ruleSetsList") {
          return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
        }
        if (call.call === "harnesses") {
          return { kind: "board", reply: { reply: "harnesses", harnesses: [{ id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false }] } };
        }
        if (call.call === "models") {
          return {
            kind: "board",
            reply: {
              reply: "models",
              harness: "pi",
              listing: { models: [{ id: "luna", provider: "openai", label: "Luna", efforts: [], markedDefault: true }], readAt: 1, freshness: { state: "fresh" }, how: "pi --mode rpc" },
              read: "r.1",
            },
          };
        }
        if (call.call === "projectStart") {
          return { kind: "board", reply: { reply: "projectStarted", project: proj("fresh"), chief_failed: null, not_started: [] } };
        }
        return { kind: "ok" };
      },
    };
    // The list changed: said of no project shown, whose board would then be asked for until it reached the change.
    const relist = async (next: string[]) => {
      listed = next;
      await act(async () => {
        for (const fn of listeners) fn({ event: "boardChanged", project: "elsewhere", change: 9, listed: true });
      });
      await settle();
      await settle();
    };
    return { link, relist, shown };
  }

  const heading = (page: HTMLElement) => page.querySelector(".command-bar h1")?.textContent;
  const bar = (page: HTMLElement) => page.querySelector(".command-bar")!;

  /** Opens T-2's drawer from the Team inbox's badge. */
  async function openDrawer(page: HTMLElement) {
    await act(async () => button(bar(page), "Team inbox")?.click());
    await settle();
    await act(async () => page.querySelector<HTMLButtonElement>("dialog [data-id='m-5'] button.board-message-task")?.click());
    await settle();
    expect(page.querySelector(".drawer")?.getAttribute("aria-label")).toBe("Task T-2");
  }

  it("shows no project, with neither its task drawer nor its Team inbox", async () => {
    const host = hostWith(["p"]);
    const page = mount(<App link={host.link} />);
    await settle();
    await settle();
    expect(heading(page)).toBe("P");
    await openDrawer(page);
    await act(async () => button(page.querySelector(".drawer")!, "Open in Team inbox")?.click());
    await settle();
    expect(page.querySelector("dialog h2")?.textContent).toBe("Team inbox");

    await host.relist([]);
    expect(heading(page)).toBe("No project");
    expect(page.querySelector(".drawer")).toBeNull();
    expect(page.querySelector("dialog")).toBeNull();
    expect(button(bar(page), "Team inbox")?.disabled).toBe(true);
  });

  it("keeps the window's own dialog open as its task drawer goes", async () => {
    const host = hostWith(["p"]);
    const page = mount(<App link={host.link} />);
    await settle();
    await settle();
    await openDrawer(page);
    await act(async () => button(bar(page), "New project")?.click());
    await settle();
    expect(page.querySelector("dialog h2")?.textContent).toBe("New project");

    await host.relist([]);
    expect(heading(page)).toBe("No project");
    expect(page.querySelector(".drawer")).toBeNull();
    expect(page.querySelector("dialog h2")?.textContent).toBe("New project");
  });

  it("closes a project's menu when that project goes, shown or not, and keeps it open while it stays", async () => {
    const host = hostWith(["p", "q", "r"]);
    const page = mount(<App link={host.link} />);
    await settle();
    await settle();
    expect(heading(page)).toBe("P");
    const openMenu = (slug: string) =>
      act(() => {
        page.querySelector(`.project[data-slug='${slug}']`)?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10 }));
      });
    const menuOf = () => page.querySelector(".project-menu")?.getAttribute("aria-label") ?? null;

    // q's menu, not the shown project's: another project going leaves it open.
    openMenu("q");
    expect(menuOf()).toBe("Q");
    await host.relist(["p", "q"]);
    expect(menuOf()).toBe("Q");
    // q goes: its menu with it.
    await host.relist(["p"]);
    expect(menuOf()).toBeNull();

    // The shown project's menu goes with it too.
    openMenu("p");
    expect(menuOf()).toBe("P");
    await host.relist([]);
    expect(heading(page)).toBe("No project");
    expect(menuOf()).toBeNull();
  });

  it("keeps a project only just started that the list has yet to name, and lets it go once named and removed", async () => {
    const host = hostWith([]);
    const page = mount(<App link={host.link} />);
    await settle();
    await settle();
    expect(heading(page)).toBe("No project");
    expect(button(bar(page), "Team inbox")?.disabled).toBe(true);

    await act(async () => button(bar(page), "New project")?.click());
    await settle();
    const dialog = page.querySelector("dialog")!;
    const directory = dialog.querySelector<HTMLInputElement>("input[name='directory']");
    type(directory, "/fresh");
    choose(dialog.querySelector<HTMLSelectElement>("select[aria-label='Harness for the Chief']"), "pi");
    await settle();
    await act(async () => button(dialog, "Start project")?.click());
    await settle();
    await settle();
    expect(host.shown).toContain("fresh");
    expect(button(bar(page), "Team inbox")?.disabled).toBe(false);

    // The list is read again before it names the new project: the project stays shown.
    await host.relist([]);
    expect(button(bar(page), "Team inbox")?.disabled).toBe(false);

    await host.relist(["fresh"]);
    expect(heading(page)).toBe("FRESH");
    await host.relist([]);
    expect(heading(page)).toBe("No project");
    expect(button(bar(page), "Team inbox")?.disabled).toBe(true);
  });
});

// --- The preview's made-up host ----------------------------------------------------------------

describe("the standalone preview's made-up host", () => {
  it("answers logPage with all its board's messages, oldest first, every delivery status among them", async () => {
    const { FIXTURE_BOARD, fixtureLink } = await import("../host/fixture");
    const answer = await fixtureLink().request({ op: "board", member: null, project: FIXTURE_BOARD.project.slug, call: { call: "logPage", limit: LOG_PAGE_LIMIT }, session: null });
    expect(answer.kind).toBe("board");
    if (answer.kind !== "board" || answer.reply.reply !== "logPage") throw new Error("no log");
    // The whole board fits in one page: nothing older is left.
    expect(answer.reply.has_more).toBe(false);
    const messages = answer.reply.messages;
    expect(messages.length).toBeGreaterThan(3);
    // Oldest first, by number and time alike.
    const numbers = messages.map((one) => Number(one.id.slice(2)));
    expect(numbers).toEqual([...numbers].sort((a, b) => a - b));
    expect(messages.map((one) => one.createdAtMs)).toEqual([...messages.map((one) => one.createdAtMs)].sort((a, b) => a - b));
    expect(messages.every((one) => one.createdAtMs > 0)).toBe(true);
    // Every status the screens show.
    const shown = new Set(messages.map(deliveryStatusOf));
    for (const status of ["read", "unread", "unreached", "pending"] as const) expect(shown, status).toContain(status);
    // A turn and its answer.
    const answered = messages.find((one) => one.replyTo !== null);
    expect(messages.some((one) => one.id === answered?.replyTo)).toBe(true);
    // Only the made-up team and its tasks, and the inbox's own question to you is among them.
    const names = new Set([...FIXTURE_BOARD.members.map((one) => one.name), "you", "board"]);
    expect(messages.every((one) => names.has(one.from) && names.has(one.to))).toBe(true);
    const tasks = new Set(FIXTURE_BOARD.tasks.map((one) => one.id));
    expect(messages.every((one) => one.taskId === null || tasks.has(one.taskId))).toBe(true);
    expect(messages.find((one) => one.id === "m-11")).toMatchObject({ from: "chief", to: "you", taskId: "T-6", kind: "question" });
    // Its numbers agree with the board's own unread counts.
    const unreadTo = (name: string) => messages.filter((one) => one.to === name && ["unread", "unreached"].includes(deliveryStatusOf(one))).length;
    expect(unreadTo("you")).toBe(FIXTURE_BOARD.unreadForYou);
    expect(unreadTo("w1")).toBe(FIXTURE_BOARD.members.find((one) => one.name === "w1")?.unread);
  });

  it("answers logPage a page at a time, for a task or the whole board, as the host does", async () => {
    const { FIXTURE_BOARD, fixtureLink } = await import("../host/fixture");
    const link = fixtureLink();
    const page = async (call: Omit<LogPageCall, "call">) => {
      const answer = await link.request({ op: "board", member: null, project: FIXTURE_BOARD.project.slug, call: { call: "logPage", ...call }, session: null });
      if (answer.kind !== "board" || answer.reply.reply !== "logPage") throw new Error("no page");
      return { ids: answer.reply.messages.map((one) => one.id), more: answer.reply.has_more, tasks: new Set(answer.reply.messages.map((one) => one.taskId)) };
    };
    // Every message on the made-up board, oldest first.
    const all = Array.from({ length: 12 }, (_, at) => `m-${at + 1}`);

    // The whole board in one page, as the screens ask for it.
    expect(await page({ limit: LOG_PAGE_LIMIT })).toMatchObject({ ids: all, more: false });
    // None or 0 asks for the host's own 200.
    expect(await page({})).toMatchObject({ ids: all, more: false });
    expect(await page({ limit: 0 })).toMatchObject({ ids: all, more: false });

    // One task's, the latest first, then those before.
    const t4 = await page({ task_id: "T-4" });
    expect(t4.tasks).toEqual(new Set(["T-4"]));
    expect(t4.ids).toEqual(["m-4", "m-5", "m-6", "m-8", "m-10", "m-12"]);
    expect(await page({ task_id: "T-4", limit: 2 })).toMatchObject({ ids: ["m-10", "m-12"], more: true });
    expect(await page({ task_id: "T-4", before_id: "m-10", limit: 2 })).toMatchObject({ ids: ["m-6", "m-8"], more: true });
    expect(await page({ task_id: "T-4", before_id: "m-6", limit: 2 })).toMatchObject({ ids: ["m-4", "m-5"], more: false });
    // The whole board's, before a message.
    expect(await page({ before_id: "m-3", limit: 5 })).toMatchObject({ ids: ["m-1", "m-2"], more: false });
    expect(await page({ before_id: "m-12", limit: 3 })).toMatchObject({ ids: ["m-9", "m-10", "m-11"], more: true });
    // A task with no messages.
    expect(await page({ task_id: "T-7" })).toMatchObject({ ids: [], more: false });
  });

  it("handles counselCopy cleanly in the standalone preview host", async () => {
    const { FIXTURE_BOARD, fixtureLink } = await import("../host/fixture");
    const link = fixtureLink();
    const ok = await link.request({
      op: "board",
      member: null,
      project: FIXTURE_BOARD.project.slug,
      call: { call: "counselCopy", to: "counsel2", body: "  Key excerpt  ", source: "m-4 (chief -> w1)" },
      session: null,
    });
    expect(ok.kind).toBe("board");
    if (ok.kind !== "board" || ok.reply.reply !== "message") throw new Error("expected message reply");
    expect(ok.reply.message).toMatchObject({
      from: "you",
      to: "counsel2",
      kind: "note",
      body: "[Copy shared by the user — m-4 (chief -> w1)]\n\nKey excerpt",
    });

    const empty = await link.request({
      op: "board",
      member: null,
      project: FIXTURE_BOARD.project.slug,
      call: { call: "counselCopy", to: "counsel2", body: "   " },
      session: null,
    });
    expect(empty.kind).toBe("error");
  });
});

describe("copying a board message to Counsel from Team inbox (ITCS-03)", () => {
  const counsel1 = member("counsel", { role: "counsel", harness: "claude", model: "opus" });
  const counsel2 = member("counsel2", { role: "counsel", harness: "codex", model: "gpt-5" });

  it("opens preview and sends counselCopy on non-withheld messages, and never shows Copy to Counsel on withheld drafts", async () => {
    const host = makeHost({
      log: [
        ...LOG,
        msg(11, { from: "counsel", fromRole: "counsel", to: "chief", taskId: null, kind: "note", body: "Approved counsel note", readAtMs: BASE + 800_000 }),
      ],
    });
    const board = makeBoard(
      [task("T-1"), task("T-2")],
      1,
      [member("chief", { role: "chief" }), member("w1"), member("w2"), counsel1, counsel2],
    );
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={board} onClose={() => undefined} />);
    await settle();

    // Withheld messages (pending m-6, replaced m-7, declined m-8) MUST NOT offer Copy to Counsel
    expect(page.querySelector("[data-id='m-6'] .board-message-copy")).toBeNull();
    expect(page.querySelector("[data-id='m-7'] .board-message-copy")).toBeNull();
    expect(page.querySelector("[data-id='m-8'] .board-message-copy")).toBeNull();

    // Non-withheld board message m-1 (chief -> w1) offers Copy to Counsel…
    const copyM1 = page.querySelector<HTMLButtonElement>("[data-id='m-1'] .board-message-copy")!;
    expect(copyM1.textContent).toBe("Copy to Counsel…");

    act(() => copyM1.click());
    const form = page.querySelector(".counsel-copy-form")!;
    expect(form).not.toBeNull();
    const targetSelect = form.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect([...targetSelect.options].map((o) => o.value)).toEqual(["counsel", "counsel2"]);
    expect(form.querySelector<HTMLTextAreaElement>("textarea[aria-label='Snippet to copy']")?.value).toBe("Build the parser");
    expect(form.querySelector(".counsel-copy-preview")?.textContent).toBe(
      "[Copy shared by the user — m-1 (chief -> w1)]\n\nBuild the parser",
    );

    choose(targetSelect, "counsel2");
    expect(form.querySelector(".counsel-copy-isolation")?.textContent).toBe(
      "Sends only this copy from you to @counsel2. Does not grant access to other Counsel histories or drafts.",
    );

    await act(async () => button(form, "Send copy")?.click());
    expect(host.calls.filter((c) => c.call === "counselCopy")).toEqual([
      {
        call: "counselCopy",
        to: "counsel2",
        body: "Build the parser",
        source: "m-1 (chief -> w1)",
      },
    ]);
    expect(page.querySelector(".counsel-copy-form")).toBeNull();
    const banner = page.querySelector(".counsel-copy-banner")!;
    expect(banner.textContent).toContain("Sent copy m-99 to @counsel2.");

    // Dismissible confirmation banner
    act(() => banner.querySelector<HTMLButtonElement>("button[aria-label='Dismiss copy confirmation']")?.click());
    expect(page.querySelector(".counsel-copy-banner")).toBeNull();

    // Non-withheld message from @counsel excludes @counsel itself and offers only @counsel2
    const copyM11 = page.querySelector<HTMLButtonElement>("[data-id='m-11'] .board-message-copy")!;
    act(() => copyM11.click());
    const form2 = page.querySelector(".counsel-copy-form")!;
    expect(form2.querySelector("select[aria-label='Target Counsel']")).toBeNull();
    expect(form2.querySelector(".counsel-copy-target-badge")?.textContent).toBe("@counsel2");
  });

  it("hides Copy to Counsel when no eligible Counsel exists on the board", async () => {
    const host = makeHost();
    const page = mount(<TeamInboxDialog bridge={host.bridge} board={makeBoard([task("T-1")])} onClose={() => undefined} />);
    await settle();
    expect(page.querySelector(".board-message-copy")).toBeNull();
  });

  it("keeps chosen target pinned across live board rerenders and warns when targets disappear", async () => {
    const host = makeHost();
    const baseMembers = [member("chief", { role: "chief" }), member("w1"), member("w2")];
    const tasksList = [task("T-1"), task("T-2")];
    const page = mount(
      <TeamInboxDialog
        bridge={host.bridge}
        board={makeBoard(tasksList, 1, [...baseMembers, counsel1, counsel2])}
        onClose={() => undefined}
      />,
    );
    await settle();

    act(() => page.querySelector<HTMLButtonElement>("[data-id='m-1'] .board-message-copy")!.click());
    const form = page.querySelector<HTMLFormElement>(".counsel-copy-form")!;
    choose(form.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']"), "counsel2");

    // Live board refresh removes @counsel2, leaving only @counsel.
    act(() =>
      root?.render(
        <TeamInboxDialog
          bridge={host.bridge}
          board={makeBoard(tasksList, 2, [...baseMembers, counsel1])}
          onClose={() => undefined}
        />,
      ),
    );
    await settle();

    expect(button(form, "Send copy")?.disabled).toBe(true);
    expect(form.querySelector("[role='alert']")?.textContent).toContain("@counsel2");
    expect(form.querySelector("[role='alert']")?.textContent).toContain("no longer available");
    expect(form.querySelector(".counsel-copy-preview-group .counsel-copy-field-label")?.textContent).not.toContain("@counsel");
    expect(form.querySelector(".counsel-copy-isolation")?.textContent).not.toContain("@counsel");
    const selectAfterLoss = form.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect(selectAfterLoss.value).toBe("");
    expect([...selectAfterLoss.options].map((o) => o.value)).toEqual(["", "counsel"]);
    expect(selectAfterLoss.options[0]?.disabled).toBe(true);

    // Live board refresh removes all remaining Counsel targets — dialog stays open with clear warning and disabled Send.
    act(() =>
      root?.render(
        <TeamInboxDialog bridge={host.bridge} board={makeBoard(tasksList, 3, baseMembers)} onClose={() => undefined} />,
      ),
    );
    await settle();

    expect(page.querySelector(".counsel-copy-form")).not.toBeNull();
    expect(button(form, "Send copy")?.disabled).toBe(true);
    expect(form.querySelector("[role='alert']")?.textContent).toContain("No eligible Counsel seats remain.");

    // A remaining Counsel appears again — still requires explicit selection before Send re-enables.
    act(() =>
      root?.render(
        <TeamInboxDialog
          bridge={host.bridge}
          board={makeBoard(tasksList, 4, [...baseMembers, counsel1])}
          onClose={() => undefined}
        />,
      ),
    );
    await settle();

    expect(button(form, "Send copy")?.disabled).toBe(true);
    const reselect = form.querySelector<HTMLSelectElement>("select[aria-label='Target Counsel']")!;
    expect(reselect.value).toBe("");
    choose(reselect, "counsel");
    expect(form.querySelector("[role='alert']")).toBeNull();
    expect(button(form, "Send copy")?.disabled).toBe(false);

    await act(async () => button(form, "Send copy")?.click());
    expect(host.calls.filter((c) => c.call === "counselCopy")).toEqual([
      {
        call: "counselCopy",
        to: "counsel",
        body: "Build the parser",
        source: "m-1 (chief -> w1)",
      },
    ]);
  });
});
