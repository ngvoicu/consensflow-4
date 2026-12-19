// @vitest-environment jsdom
// A member's limit on the Board (`QM-08`, `QM-13`): every view words the host's facts with the
// one formatter, in clock times. Nothing counts down. Only the board's own pause of a member sets
// a timer, once, for its end. The board is drawn for real and its clock moved.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage } from "./Board";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

// Local clock times, built from local parts so that they read the same in every time zone:
// Wednesday 13 January 2027, 15:00.
const clockAt = (hour: number, minute: number, days = 0) => new Date(2027, 0, 13 + days, hour, minute).getTime();
const NOW = clockAt(15, 0);
const MIN = 60_000;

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
// No time of its own (`changedAtMs: 0`): its card tells no age, so every timer counted here is a pause's.
// A card's age and its one timer: `taskAge.test.tsx`.
const task = (id: string, over: Partial<TaskView> = {}): TaskView => ({
  id, title: "Check the menu", brief: "", state: "working", assignee: null, result: null, checked: null, changedAtMs: 0, routed: null, ...over,
});

const key = { incident: 4, version: 3 };
type Block = Extract<MemberView["availability"], { state: "blocked" }>;
const blocked = (name = "w3", over: Partial<Block> = {}) => member(name, {
  availability: { state: "blocked", kind: "usage", key, sinceMs: NOW, actions: ["tryAgain", "scheduleRetry"], ...over },
});
const rateLimited = (name = "w4") => member(name, {
  running: true, paneId: "p4", status: { state: "error", msg: "rate limit" },
  limit: { kind: "rate", heading: "Rate limited by provider", task: "T-12" },
});
/** The board's own pause of a member: it ends at a time the board set. */
const paused = (name: string, over: Partial<MemberView> = {}, untilMs = NOW + 14 * MIN) =>
  member(name, { availability: { state: "resting", kind: "model", untilMs }, limit: { kind: "model", heading: "Model unavailable", pauseUntilMs: untilMs }, ...over });
const pausedFable = (untilMs?: number) => paused("fe2", { role: "frontend", harness: "claude", model: "claude-fable-5-2" }, untilMs);
const errors = member("fe3", {
  role: "frontend", availability: { state: "resting", kind: "errors", untilMs: NOW + 14 * MIN },
  limit: { kind: "errors", heading: "Paused after errors" },
});
const lined = (over: Partial<TaskView> = {}): TaskView => task("T-598", {
  state: "lined", routed: { role: "frontend", tier: "standard", asked: null },
  slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 14 * MIN }, ...over,
});
const board = (members: MemberView[], isPaused = false, tasks: TaskView[] = []): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: isPaused },
  members,
  tasks,
  unreadForYou: 0,
  change: 1,
});

let calls: BoardCall[] = [];
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request) => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    if (request.call.call === "projectRetryQuota") return { kind: "board", reply: { reply: "quotaRetries", requested: 2 } };
    if (request.call.call === "logPage") return { kind: "board", reply: { reply: "logPage", messages: [], has_more: false } };
    return { kind: "board", reply: { reply: "memberStarted", member: member("w1"), failed: null } };
  },
};

let root: Root | null = null;
let changed = 0;
const actions = (): BoardActions => ({ shown: [], onShowTerminal: () => undefined, onHideTerminal: () => undefined, onOpenTask: () => undefined, onOpenStack: () => undefined, onInbox: () => undefined, onChanged: () => (changed += 1) });

function drawn(shown: BoardView, handlers = actions()): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(<BoardPage bridge={bridge} board={shown} actions={handlers} />));
  return page;
}

