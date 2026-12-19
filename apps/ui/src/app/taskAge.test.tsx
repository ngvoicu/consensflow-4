// @vitest-environment jsdom
// How long a task has been in its state, on its card: told on an unfinished task's card only,
// begun again when the host dates a new state, and drawn again by one timer for the whole board,
// set for the instant an age next reads differently. Nothing ticks each second, and nothing is
// timed while the page is hidden. The board is drawn for real and its clock moved.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { StackDialog } from "./Dialogs";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

// Wednesday 13 January 2027, 15:00, on this computer's clock.
const NOW = new Date(2027, 0, 13, 15, 0).getTime();
const SEC = 1_000;
const MIN = 60 * SEC;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  tier: "standard",
  availability: { state: "available" as const },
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
  switchingTo: null,
  atRest: false,
  note: null,
  terminals: [],
  off: "ready",
  ...over,
});
/** A task of @w1's that came to its state `agoMs` before the test's clock starts. */
const task = (id: string, state: TaskState, agoMs: number, over: Partial<TaskView> = {}): TaskView => ({
  id, title: `Title of ${id}`, brief: "", state, assignee: "w1", result: null, checked: null, changedAtMs: NOW - agoMs, routed: null, ...over,
});
const board = (tasks: TaskView[], members: MemberView[] = [member("w1")]): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  change: 1,
});

const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request) =>
    request.op === "board" && request.call.call === "logPage" ? { kind: "board", reply: { reply: "logPage", messages: [], has_more: false } } : { kind: "ok" },
};
const actions: BoardActions = {
  shown: [], onShowTerminal: () => undefined, onHideTerminal: () => undefined, onOpenTask: () => undefined, onOpenStack: () => undefined, onInbox: () => undefined, onChanged: () => undefined,
};

let root: Root | null = null;
let page: HTMLElement;
/** Draws the board, or draws it again as the host's next view of it. */
const draw = (shown: BoardView) => act(() => root?.render(<BoardPage bridge={bridge} board={shown} actions={actions} />));
/** Each card's age by its task, `null` where the card tells none. */
const ages = () =>
  Object.fromEntries([...page.querySelectorAll(".card")].map((card) => [card.querySelector(".card-number")?.textContent, card.querySelector(".card-age")?.textContent ?? null]));
const cardOf = (id: string) => [...page.querySelectorAll(".card")].find((card) => card.querySelector(".card-number")?.textContent === id)!;
/** Moves the clock to the board's next timer, and says how far that was. */
const toNextTimer = () => {
  const from = Date.now();
  act(() => void vi.advanceTimersToNextTimer());
  return Date.now() - from;
};