async function workspace(first: BoardView) {
  const second = board([member("fe2", { role: "frontend" }), member("w3")]);
  second.project = { ...second.project, slug: "q", name: "q", dir: "/q" };
  const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
  const link: Link = {
    state: () => connected,
    onState: () => () => undefined,
    onEvent: () => () => undefined,
    async request(request) {
      if (request.op !== "board") return { kind: "ok" };
      switch (request.call.call) {
        case "projectList":
          return { kind: "board", reply: { reply: "projects", projects: [first.project, second.project] } };
        case "show":
          return { kind: "board", reply: { reply: "board", board: request.project === "p" ? first : second } };
        case "logPage":
          return { kind: "board", reply: { reply: "logPage", messages: [], has_more: false } };
        case "harnesses":
          return { kind: "board", reply: { reply: "harnesses", harnesses: [] } };
        default:
          return { kind: "ok" };
      }
    },
  };
  const page = document.body.appendChild(document.createElement("div"));
  root = createRoot(page);
  await act(async () => root?.render(<App link={link} />));
  return page;
}

const row = (page: HTMLElement, name: string) => page.querySelector(`tr[data-member="${name}"]`)!;
const button = (parent: Element, label: string) =>
  [...parent.querySelectorAll("button")].find((item) => item.textContent?.trim() === label);
const click = async (parent: Element, label: string) => {
  const item = button(parent, label);
  expect(item, label).toBeDefined();
  await act(async () => item!.click());
};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now: NOW });
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls = [];
  changed = 0;
  document.body.replaceChildren();
  localStorage.clear();
  vi.useRealTimers();
});