let visibility: DocumentVisibilityState = "visible";
/** Hides the page or shows it again, as the browser tells a page of it. */
const turn = (to: DocumentVisibilityState) => {
  visibility = to;
  act(() => void document.dispatchEvent(new Event("visibilitychange")));
};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now: NOW });
  // The page starts in view here, as in a window: were it not, no test below would time an age.
  expect(document.visibilityState).toBe("visible");
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visibility });
  page = document.body.appendChild(document.createElement("div"));
  root = createRoot(page);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  Reflect.deleteProperty(document, "visibilityState");
  localStorage.clear();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("how long a task has been in its state, on its card", () => {
  it("tells it on each unfinished task's card, under its number, and on no finished, checked or cancelled one", () => {
    draw(board([
      task("T-1", "backlog", 20 * SEC),
      task("T-2", "lined", 14 * MIN),
      task("T-3", "queued", HOUR),
      task("T-4", "working", HOUR + 5 * MIN),
      task("T-5", "waiting", DAY - 1),
      task("T-6", "done", DAY, { result: "Done well" }),
      task("T-7", "reopened", 2 * DAY + 3 * HOUR),
      task("T-8", "finished", HOUR),
      task("T-9", "checked", HOUR, { checked: { by: "you", what: "read it" } }),
      task("T-10", "cancelled", HOUR),
      // A task whose time the host has not set tells none.
      task("T-11", "working", 0, { changedAtMs: 0 }),
    ]));
    expect(ages()).toEqual({
      "T-1": "<1m", "T-2": "14m", "T-3": "1h", "T-4": "1h 5m", "T-5": "23h 59m", "T-6": "1d", "T-7": "2d 3h",
      "T-8": null, "T-9": null, "T-10": null, "T-11": null,
    });
    // The age stands beside the number in the card's head; its tip names the state and when it began.
    const head = cardOf("T-4").querySelector(".card-head")!;
    expect([...head.children].map((one) => [one.className, one.textContent])).toEqual([["card-number", "T-4"], ["card-age", "1h 5m"]]);
    expect(head.querySelector(".card-age")?.getAttribute("title")).toBe("Working since 13:55");
    expect(cardOf("T-7").querySelector(".card-age")?.getAttribute("title")).toBe("Reopened since Mon 12:00");
    expect([...cardOf("T-8").querySelector(".card-head")!.children].map((one) => one.className)).toEqual(["card-number"]);
  });

  it("begins again when the host dates a new state, and ends with the task", () => {
    draw(board([task("T-4", "working", 2 * HOUR + 5 * MIN)]));
    expect([cardOf("T-4").getAttribute("data-state"), ages()]).toEqual(["working", { "T-4": "2h 5m" }]);
    // Three minutes on it asks a question: the host dates the task's new state.
    act(() => void vi.advanceTimersByTime(3 * MIN));
    expect(ages()).toEqual({ "T-4": "2h 8m" });
    draw(board([task("T-4", "waiting", 0, { changedAtMs: Date.now() })]));
    expect([cardOf("T-4").getAttribute("data-state"), ages()]).toEqual(["waiting", { "T-4": "<1m" }]);
    expect(cardOf("T-4").querySelector(".card-age")?.getAttribute("title")).toBe("Waiting since 15:03");
    // The one timer now waits for the new age's first minute, not for the old one's next.
    expect([vi.getTimerCount(), toNextTimer(), ages()]).toEqual([1, MIN, { "T-4": "1m" }]);
    // Accepted: no age, and nothing left to time.
    draw(board([task("T-4", "finished", 0, { changedAtMs: Date.now(), result: "ok" })]));
    expect([ages(), vi.getTimerCount()]).toEqual([{ "T-4": null }, 0]);
  });

  it("keeps one timer for the whole board, set for the instant an age next changes, and none that ticks each second", () => {
    const everySecond = vi.spyOn(globalThis, "setInterval");
    draw(board([task("T-1", "working", 20 * SEC), task("T-2", "queued", 14 * MIN + 30 * SEC), task("T-3", "backlog", 2 * DAY + 10 * MIN)]));
    expect([ages(), vi.getTimerCount()]).toEqual([{ "T-1": "<1m", "T-2": "14m", "T-3": "2d" }, 1]);
    // It sleeps to the earliest change, each time: T-2's next minute, then T-1's first, then T-2's again.
    expect([toNextTimer(), ages(), vi.getTimerCount()]).toEqual([30 * SEC, { "T-1": "<1m", "T-2": "15m", "T-3": "2d" }, 1]);
    expect([toNextTimer(), ages(), vi.getTimerCount()]).toEqual([10 * SEC, { "T-1": "1m", "T-2": "15m", "T-3": "2d" }, 1]);
    expect([toNextTimer(), ages(), vi.getTimerCount()]).toEqual([50 * SEC, { "T-1": "1m", "T-2": "16m", "T-3": "2d" }, 1]);
    // Only tasks a day or more in their state: the next change is an hour's, and it waits for that.
    draw(board([task("T-3", "backlog", 2 * DAY + 10 * MIN), task("T-5", "done", 5 * DAY + 30 * MIN)]));
    expect([vi.getTimerCount(), toNextTimer(), ages()]).toEqual([1, 28 * MIN + 30 * SEC, { "T-3": "2d", "T-5": "5d 1h" }]);
    expect([toNextTimer(), ages(), vi.getTimerCount()]).toEqual([20 * MIN, { "T-3": "2d 1h", "T-5": "5d 1h" }, 1]);
    // No unfinished task with a time of its own: no timer at all.
    draw(board([task("T-8", "finished", HOUR), task("T-11", "working", 0, { changedAtMs: 0 })]));
    expect(vi.getTimerCount()).toBe(0);
    expect(everySecond).not.toHaveBeenCalled();
  });

  it("times no age while the page is hidden, and draws them again as it is shown", () => {
    draw(board([task("T-1", "working", 20 * SEC), task("T-2", "queued", 3 * HOUR)]));
    expect(vi.getTimerCount()).toBe(1);
    turn("hidden");
    expect(vi.getTimerCount()).toBe(0);
    // Hidden for an hour and a quarter: nothing woke, and nothing was drawn.
    act(() => void vi.advanceTimersByTime(75 * MIN));
    expect(ages()).toEqual({ "T-1": "<1m", "T-2": "3h" });
    // Shown: every age is right at once, and the one timer waits for the next change.
    turn("visible");
    expect([ages(), vi.getTimerCount()]).toEqual([{ "T-1": "1h 15m", "T-2": "4h 15m" }, 1]);
    expect([toNextTimer(), ages()]).toEqual([40 * SEC, { "T-1": "1h 16m", "T-2": "4h 15m" }]);
  });

  it("still wakes at a board pause's end while the page is hidden: only the ages wait", () => {
    const paused = member("w1", { availability: { state: "resting", kind: "model", untilMs: NOW + 14 * MIN }, limit: { kind: "model", heading: "Model unavailable", pauseUntilMs: NOW + 14 * MIN } });
    draw(board([task("T-1", "queued", 20 * SEC)], [paused]));
    turn("hidden");
    expect([vi.getTimerCount(), toNextTimer(), vi.getTimerCount()]).toEqual([1, 14 * MIN, 0]);
  });

  it("tells the same on the cards of a crowded cell, listed in its dialog", () => {
    const tasks = [task("T-1", "queued", 20 * SEC), task("T-2", "queued", 3 * HOUR), task("T-3", "finished", HOUR)];
    act(() => root?.render(<StackDialog title="Queued · @w1" tasks={tasks} members={[member("w1")]} onOpen={() => undefined} onClose={() => undefined} />));
    expect(page.querySelectorAll(".stack-cards .card")).toHaveLength(3);
    expect([ages(), vi.getTimerCount()]).toEqual([{ "T-1": "<1m", "T-2": "3h", "T-3": null }, 1]);
    expect([toNextTimer(), ages()]).toEqual([40 * SEC, { "T-1": "1m", "T-2": "3h", "T-3": null }]);
  });

  it("tells none in a task's details, and times nothing there", async () => {
    const working = task("T-4", "working", HOUR + 5 * MIN);
    await act(async () => root?.render(<TaskDrawer task={working} board={board([working])} bridge={bridge} onClose={vi.fn()} onChanged={vi.fn()} />));
    expect(page.querySelector(".drawer-title .card-number")?.textContent).toBe("T-4");
    expect(page.querySelector(".card-age")).toBeNull();
    expect(page.textContent).not.toMatch(/1h 5m/);
    expect(vi.getTimerCount()).toBe(0);
  });
});