describe("blocked members", () => {
  it("filters all roles in the Board header and keeps independent peers distinct", async () => {
    const page = await workspace(board([
      { ...blocked("chief"), role: "chief" }, { ...blocked("c1"), role: "counsel" },
      { ...blocked("lead1"), role: "lead" }, blocked(), member("w3-backup"), rateLimited(),
    ]));
    const head = page.querySelector(".board-col .col-head")!;
    expect(button(head, "Blocked 4")?.getAttribute("aria-pressed")).toBe("false");
    expect(row(page, "w3-backup")).not.toBeNull();
    await click(head, "Blocked 4");
    expect(button(head, "Blocked 4")?.getAttribute("aria-pressed")).toBe("true");
    for (const name of ["w3", "c1", "lead1"]) expect(row(page, name)).not.toBeNull();
    expect(page.querySelector("tr.chief-lane")).not.toBeNull();
    expect(row(page, "w3-backup")).toBeNull();
    expect(row(page, "w4")).toBeNull();
    await click(head, "Blocked 4");
    expect(row(page, "w4")).not.toBeNull();
    expect(page.querySelector(".board-cooldowns")).toBeNull();
  });

  it("opens Switch on the selected worker without mutating its block", async () => {
    const page = await workspace(board([member("chief", { role: "chief" }), member("w1"), blocked("w3", { actions: ["switch"] })]));
    await click(row(page, "w3"), "Switch harness");
    const editor = page.querySelector(".slot-open-row form.staff-add");
    expect(editor?.textContent).toContain("Edit @w3");
    expect(editor?.textContent).toContain("keeps @w3 blocked until recovery is confirmed");
    expect(editor?.querySelector('[aria-label="Harness for w3"]')).not.toBeNull();
    expect(calls.some(({ call }) => call === "memberRetry" || call === "memberChange")).toBe(false);
  });

  it("keeps a single status until the host confirms recovery and never uses Start", async () => {
    const page = drawn(board([blocked("w3", { task: "T-9", retryAtMs: clockAt(16, 25) }), rateLimited()]));
    const one = row(page, "w3");
    expect(one.textContent?.match(/Blocked/g)).toHaveLength(1);
    expect(one.textContent).toContain("Usage limit reached · T-9 · Retry at 16:25");
    expect(one.textContent).not.toContain("Ready");
    expect(button(one, "Start")).toBeUndefined();
    await click(one, "Try again");
    await click(one, "Try again");
    expect(calls).toEqual([{ call: "memberRetry", name: "w3", key }]);
    expect(changed).toBe(1);
    expect(one.textContent).toContain("Blocked");
    expect(vi.getTimerCount()).toBe(0);
    const ordinary = row(page, "w4");
    await click(ordinary, "Try @w4 again now");
    expect(calls.at(-1)).toMatchObject({ call: "memberStart", name: "w4" });
  });

  it("requires explicit consent for one verification and excludes the probe from Retry all", async () => {
    const page = drawn(board([blocked("w3", { kind: "credit", actions: ["verifyAccess"] })]), { ...actions() });
    expect(button(page, "Retry all")).toBeUndefined();
    expect(button(page, "Try again")).toBeUndefined();
    await click(page, "Verify access");
    expect(page.textContent).toContain("One short request may use quota");
    expect(calls).toEqual([]);
    await click(page, "Cancel");
    expect(calls).toEqual([]);
    await click(page, "Verify access");
    await click(page, "Send request");
    expect(calls).toEqual([{ call: "memberVerifyAccess", name: "w3", key }]);
    expect(page.textContent).toContain("Credits exhausted");
  });

  it("invalidates an open confirmation when the retry version changes", async () => {
    const show = (version: number) => board([blocked("w3", { key: { incident: 4, version }, actions: ["verifyAccess"] })]);
    const page = drawn(show(1));
    await click(page, "Verify access");
    act(() => root?.render(<BoardPage bridge={bridge} board={show(2)} actions={actions()} />));
    expect(button(page, "Send request")).toBeUndefined();
    expect(calls).toEqual([]);
  });

  it("uses only the host's provider reset, supports rescheduling and cancels the exact schedule", async () => {
    const show = (version: number) => board([{
      ...blocked("w3", { key: { incident: 4, version }, retryAtMs: clockAt(17, 0), actions: ["scheduleRetry", "cancelRetry"] }),
      limit: { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(16, 25) },
    }]);
    const page = drawn(show(3));
    await click(page, "Reschedule");
    await click(page, "At provider reset · 16:25");
    expect(calls).toEqual([{ call: "memberRetrySchedule", name: "w3", key }]);
    act(() => root?.render(<BoardPage bridge={bridge} board={show(4)} actions={actions()} />));
    await click(page, "Cancel retry");
    expect(calls[1]).toEqual({ call: "memberRetryCancel", name: "w3", key: { incident: 4, version: 4 } });
  });

  it("converts a chosen local time to Unix milliseconds without assuming a reset", async () => {
    const page = drawn(board([blocked()]));
    await click(page, "Schedule retry");
    expect(page.textContent).not.toContain("At provider reset");
    const input = page.querySelector<HTMLInputElement>("input[type=datetime-local]")!;
    const set = (date: string) => act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, date);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    set("2027-01-13T14:00");
    expect(button(page, "Save time")?.disabled).toBe(true);
    set("2027-01-13T17:05");
    await click(page, "Save time");
    expect(calls).toEqual([{ call: "memberRetrySchedule", name: "w3", key, at_ms: clockAt(17, 5) }]);
  });

  it("leaves project retry eligibility with the host and never clears a hold optimistically", async () => {
    const shown = board([blocked(), blocked("w2", { actions: ["verifyAccess"] })]);
    const acts = { ...actions(), onSaid: vi.fn() };
    const page = drawn(shown, acts);
    await click(page, "Retry all");
    expect(calls).toEqual([{ call: "projectRetryQuota" }]);
    expect(acts.onSaid).toHaveBeenCalledWith("2 retries requested.");
    expect(row(page, "w3").textContent).toContain("Blocked");
    for (const next of [board([blocked()], true), board([blocked("w3", { retrying: true })]), board([blocked("w3", { actions: [] })])]) {
      act(() => root?.render(<BoardPage bridge={bridge} board={next} actions={acts} />));
      expect(button(page, "Try again")).toBeUndefined();
      expect(button(page, "Retry all")).toBeUndefined();
      expect(button(page, "Start")).toBeUndefined();
    }
  });

  it("keeps the original refusal in the drawer and offers reassignment only when authorized", async () => {
    const work = task("T-9", { assignee: "w3", refusal: { member: "w3", heading: "Usage limit reached", atMs: NOW, coverage: { state: "held" } } });
    const onOpenTask = vi.fn();
    const page = drawn(board([blocked("w3", { task: work.id, actions: ["reassign"] })], false, [work]), { ...actions(), onOpenTask });
    await click(page, "Reassign T-9");
    expect(onOpenTask).toHaveBeenCalledWith(work);
    expect(row(page, "w3").textContent).not.toMatch(/refused 15:00/);
  });
});

describe("why a task is in line", () => {
  it("names the assignee once on a short card and opens its detail in the drawer", async () => {
    const waiting = lined({ assignee: "fe2", routed: null });
    const page = await workspace(board([pausedFable()], false, [waiting]));
    const short = page.querySelector<HTMLButtonElement>(".board-col .card")!;
    expect(short.textContent).toContain("Queued for @fe2");
    expect(short.textContent?.match(/@fe2/g)).toHaveLength(1);
    expect(short.querySelector(".card-resting")?.textContent).toBe("Model unavailable");
    expect(short.textContent).not.toMatch(/Reported|claude-fable|Board pause|reset|retry/i);
    await act(async () => short.click());
    const detail = page.querySelector(".drawer-meta .card-resting")!;
    expect(detail.textContent).toBe("@fe2 · claude-fable-5-2\nModel unavailable\nBoard pause ends 15:14");
    expect(detail.querySelector("time")?.getAttribute("datetime")).toBe(new Date(NOW + 14 * MIN).toISOString());
    expect(page.querySelector(".board-cooldowns")).toBeNull();
  });

  it("names each member of a routed slot on its own line and drops only the one whose pause ended", () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2, fe3" } });
    const page = drawn(board([
      pausedFable(NOW + 1000),
      errors,
    ], false, [waiting]));
    const wait = () => page.querySelector(".card-resting")?.textContent;
    expect(wait()).toBe("@fe2 · Model unavailable\n@fe3 · Paused after errors");
    act(() => void vi.advanceTimersByTime(1000));
    expect(wait()).toBe("@fe3 · Paused after errors");
  });

  it("uses the exact members from SlotWait, not the route's first row, and keeps the original task actions and needs", () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2, fe3", until_ms: NOW + 10_000 }, needs: ["T-22"], continueFrom: "T-20" });
    const open = vi.fn();
    const page = drawn(board([
      member("fe1", { role: "frontend", model: "unrelated" }), pausedFable(),
      errors,
    ], false, [waiting]), { ...actions(), onOpenTask: open });
    // Three members hold the slot: the card is in the line they share, on no member's row (BUC-02).
    expect(page.querySelector("tr[data-member] .card")).toBeNull();
    const short = page.querySelector<HTMLButtonElement>("tr.shared-queue .card")!;
    expect(short.textContent).toContain("Queued for standard frontend (after T-20)");
    expect(short.textContent).toContain("needs T-22");
    expect(short.querySelector(".card-resting")?.textContent).toBe("@fe2 · Model unavailable\n@fe3 · Paused after errors");
    expect(short.textContent).not.toMatch(/@fe1|claude-fable|small|Board pause|Reported/);
    act(() => short.click());
    expect(open).toHaveBeenCalledWith(waiting);
    expect(calls).toEqual([]);
    // The slot can become available before this member rests. No board event is needed.
    act(() => void vi.advanceTimersByTime(10_000));
    expect(short.querySelector(".card-resting")).toBeNull();
    expect(page.querySelector(".cooldown-tasks")).toBeNull();
    expect(button(page, "Try @fe2 again now")).toBeDefined();
    expect(short.textContent).toContain("Queued for standard frontend (after T-20)");
  });

  it("shows only the slot's own facts if its member is missing, ending at the slot's time even without a member timer", () => {
    const page = drawn(board([member("chief", { role: "chief", tier: null }), member("w1")], false, [lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 10_000 } })]));
    expect(page.querySelector(".card-resting")?.textContent).toBe("@fe2 · Board pause");
    expect(page.textContent).not.toMatch(/limit|Try (@\S+ )?again|reset/i);
    act(() => void vi.advanceTimersByTime(10_000));
    expect(page.querySelector(".card-resting")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("honours a named continuation's member pause without a slot time", () => {
    const waiting = lined({ assignee: "fe2", continueFrom: "T-8", slotWait: { reason: "resting", member: "fe2" } });
    const page = drawn(board([pausedFable()], false, [waiting]));
    expect(page.querySelector(".card-mark")?.textContent).toContain("Queued for @fe2 (after T-8)");
    expect(page.querySelector(".card-resting")?.textContent).toBe("Model unavailable");
    expect(page.querySelector(".card")?.textContent?.match(/@fe2/g)).toHaveLength(1);
    act(() => void vi.advanceTimersByTime(14 * MIN));
    expect(page.querySelector(".card-resting, .board-cooldowns, [data-limit]")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not infer a wait from the assignee's limit or from an unmet need", () => {
    const waiting = lined({ assignee: "fe2", needs: ["T-5"] });
    delete waiting.slotWait;
    const page = drawn(board([pausedFable()], false, [waiting]));
    expect(page.querySelector(".card-resting, .cooldown-tasks")).toBeNull();
    expect(page.querySelector(".card-mark")?.textContent).toBe("Queued for @fe2");
    expect(page.querySelector(".card-needs")?.textContent).toBe("needs T-5");
  });

  it("counts the waiting tasks in a stack and keeps the normal stack action", () => {
    const tasks = [1, 2, 3, 4].map((n) => lined({ id: `T-${n}` }));
    const open = vi.fn();
    const page = drawn(board([pausedFable()], false, tasks), { ...actions(), onOpenStack: open });
    expect(page.querySelector(".stack")?.textContent).toContain("4");
    act(() => page.querySelector<HTMLButtonElement>(".stack")!.click());
    expect(open).toHaveBeenCalledWith("Queued · @fe2", [...tasks].reverse());
    expect(calls).toEqual([]);
  });

  it("explains a blocked routing lane in the drawer without offering a retry for an unassigned task", async () => {
    const waiting = lined({ slotWait: { reason: "blocked", member: "fe2" } });
    const shown = board([blocked("fe2")], false, [waiting]);
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<TaskDrawer task={waiting} board={shown} bridge={bridge} onClose={vi.fn()} onChanged={vi.fn()} />));
    expect(page.querySelector(".drawer-meta .card-resting")?.textContent).toBe("Waiting for blocked member @fe2");
    expect(page.querySelector('[data-give="held"], [data-retry]')).toBeNull();
    expect(calls.map((one) => one.call)).toEqual(["logPage"]);
  });

  it("shows a wait in the task drawer until the slot's time, with no retry action or extra requests", async () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 10_000 } });
    const shown = board([pausedFable()], false, [waiting]);
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<TaskDrawer task={waiting} board={shown} bridge={bridge} onClose={vi.fn()} onChanged={vi.fn()} />));
    expect(page.querySelector(".drawer-meta")?.textContent).toContain("@fe2 · claude-fable-5-2\nModel unavailable\nBoard pause ends 15:00");
    expect(page.textContent).not.toMatch(/Try (@\S+ )?again/);
    expect(page.querySelector('[data-give="held"], .drawer-refusal')).toBeNull();
    act(() => void vi.advanceTimersByTime(10_000));
    expect(page.querySelector(".card-resting")).toBeNull();
    expect(calls.map((one) => one.call)).toEqual(["logPage"]);
  });

  it.each<Partial<TaskView>>([
    { slotWait: { reason: "empty" } },
    { slotWait: { reason: "busy", member: "fe2", holding: ["T-1"] } },
    { slotWait: { reason: "stopped", member: "fe2" } },
    { slotWait: { reason: "resting", member: "fe2", until_ms: NOW } },
    { state: "queued" },
    { state: "waiting" },
  ])("does not attribute another wait to a paused row (%j)", (over) => {
    const page = drawn(board([pausedFable()], false, [lined(over)]));
    expect(page.querySelector(".card-resting, .cooldown-tasks")).toBeNull();
    expect(page.querySelector(".card")?.textContent).not.toMatch(/retry|limit|unavailable|pause/i);
  });
});
