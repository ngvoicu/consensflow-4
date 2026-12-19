// @vitest-environment jsdom
// A member's limit on the Board (`QM-08`, `QM-13`): every view words the host's facts with the
// one formatter, in clock times. Nothing counts down. Only the board's own pause of a member sets
// a timer, once, for its end. The board is drawn for real and its clock moved.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { LimitView } from "../bindings/LimitView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage, BoardRailLinks } from "./Board";
import { BoardRailReports, TryAgain } from "./Cooldowns";
import { StackDialog } from "./Dialogs";
import { TaskDrawer } from "./TaskDrawer";
import { TerminalCard } from "./TerminalCard";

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
  backupOf: null,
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

// The host's facts, as `QM-07` sends them. No provider text or transcript enters a fixture.
const heldLimit = (over: Partial<LimitView> = {}): LimitView => ({
  kind: "usage", heading: "Usage limit reached", atMs: clockAt(14, 2), task: "T-9",
  coverage: { state: "held", why: { reason: "noBackup" } }, next: { kind: "afterHeld", task: "T-9" }, ...over,
});
/** A worker whose task the host holds in place: no backup could take it. */
const held = (name = "w3", over: Partial<MemberView> = {}) => member(name, { off: "ended", limit: heldLimit(), ...over });
const heldTask = () => task("T-9", {
  assignee: "w3", refusal: { member: "w3", heading: "Usage limit reached", atMs: clockAt(14, 2), coverage: { state: "held", why: { reason: "noBackup" } } },
});
const movedLimit: LimitView = {
  kind: "usage", heading: "Fable limit reached", atMs: clockAt(13, 5), task: "T-21", providerResetMs: clockAt(16, 25),
  coverage: { state: "moved", to: "fe2-b" }, next: { kind: "afterTask", task: "T-21", on: "fe2-b" },
};
/** A primary whose refused task its backup took over. */
const fable = (over: Partial<MemberView> = {}) =>
  member("fe2", { role: "frontend", harness: "claude", model: "claude-fable-5-2", limit: movedLimit, ...over });
const fableBackup = () => member("fe2-b", { role: "frontend", backupOf: "fe2", running: true, paneId: "p21", status: { state: "working" } });
const movedTask = () => task("T-21", {
  assignee: "fe2-b", refusal: { member: "fe2", heading: "Fable limit reached", atMs: clockAt(13, 5), coverage: { state: "moved", to: "fe2-b" } },
});
/** A live rate error: the attempt goes on in its own terminal, and nothing is held or moved. */
const rateLimited = (name = "w4") => member(name, {
  running: true, paneId: "p4", status: { state: "error", msg: "rate limit" },
  limit: { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: name } },
});
/** The board's own pause of a member: it ends at a time the board set. */
const paused = (name: string, over: Partial<MemberView> = {}, untilMs = NOW + 14 * MIN) =>
  member(name, { limit: { kind: "model", heading: "Model unavailable", pauseUntilMs: untilMs, next: { kind: "notRunning" } }, ...over });
const pausedFable = (untilMs?: number) => paused("fe2", { role: "frontend", harness: "claude", model: "claude-fable-5-2" }, untilMs);
/** An older host: one stored sentence and an end, and no facts. */
const older = (name: string, over: Partial<MemberView> = {}) =>
  member(name, { cooldownReason: "quota reached; resets in about 70 h 5 min", cooldownUntilMs: NOW + 14 * MIN + 20_000, ...over });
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

const HELD_LINE = "Usage limit reached · refused 14:02 on T-9 · provider gave no reset time";
const MOVED_LINE = "Fable limit reached · refused 13:05 on T-21 · provider resets 16:25";
/** Try again's words wherever they are shown: by its member ("Try @w3 again now"), and as they were before that. */
const TRY_AGAIN = /Try (@\S+ )?again/;
/** What no view says any more, and what none ever makes up. */
const OLD_WORDS = /cooldown|cooling down|resting|routing pause|Reported|scope unknown|switched|rests for a while|in ~\d|in <1m|\d+ ?(min|h)\b/i;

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

function card(shown: MemberView, over: { paused?: boolean; collapsed?: boolean } = {}): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(
    <TerminalCard
      bridge={bridge} project="p" member={shown} since={1} lit={false} paused={over.paused} collapsed={over.collapsed}
      onToggleCollapse={over.collapsed ? () => undefined : undefined} onKeys={() => undefined} onChanged={() => (changed += 1)}
    />,
  ));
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

async function openSettings(page: HTMLElement) {
  const buttons = page.querySelectorAll<HTMLButtonElement>(".command-bar button");
  await act(async () => [...buttons].find((el) => el.textContent === "Project settings")!.click());
}

const row = (page: HTMLElement, name: string) => page.querySelector(`tr[data-member="${name}"]`)!;
const said = (page: Element, name: string, selector: string) => [...row(page as HTMLElement, name).querySelectorAll(selector)].map((one) => one.textContent);
const tryAgain = (page: HTMLElement, name: string) =>
  [...row(page, name).querySelectorAll<HTMLButtonElement>(".row-tools .quiet-button")].find((button) => button.textContent === `Try @${name} again now`);
/** A limit as one view draws it: its tone, and each of its lines. */
const limitIn = (within: Element | null) => {
  const drawnLimit = within?.querySelector("[data-limit]");
  return drawnLimit
    ? {
        tone: drawnLimit.getAttribute("data-tone"),
        line: drawnLimit.querySelector(".limit-line")?.textContent ?? null,
        coverage: drawnLimit.querySelector(".limit-coverage")?.textContent ?? null,
        next: drawnLimit.querySelector(".limit-next")?.textContent ?? null,
      }
    : null;
};
const stripRows = (page: Element) => [...page.querySelectorAll(".board-cooldowns > li")].map((one) => one.getAttribute("data-limit-member"));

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

describe("a member's limit on the board", () => {
  it("shows a held task in amber with its facts, and one press tries its member again (QM-A23)", async () => {
    const page = drawn(board([held(), member("w2")], false, [heldTask()]));
    expect(limitIn(row(page, "w3"))).toEqual({
      tone: "hold", line: HELD_LINE, coverage: "T-9 on hold · no backup", next: "New tasks wait until T-9 is reassigned, resumed or cancelled",
    });
    // The refusal is a clock time with its instant, never a duration.
    const when = row(page, "w3").querySelector(".limit-line time")!;
    expect([when.textContent, when.getAttribute("datetime")]).toEqual(["14:02", new Date(clockAt(14, 2)).toISOString()]);
    // The task's own card says it is on hold, and why.
    const held9 = row(page, "w3").querySelector(".card")!;
    expect(held9.getAttribute("data-hold")).toBe("true");
    expect([held9.querySelector(".card-refusal")?.getAttribute("data-tone"), held9.querySelector(".card-refusal")?.textContent]).toEqual(["hold", "On hold · no backup"]);
    // The list above the rows says the same, and tells a screen reader of the hold, once.
    expect(stripRows(page)).toEqual(["w3"]);
    expect(page.querySelector(".board-cooldowns")?.getAttribute("data-hold")).toBe("true");
    expect(limitIn(page.querySelector(".board-cooldowns li"))).toEqual(limitIn(row(page, "w3")));
    expect([...page.querySelectorAll('.limit-coverage[role="status"]')].map((one) => one.textContent)).toEqual(["T-9 on hold · no backup"]);
    expect(page.querySelector(".board-cooldowns button")).toBeNull();
    // A member with no limit is as it was.
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(limitIn(row(page, "w2"))).toBeNull();
    expect(tryAgain(page, "w2")).toBeUndefined();
    // Nothing is paused, and nothing ticks.
    expect(page.textContent).not.toMatch(/Board pause/);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(vi.getTimerCount()).toBe(0);

    const again = tryAgain(page, "w3")!;
    // Its name is the one thing said of it: what the name adds to the words shown is in their tip, not the button's.
    expect([again.textContent, again.getAttribute("aria-label"), again.getAttribute("title"), again.querySelector("[title]")?.getAttribute("title")]).toEqual([
      "Try @w3 again now", "Try @w3 again now: resumes T-9", null, "Try @w3 again now: resumes T-9",
    ]);
    await act(async () => again.click());
    expect(calls).toEqual([{ call: "memberStart", name: "w3" }]);
    expect(changed).toBe(1);
    expect(row(page, "w3").querySelector(".row-refused")).toBeNull();
  });

  it("marks only the refused member when its backup took the task, neutrally and with no control (QM-A22)", () => {
    const page = drawn(board([fable(), fableBackup()], false, [movedTask()]));
    expect(limitIn(row(page, "fe2"))).toEqual({
      tone: "neutral", line: MOVED_LINE, coverage: "T-21 now with @fe2-b (backup)", next: "Takes new tasks once @fe2-b finishes T-21",
    });
    expect([...row(page, "fe2").querySelectorAll(".limit-line time")].map((one) => one.textContent)).toEqual(["13:05", "16:25"]);
    // The refusal pauses nothing: its terminal is as the host has it, the line above says when
    // its slot takes new work, and there is nothing to try again.
    expect(said(page, "fe2", ".row-status")).toEqual(["Ready"]);
    expect(row(page, "fe2").querySelector(".lamp")?.getAttribute("data-state")).toBe("ready");
    expect(tryAgain(page, "fe2")).toBeUndefined();
    // The backup that took it over is not marked: its card says where the task came from.
    expect(limitIn(row(page, "fe2-b"))).toBeNull();
    const moved21 = row(page, "fe2-b").querySelector(".card")!;
    expect(moved21.hasAttribute("data-hold")).toBe(false);
    expect([moved21.querySelector(".card-refusal")?.getAttribute("data-tone"), moved21.querySelector(".card-refusal")?.textContent]).toEqual(["neutral", "from @fe2 · Fable limit reached 13:05"]);
    expect(stripRows(page)).toEqual(["fe2"]);
    expect(page.querySelector(".board-cooldowns")?.hasAttribute("data-hold")).toBe(false);
    expect(page.querySelector('.limit-coverage[role="status"]')).toBeNull();
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(vi.getTimerCount()).toBe(0);
    // After T-21 is accepted the host sends neither: no row, card or list shows anything.
    const free = member("fe2", { role: "frontend", harness: "claude", model: "claude-fable-5-2" });
    const accepted = board([free, fableBackup()], false, [task("T-21", { assignee: "fe2-b", state: "finished" })]);
    act(() => root?.render(<BoardPage bridge={bridge} board={{ ...accepted, change: 2 }} actions={actions()} />));
    expect(page.querySelector("[data-limit], .card-refusal, .board-cooldowns, [data-hold]")).toBeNull();
  });

  it("words each later snapshot of a refusal on the member the host sends it for (QM-A34)", () => {
    // A move whose stop was not confirmed; a backup refused in its turn; a Lead's swapped seat.
    const blocked = held("w3", { limit: heldLimit({ coverage: { state: "blocked", to: "w3-b" } }) });
    const backupToo = member("fe2-b", {
      role: "frontend", backupOf: "fe2", off: "ended",
      limit: heldLimit({ heading: "Opus limit reached", atMs: clockAt(13, 40), task: "T-21", coverage: { state: "held", why: { reason: "alreadyMoved" } }, next: { kind: "afterHeld", task: "T-21" } }),
    });
    const swapped = heldLimit({ coverage: { state: "swapped", runsOn: "lead1-b" }, next: { kind: "notRunning" } });
    delete swapped.task;
    const lead = member("lead1", { role: "lead", tier: null, limit: swapped });
    const page = drawn(board([lead, blocked, fable(), backupToo], false, [heldTask(), movedTask()]));
    expect(limitIn(row(page, "w3"))).toEqual({
      tone: "hold", line: HELD_LINE, coverage: "Move of T-9 to @w3-b blocked: its terminal did not confirm its stop",
      next: "New tasks wait until T-9 is reassigned, resumed or cancelled",
    });
    expect(tryAgain(page, "w3")?.getAttribute("aria-label")).toBe("Try @w3 again now: resumes T-9");
    // The primary keeps its own fact, and the backup has one of its own: each is marked for its own attempt only.
    expect(limitIn(row(page, "fe2"))?.coverage).toBe("T-21 now with @fe2-b (backup)");
    expect(tryAgain(page, "fe2")).toBeUndefined();
    expect(limitIn(row(page, "fe2-b"))).toEqual({
      tone: "hold", line: "Opus limit reached · refused 13:40 on T-21 · provider gave no reset time", coverage: "T-21 on hold · already moved once",
      next: "New tasks wait until T-21 is reassigned, resumed or cancelled",
    });
    expect(tryAgain(page, "fe2-b")?.getAttribute("aria-label")).toBe("Try @fe2-b again now: resumes T-21");
    expect(limitIn(row(page, "lead1"))).toEqual({
      tone: "neutral", line: "Usage limit reached · refused 14:02 · provider gave no reset time",
      coverage: "Seat now runs its backup's model; the refused runs are on @lead1-b", next: null,
    });
    // The Lead's swap is done: nothing is held, and nothing is offered to try.
    expect(tryAgain(page, "lead1")).toBeUndefined();
    expect(stripRows(page)).toEqual(["lead1", "w3", "fe2", "fe2-b"]);
    // A fact the host still sends once the slot is free says so, in the host's rule: nothing is worked out here.
    act(() => root?.render(
      <BoardPage bridge={bridge} board={{ ...board([fable({ limit: { ...movedLimit, next: { kind: "triesFirst" } } })]), change: 2 }} actions={actions()} />,
    ));
    expect(limitIn(row(page, "fe2"))?.next).toBe("Its next new task tries @fe2 first.");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("requests one project retry for simultaneous holds, keeping individual controls", async () => {
    const onSaid = vi.fn();
    const handlers = { ...actions(), canRetryQuota: true, onSaid };
    const credit = heldLimit({ kind: "credit", heading: "Out of credit" });
    delete credit.task;
    const members = [member("chief", { role: "chief", tier: null, limit: credit }), held(), rateLimited()];
    const page = drawn(board(members, false, [heldTask()]), handlers);
    const button = () => page.querySelector<HTMLButtonElement>(".quota-retry button");
    expect(button()?.textContent).toBe("Try all quota holds again");
    expect(tryAgain(page, "w3")).toBeDefined();
    await act(async () => button()?.click());
    expect(calls).toEqual([{ call: "projectRetryQuota" }]);
    expect(onSaid).toHaveBeenCalledWith("2 retries requested.");
    expect(changed).toBe(1);
    for (const shown of [board(members, true), board([held("w3", { stopped: true }), rateLimited(), fable()])]) {
      act(() => root?.render(<BoardPage bridge={bridge} board={shown} actions={handlers} />));
      expect(button()).toBeNull();
    }
    act(() => root?.render(<BoardPage bridge={bridge} board={board(members)} actions={actions()} />));
    expect(button()).toBeNull();
  });

  it("shows a Lead's swapped seat as a fact and offers no Try again for it, running or not; a later hold already swapped keeps its retry", () => {
    const swapped = heldLimit({ coverage: { state: "swapped", runsOn: "lead1-b" }, next: { kind: "notRunning" } });
    delete swapped.task;
    const again = heldLimit({ coverage: { state: "held", why: { reason: "alreadySwapped" } }, next: { kind: "notRunning" } });
    delete again.task;
    const lead = (over: Partial<MemberView>) => member("lead1", { role: "lead", tier: null, ...over });
    const shown = (over: Partial<MemberView>, change: number) => ({ ...board([lead(over), member("lead1-b", { role: "lead", tier: null, backupOf: "lead1" })]), change });
    const tools = (page: HTMLElement) => [...row(page, "lead1").querySelectorAll<HTMLButtonElement>(".row-tools .quiet-button")].map((one) => one.getAttribute("aria-label") ?? one.textContent);
    const fact = {
      tone: "neutral", line: "Usage limit reached · refused 14:02 · provider gave no reset time",
      coverage: "Seat now runs its backup's model; the refused runs are on @lead1-b", next: null,
    };
    // Its terminal runs on its backup's model: the fact is on its row and in the list, and there is nothing to try.
    const page = drawn(shown({ running: true, paneId: "pl", status: { state: "idle" }, terminals: [{ paneId: "pl", task: null, held: null, status: { state: "idle" }, running: true }], limit: swapped }, 1));
    expect(limitIn(row(page, "lead1"))).toEqual(fact);
    expect(stripRows(page)).toEqual(["lead1"]);
    expect(page.querySelector(".board-cooldowns")?.getAttribute("data-hold")).toBeNull();
    expect(tools(page)).not.toContain("Try @lead1 again now");
    expect(page.textContent).not.toMatch(TRY_AGAIN);
    // With its terminal ended, Start is the ordinary button it always was, and still no retry.
    act(() => root?.render(<BoardPage bridge={bridge} board={shown({ off: "ended", limit: swapped }, 2)} actions={actions()} />));
    expect(limitIn(row(page, "lead1"))).toEqual(fact);
    expect(tools(page)).toEqual(["Start"]);
    // A later refusal of the swapped seat is a hold of its own: that one is tried again.
    act(() => root?.render(<BoardPage bridge={bridge} board={shown({ off: "ended", limit: again }, 3)} actions={actions()} />));
    expect(limitIn(row(page, "lead1"))).toEqual({ ...fact, tone: "hold", coverage: "Blocked · both routes tried" });
    expect(tools(page)).toEqual(["Try @lead1 again now"]);
    // In a paused project neither is offered.
    act(() => root?.render(<BoardPage bridge={bridge} board={{ ...shown({ off: "ended", limit: again }, 4), project: { ...board([]).project, paused: true } }} actions={actions()} />));
    expect(tools(page)).toEqual([]);
    expect(calls).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("offers no Try again on a swapped Lead's own terminal card, and keeps it for a later hold already swapped", () => {
    const swapped = heldLimit({ coverage: { state: "swapped", runsOn: "lead1-b" }, next: { kind: "notRunning" } });
    delete swapped.task;
    const again = heldLimit({ coverage: { state: "held", why: { reason: "alreadySwapped" } }, next: { kind: "notRunning" } });
    delete again.task;
    const retry = (page: HTMLElement) => [...page.querySelectorAll<HTMLButtonElement>("button")].filter((one) => TRY_AGAIN.test(one.textContent ?? "")).map((one) => one.getAttribute("aria-label"));
    // Its terminal has ended: the card's panel offers Start, as for any ended terminal, and no retry.
    const page = card(member("lead1", { role: "lead", tier: null, off: "ended", limit: swapped }));
    expect(limitIn(page)).toMatchObject({ tone: "neutral", coverage: "Seat now runs its backup's model; the refused runs are on @lead1-b" });
    expect(retry(page)).toEqual([]);
    expect([...page.querySelectorAll(".terminal-off button")].map((one) => one.textContent)).toEqual(["Start"]);
    act(() => root?.unmount());
    document.body.replaceChildren();
    const held = card(member("lead1", { role: "lead", tier: null, off: "ended", limit: again }));
    expect(limitIn(held)).toMatchObject({ tone: "hold", coverage: "Blocked · both routes tried" });
    expect(retry(held)).toEqual(["Try @lead1 again now"]);
  });

  it("wakes a crowded cell's dialog once as a board pause ends, like every other view, and never sooner", () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 14 * MIN } });
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    const dialog = () => (
      <StackDialog title="In line · frontend" tasks={[waiting, task("T-599", { state: "lined" })]} members={[pausedFable()]} onOpen={() => undefined} onClose={() => undefined} />
    );
    act(() => root?.render(dialog()));
    expect(page.querySelector(".card-resting")?.textContent).toBe("@fe2 · Model unavailable");
    // One timer, for the pause's end: its clock time does not change, so nothing is drawn again before it.
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersToNextTimer());
    expect(Date.now() - NOW).toBe(14 * MIN);
    expect(page.querySelector(".card-resting")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("shows a live rate error with its task and Try again, and no hold, reset or mark on the task (QM-A07, QM-A34)", async () => {
    const page = drawn(board([rateLimited()], false, [task("T-12", { assignee: "w4" })]));
    expect(limitIn(row(page, "w4"))).toEqual({
      tone: "neutral", line: "Rate limited by provider on T-12", coverage: null, next: "Takes new tasks once @w4 finishes T-12",
    });
    expect(said(page, "w4", ".row-status")).toEqual(["Error: rate limit"]);
    const rated = row(page, "w4").querySelector(".card")!;
    expect(rated.querySelector(".card-refusal")).toBeNull();
    expect(rated.hasAttribute("data-hold")).toBe(false);
    expect(page.querySelector(".board-cooldowns")?.hasAttribute("data-hold")).toBe(false);
    expect(page.textContent).not.toMatch(/limit reached|reset|refused|on hold|Board pause/i);
    expect(vi.getTimerCount()).toBe(0);
    expect(tryAgain(page, "w4")?.getAttribute("aria-label")).toBe("Try @w4 again now: resumes T-12");
    await act(async () => tryAgain(page, "w4")?.click());
    expect(calls).toEqual([{ call: "memberStart", name: "w4" }]);
  });

  it("keeps the board's own pause as a clock time, drawn again once as each ends (QM-A26)", () => {
    const page = drawn(board([paused("w5"), older("w1"), member("w2")]));
    expect(said(page, "w5", ".row-status")).toEqual(["Board pause"]);
    expect(row(page, "w5").querySelector(".lamp")?.getAttribute("data-state")).toBe("cooldown");
    expect(limitIn(row(page, "w5"))).toEqual({ tone: "neutral", line: "Model unavailable · Board pause ends 15:14", coverage: null, next: null });
    // An older host's stored sentence becomes the board's fixed heading and the pause: no refusal is
    // claimed for this member, and nothing else is read from it.
    expect(limitIn(row(page, "w1"))).toEqual({ tone: "neutral", line: "On hold · Board pause ends 15:14", coverage: null, next: null });
    expect(page.textContent).not.toMatch(/70 h|resets|provider|refused|tries|retry/i);
    expect(tryAgain(page, "w5")?.getAttribute("aria-label")).toBe("Try @w5 again now: ends its board pause");
    // An older host's pause offers no retry: only the facts of a host of today do.
    expect(tryAgain(page, "w1")).toBeUndefined();
    expect(stripRows(page)).toEqual(["w5", "w1"]);
    // One wake, for the earlier end. Until then the words do not change: there is no countdown.
    expect(vi.getTimerCount()).toBe(1);
    const before = page.querySelector(".board-cooldowns")?.textContent;
    act(() => void vi.advanceTimersByTime(13 * MIN));
    expect(page.querySelector(".board-cooldowns")?.textContent).toBe(before);
    act(() => void vi.advanceTimersByTime(MIN));
    expect(said(page, "w5", ".row-status")).toEqual(["Ready"]);
    expect(row(page, "w5").querySelector(".lamp")?.getAttribute("data-state")).toBe("ready");
    expect(limitIn(row(page, "w5"))).toBeNull();
    expect(tryAgain(page, "w5")).toBeUndefined();
    expect(stripRows(page)).toEqual(["w1"]);
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(20_000));
    expect(said(page, "w1", ".row-status")).toEqual(["Ready"]);
    expect(page.querySelector(".board-cooldowns, [data-limit]")).toBeNull();
    // Nothing is left ticking once no pause has time left.
    expect(vi.getTimerCount()).toBe(0);
    expect(calls).toEqual([]);
  });

  it("keeps no clock for a usage, credit or rate limit, nor for a team with none (QM-A21)", () => {
    const credit = member("w6", { limit: heldLimit({ kind: "credit", heading: "Out of credit", task: "T-30", next: { kind: "afterHeld", task: "T-30" } }) });
    const page = drawn(board([held(), fable(), rateLimited(), credit], false, [heldTask(), movedTask()]));
    expect(stripRows(page)).toEqual(["w3", "fe2", "w4", "w6"]);
    expect(limitIn(row(page, "w6"))?.line).toBe("Out of credit · refused 14:02 on T-30 · does not reset by itself");
    expect(vi.getTimerCount()).toBe(0);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const none = drawn(board([member("w1")]));
    expect(none.querySelector(".board-cooldowns, [data-limit], .card-refusal")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says a stated reset has passed only when the board is drawn again: no timer waits for it (QM-A25)", () => {
    const shown = board([fable(), fableBackup()], false, [movedTask()]);
    const page = drawn(shown);
    act(() => void vi.advanceTimersByTime(2 * 60 * MIN));
    // Two hours on, nothing has been redrawn: no countdown, and no timer for the provider's reset.
    expect(limitIn(row(page, "fe2"))?.line).toBe(MOVED_LINE);
    expect(vi.getTimerCount()).toBe(0);
    act(() => root?.render(<BoardPage bridge={bridge} board={{ ...shown, change: 2 }} actions={actions()} />));
    expect(limitIn(row(page, "fe2"))?.line).toBe("Fable limit reached · refused 13:05 on T-21 · provider's stated reset 16:25 has passed");
    // The task is still with the backup, and the member is still marked: a passed reset frees nothing by itself.
    expect(limitIn(row(page, "fe2"))?.coverage).toBe("T-21 now with @fe2-b (backup)");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("leaves Start as the one button after the person's Stop, and offers nothing in a paused project", () => {
    const stopped = drawn(board([held("w3", { stopped: true, off: "stopped" })], false, [heldTask()]));
    expect(limitIn(row(stopped, "w3"))?.coverage).toBe("T-9 on hold · no backup");
    expect(said(stopped, "w3", ".row-tools .quiet-button")).toEqual(["Start"]);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const page = drawn(board([held("w3", { off: "paused" }), paused("w5", { off: "paused" })], true, [heldTask()]));
    expect(said(page, "w3", ".row-status")).toEqual(["Paused"]);
    expect(limitIn(row(page, "w3"))?.line).toBe(HELD_LINE);
    expect(limitIn(row(page, "w5"))?.line).toBe("Model unavailable · Board pause ends 15:14");
    expect(said(page, "w3", ".row-tools .quiet-button")).toEqual([]);
    expect(said(page, "w5", ".row-tools .quiet-button")).toEqual([]);
  });

  it("offers no Try again while the project is paused, from the project's own state, and offers it again on Resume (QM-A28)", () => {
    // What a host sends for a paused project: the same facts, with `notRunning`, which by itself
    // says nothing of a pause. No member here says it is paused: only the project does.
    const notRunning = { next: { kind: "notRunning" } } as const;
    const seat = heldLimit(notRunning);
    delete seat.task;
    const team = [
      member("lead1", { role: "lead", tier: null, limit: seat }),
      held("w3", { limit: heldLimit(notRunning) }),
      paused("w5"),
      older("w6"),
      // The person's Stop, and a stop the board could not confirm: each keeps its own guard after Resume.
      held("w8", { stopped: true, off: "stopped", limit: heldLimit({ task: "T-30", ...notRunning }) }),
      held("w9", { limit: heldLimit({ task: "T-31", ...notRunning }), boardLinks: [{ task: "T-31", state: "endUnconfirmed", sinceMs: NOW, action: "personStopThenStart" }] }),
    ];
    const tasks = [heldTask()];
    const shown = (isPaused: boolean, change: number) => ({ ...board(team, isPaused, tasks), change });
    const page = drawn(shown(true, 1));
    const names = ["lead1", "w3", "w5", "w6", "w8", "w9"];
    const facts = () => names.map((name) => limitIn(row(page, name)));
    const buttons = () => names.map((name) => [...row(page, name).querySelectorAll<HTMLButtonElement>(".row-tools .quiet-button")].map((one) => one.getAttribute("aria-label") ?? one.textContent));
    const strip = () => page.querySelector(".board-cooldowns")?.textContent;
    const card9 = () => [row(page, "w3").querySelector(".card")?.getAttribute("data-hold"), row(page, "w3").querySelector(".card-refusal")?.textContent];

    // Paused: every recorded fact is on show, and nothing offers a start of any kind.
    const whilePaused = facts();
    const stripPaused = strip();
    expect(whilePaused.map((one) => one?.coverage ?? one?.line)).toEqual([
      "Its work on hold · no backup", "T-9 on hold · no backup", "Model unavailable · Board pause ends 15:14",
      "On hold · Board pause ends 15:14", "T-30 on hold · no backup", "T-31 on hold · no backup",
    ]);
    expect(card9()).toEqual(["true", "On hold · no backup"]);
    expect(buttons()).toEqual([[], [], [], [], [], []]);
    expect(page.textContent).not.toMatch(TRY_AGAIN);

    // Resumed: the same facts, word for word, and Try again where the facts offer it. The person's
    // Stop leaves Start as the one button, and an unconfirmed stop still offers nothing.
    act(() => root?.render(<BoardPage bridge={bridge} board={shown(false, 2)} actions={actions()} />));
    expect(facts()).toEqual(whilePaused);
    expect(strip()).toBe(stripPaused);
    expect(card9()).toEqual(["true", "On hold · no backup"]);
    expect(buttons()).toEqual([
      ["Try @lead1 again now"], ["Try @w3 again now: resumes T-9"], ["Try @w5 again now: ends its board pause"], [], ["Start"], [],
    ]);

    // Paused again: the controls go, and not a word of the facts changes.
    act(() => root?.render(<BoardPage bridge={bridge} board={shown(true, 3)} actions={actions()} />));
    expect(facts()).toEqual(whilePaused);
    expect(strip()).toBe(stripPaused);
    expect(buttons()).toEqual([[], [], [], [], [], []]);
    expect(calls).toEqual([]);
  });

  it("offers no Try again on a terminal card while the project is paused, for a held worker and a refused seat, and offers it again on Resume (QM-A28)", () => {
    const notRunning = { next: { kind: "notRunning" } } as const;
    const seat = heldLimit(notRunning);
    delete seat.task;
    const cases: Array<[MemberView, string, string]> = [
      [held("w3", { limit: heldLimit(notRunning) }), "T-9 on hold · no backup", "Try @w3 again now: resumes T-9"],
      [member("chief", { role: "chief", tier: null, off: "ended", limit: seat }), "Its work on hold · no backup", "Try @chief again now"],
      [member("counsel", { role: "counsel", tier: null, off: "ended", limit: seat }), "Its work on hold · no backup", "Try @counsel again now"],
    ];
    for (const [who, coverage, name] of cases) {
      const page = document.createElement("div");
      document.body.append(page);
      root = createRoot(page);
      const own = (isPaused: boolean) => (
        <TerminalCard bridge={bridge} project="p" member={who} since={1} lit={false} paused={isPaused} onKeys={() => undefined} onChanged={() => undefined} />
      );
      const retry = () => [...page.querySelectorAll<HTMLButtonElement>("button")].filter((one) => TRY_AGAIN.test(one.textContent ?? "")).map((one) => one.getAttribute("aria-label"));
      act(() => root?.render(own(true)));
      const whilePaused = limitIn(page);
      expect(whilePaused?.coverage, who.name).toBe(coverage);
      expect(whilePaused?.tone, who.name).toBe("hold");
      expect(retry(), who.name).toEqual([]);
      expect(page.querySelector(".terminal-off button"), who.name).toBeNull();
      act(() => root?.render(own(false)));
      expect(limitIn(page), who.name).toEqual(whilePaused);
      expect(retry(), who.name).toEqual([name]);
      act(() => root?.render(own(true)));
      expect(limitIn(page), who.name).toEqual(whilePaused);
      expect(retry(), who.name).toEqual([]);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
    expect(calls).toEqual([]);
  });

  it("is Ready again on its terminal card as its pause ends, with no board news and nothing left ticking", () => {
    const page = card(paused("w1", {}, NOW + 15_000));
    const head = () => [page.querySelector(".terminal-status")?.textContent, page.querySelector(".terminal-head .lamp")?.getAttribute("data-state")];
    expect(head()).toEqual(["Board pause", "cooldown"]);
    expect(limitIn(page)).toEqual({ tone: "neutral", line: "Model unavailable · Board pause ends 15:00", coverage: null, next: null });
    expect(page.querySelector(".terminal-off button")?.getAttribute("aria-label")).toBe("Try @w1 again now: ends its board pause");
    // One wake, at the end of its pause: it shows no countdown, so nothing redraws it before.
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(14_999));
    expect(head()).toEqual(["Board pause", "cooldown"]);
    act(() => void vi.advanceTimersByTime(1));
    expect(head()).toEqual(["Ready", "ready"]);
    expect(limitIn(page)).toBeNull();
    expect(page.querySelector(".terminal-off button")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says the same on a held task's terminal card, expanded and collapsed, with Try again by its task", async () => {
    const page = card(held());
    // What the slot does next is the Board's to say: the card keeps to its own attempt.
    expect(limitIn(page)).toEqual({ tone: "hold", line: HELD_LINE, coverage: "T-9 on hold · no backup", next: null });
    expect(page.querySelector(".terminal-limit")?.getAttribute("data-tone")).toBe("hold");
    expect([page.querySelector(".terminal-off-what")?.textContent, page.querySelector(".terminal-off-why")?.textContent]).toEqual([
      "On hold.", "T-9 on hold · no backup. Nothing retries it by itself.",
    ]);
    const again = page.querySelector<HTMLButtonElement>(".terminal-off .primary-button")!;
    expect([again.textContent, again.getAttribute("aria-label")]).toEqual(["Try @w3 again now", "Try @w3 again now: resumes T-9"]);
    expect(vi.getTimerCount()).toBe(0);
    await act(async () => again.click());
    expect(calls).toEqual([{ call: "memberStart", name: "w3" }]);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // Folded to its head, the card keeps the one fact that needs the person, with the rest in its tip.
    const folded = card(held(), { collapsed: true });
    const note = folded.querySelector(".terminal-head > .terminal-note")!;
    expect([note.textContent, note.getAttribute("title")]).toEqual(["T-9 on hold · no backup", `${HELD_LINE} / T-9 on hold · no backup`]);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // A paused project offers no start of any kind.
    const inPaused = card(held("w3", { off: "paused" }), { paused: true });
    expect(limitIn(inPaused)?.coverage).toBe("T-9 on hold · no backup");
    expect(inPaused.querySelector(".terminal-off button")).toBeNull();
    expect(inPaused.textContent).not.toMatch(TRY_AGAIN);
  });

  it("names a refused standing seat by its seat, with Try again on the Chief's own card and none on its Board row", async () => {
    const seat = heldLimit({ next: { kind: "notRunning" } });
    delete seat.task;
    const chief = member("chief", { role: "chief", tier: null, model: "next-model", startedOn: "claude (old-model)", running: true, paneId: "pc", limit: seat });
    const page = drawn(board([chief]));
    // Next-start settings are not the model that was refused: only the name identifies the seat.
    expect(page.querySelector(".cooldown-member")?.textContent).toBe("@chief");
    expect(page.querySelector(".board-cooldowns")?.textContent).not.toContain("next-model");
    expect(limitIn(page.querySelector("tr.chief-lane"))).toEqual({
      tone: "hold", line: "Usage limit reached · refused 14:02 · provider gave no reset time", coverage: "Its work on hold · no backup", next: null,
    });
    expect(page.textContent).not.toMatch(TRY_AGAIN);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // Its terminal ended: the card's one button is Try again, by the seat's name alone.
    const own = card({ ...chief, running: false, paneId: null, off: "ended" });
    expect(limitIn(own)?.coverage).toBe("Its work on hold · no backup");
    expect([...own.querySelectorAll(".terminal-off button")].map((one) => one.textContent)).toEqual(["Try @chief again now"]);
    const again = own.querySelector<HTMLButtonElement>(".terminal-off button")!;
    expect(again.getAttribute("aria-label")).toBe("Try @chief again now");
    await act(async () => again.click());
    expect(calls).toEqual([{ call: "memberStart", name: "chief" }]);
  });

  it("keeps a held task's refusal on its member once the Chief or the person gave the task on, and marks neither its taker nor a retry (QM-A32)", () => {
    // What the host sends after `task assign T-9 w4`: @w3's fact is `moved` with who moved it, and its slot is free again.
    const given = (by: string) => ({ state: "moved", to: "w4", by }) as const;
    const team = (by: string, taker: Partial<MemberView> = {}) => [
      member("chief", { role: "chief", tier: null }),
      member("w3", { limit: heldLimit({ coverage: given(by), next: { kind: "triesFirst" } }) }),
      member("w3-b", { backupOf: "w3" }),
      member("w4", { running: true, paneId: "p9", status: { state: "working" }, ...taker }),
    ];
    const t9 = (by: string, over: Partial<TaskView> = {}) => task("T-9", {
      assignee: "w4", refusal: { member: "w3", heading: "Usage limit reached", atMs: clockAt(14, 2), coverage: given(by) }, ...over,
    });
    const card9 = (page: HTMLElement, state: string) => {
      const drawnCard = row(page, "w4").querySelector(`td[data-state="${state}"] .card`);
      return drawnCard ? [drawnCard.querySelector(".card-number")?.textContent, drawnCard.getAttribute("data-hold"), drawnCard.querySelector(".card-refusal")?.getAttribute("data-tone"), drawnCard.querySelector(".card-refusal")?.textContent] : null;
    };
    const page = drawn(board(team("chief"), false, [t9("chief")]));
    // The refused member keeps its own fact, neutral: nothing is on hold any more, and nothing is left to try.
    expect(limitIn(row(page, "w3"))).toEqual({
      tone: "neutral", line: HELD_LINE, coverage: "T-9 moved to @w4 by @chief", next: "Its next new task tries @w3 first.",
    });
    expect(said(page, "w3", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w3", ".row-tools .quiet-button")).toEqual([]);
    // The member that has it now is not marked for taking it, and neither is the backup that never did.
    expect(limitIn(row(page, "w4"))).toBeNull();
    expect(limitIn(row(page, "w3-b"))).toBeNull();
    expect(said(page, "w4", ".row-tools .quiet-button")).toEqual([]);
    // Its card is in the taker's row, and says whose attempt was refused and who moved it.
    expect(card9(page, "working")).toEqual(["T-9", null, "neutral", "from @w3 · Usage limit reached 14:02 · moved by @chief"]);
    expect(row(page, "w3").querySelector(".card")).toBeNull();
    expect(stripRows(page)).toEqual(["w3"]);
    expect(limitIn(page.querySelector(".board-cooldowns li"))).toEqual(limitIn(row(page, "w3")));
    expect(page.querySelector('.board-cooldowns[data-hold], .limit-coverage[role="status"], [data-hold="true"]')).toBeNull();
    expect(page.textContent).not.toMatch(TRY_AGAIN);
    expect(page.textContent).not.toMatch(OLD_WORDS);

    // Given by the person while the taker is busy: the task waits in the taker's line, with the same origin on its card.
    const busy = { terminals: [{ paneId: "p9", task: "T-11", held: null, status: { state: "working" } as const, running: true }] };
    const lined9 = board(team("you", busy), false, [task("T-11", { assignee: "w4" }), t9("you", { state: "lined" })]);
    act(() => root?.render(<BoardPage bridge={bridge} board={{ ...lined9, change: 2 }} actions={actions()} />));
    expect(limitIn(row(page, "w3"))?.coverage).toBe("T-9 moved to @w4 by you");
    expect(card9(page, "queued")).toEqual(["T-9", null, "neutral", "from @w3 · Usage limit reached 14:02 · moved by you"]);
    expect(row(page, "w4").querySelector('td[data-state="working"] .card-refusal')).toBeNull();
    expect(limitIn(row(page, "w4"))).toBeNull();

    // Accepted: the host sends nothing for either member, and nothing is left on show.
    const accepted = board([member("chief", { role: "chief", tier: null }), member("w3"), member("w3-b", { backupOf: "w3" }), member("w4")], false, [task("T-9", { assignee: "w4", state: "finished" })]);
    act(() => root?.render(<BoardPage bridge={bridge} board={{ ...accepted, change: 3 }} actions={actions()} />));
    expect(page.querySelector("[data-limit], .card-refusal, .board-cooldowns, [data-hold]")).toBeNull();
    expect(calls).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // In a crowded cell the task is listed in the cell's dialog by the same card, with the same words.
    const list = document.body.appendChild(document.createElement("div"));
    root = createRoot(list);
    act(() => root?.render(
      <StackDialog title="Queued · @w4" tasks={[task("T-12", { assignee: "w4", state: "lined" }), t9("chief", { state: "lined" })]} members={team("chief")} onOpen={() => undefined} onClose={() => undefined} />,
    ));
    expect([...list.querySelectorAll(".stack-cards .card")].map((one) => [one.querySelector(".card-number")?.textContent, one.getAttribute("data-hold"), one.querySelector(".card-refusal")?.textContent ?? null])).toEqual([
      ["T-12", null, null], ["T-9", null, "from @w3 · Usage limit reached 14:02 · moved by @chief"],
    ]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps a task whose move is blocked or under way in its own member's row, and only names the backup asked for (QM-A33, QM-A34)", () => {
    // The host's record while T-9 has not moved: it is still @w3's, and @w3-b is only where it was asked to go.
    const shown = (state: "blocked" | "moving", change: number) => ({
      ...board(
        [held("w3", { limit: heldLimit({ coverage: { state, to: "w3-b" } }) }), member("w3-b", { backupOf: "w3" }), member("w4", { tier: "complex" })],
        false,
        [task("T-9", { assignee: "w3", refusal: { member: "w3", heading: "Usage limit reached", atMs: clockAt(14, 2), coverage: { state, to: "w3-b" } } })],
      ),
      change,
    });
    const page = drawn(shown("blocked", 1));
    const card9 = () => {
      const drawnCard = row(page, "w3").querySelector(".card")!;
      return [drawnCard.querySelector(".card-number")?.textContent, drawnCard.getAttribute("data-hold"), drawnCard.querySelector(".card-refusal")?.getAttribute("data-tone"), drawnCard.querySelector(".card-refusal")?.textContent];
    };
    const elsewhere = () => ["w3-b", "w4"].map((name) => [row(page, name).querySelector(".card, [data-limit]"), tryAgain(page, name) ?? null]);
    const BLOCKED = "its terminal did not confirm its stop";

    // Blocked: on hold with its member, in amber, with its reason and the retry of that member. Nothing shows for the backup.
    expect(limitIn(row(page, "w3"))).toMatchObject({ tone: "hold", line: HELD_LINE, coverage: `Move of T-9 to @w3-b blocked: ${BLOCKED}` });
    expect(card9()).toEqual(["T-9", "true", "hold", `Move to @w3-b blocked: ${BLOCKED}`]);
    expect(tryAgain(page, "w3")?.getAttribute("aria-label")).toBe("Try @w3 again now: resumes T-9");
    expect(elsewhere()).toEqual([[null, null], [null, null]]);
    expect(page.querySelector(".board-cooldowns")?.getAttribute("data-hold")).toBe("true");
    expect([...page.querySelectorAll('.limit-coverage[role="status"]')].map((one) => one.textContent)).toEqual([`Move of T-9 to @w3-b blocked: ${BLOCKED}`]);
    expect(stripRows(page)).toEqual(["w3"]);

    // Under way: neither held nor moved yet. Neutral, with nothing to try, and the task still in @w3's row.
    act(() => root?.render(<BoardPage bridge={bridge} board={shown("moving", 2)} actions={actions()} />));
    expect(limitIn(row(page, "w3"))).toMatchObject({ tone: "neutral", line: HELD_LINE, coverage: "Moving T-9 to @w3-b" });
    expect(card9()).toEqual(["T-9", null, "neutral", "Moving to @w3-b"]);
    expect(tryAgain(page, "w3")).toBeUndefined();
    expect(elsewhere()).toEqual([[null, null], [null, null]]);
    expect(page.querySelector('.board-cooldowns[data-hold], .limit-coverage[role="status"], [data-hold="true"]')).toBeNull();
    expect(page.textContent).not.toMatch(/now with|moved to|\(backup\)/);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(calls).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("dates a refusal from an earlier day on every view of it, and marks no other member on the same harness (QM-A25, QM-A06)", () => {
    // The live case: a Pi member's allowance ran out yesterday, with no reset stated and no backup. Another Pi member is as it was.
    const yesterday = clockAt(14, 2, -1);
    const DATED = "Usage limit reached · refused Tue 14:02 on T-9 · provider gave no reset time";
    const w3 = held("w3", { harness: "pi", limit: heldLimit({ atMs: yesterday }) });
    const other = member("w2", { harness: "pi" });
    const page = drawn(board([w3, other], false, [heldTask()]));
    expect(limitIn(row(page, "w3"))).toEqual({
      tone: "hold", line: DATED, coverage: "T-9 on hold · no backup", next: "New tasks wait until T-9 is reassigned, resumed or cancelled",
    });
    // Its day is said in words, and its instant is the refusal's own: nothing is reckoned from now.
    const when = row(page, "w3").querySelector(".limit-line time")!;
    expect([when.textContent, when.getAttribute("datetime")]).toEqual(["Tue 14:02", new Date(yesterday).toISOString()]);
    expect(limitIn(page.querySelector(".board-cooldowns li"))).toEqual(limitIn(row(page, "w3")));
    expect(tryAgain(page, "w3")?.getAttribute("aria-label")).toBe("Try @w3 again now: resumes T-9");
    // The same harness is not the same refusal: the other Pi member has no mark, no list row and nothing to try.
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(limitIn(row(page, "w2"))).toBeNull();
    expect(tryAgain(page, "w2")).toBeUndefined();
    expect(stripRows(page)).toEqual(["w3"]);
    // A day on, it is still no pause and no countdown, and no provider's words are shown.
    expect(page.textContent).not.toMatch(/Board pause|Google|allowance|monthly|has passed|resets/i);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(vi.getTimerCount()).toBe(0);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // The collapsed rail's count carries the same dated words, and its own terminal card says them too.
    const rail = document.body.appendChild(document.createElement("div"));
    root = createRoot(rail);
    act(() => root?.render(<BoardRailReports members={[w3, other]} />));
    expect([...rail.querySelectorAll(".board-rail-report")].map((one) => [one.getAttribute("data-tone"), one.getAttribute("title")])).toEqual([
      ["hold", `@w3: ${DATED} / T-9 on hold · no backup`],
    ]);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const own = card(w3);
    expect(limitIn(own)).toEqual({ tone: "hold", line: DATED, coverage: "T-9 on hold · no backup", next: null });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says a failed Try again on the member's own row and card in the host's words, and claims nothing for a clean one (QM-A20)", async () => {
    // A host that answers `memberStart` as the test says: the reply is the only thing a view words.
    let reply: Awaited<ReturnType<Bridge["request"]>> = { kind: "ok" };
    const asked: BoardCall[] = [];
    const host: Bridge = {
      onEvent: () => () => undefined,
      request: async (request) => {
        if (request.op !== "board") return { kind: "ok" };
        asked.push(request.call);
        return reply;
      },
    };
    const started = (who: MemberView, failed: string | null): typeof reply => ({ kind: "board", reply: { reply: "memberStarted", member: who, failed } });
    const page = document.body.appendChild(document.createElement("div"));
    root = createRoot(page);
    act(() => root?.render(<BoardPage bridge={host} board={board([held(), member("w2")], false, [heldTask()])} actions={actions()} />));
    const problem = () => row(page, "w3").querySelector(".row-refused")?.textContent ?? null;
    const again = async () => act(async () => tryAgain(page, "w3")!.click());
    const stillHeld = () => [limitIn(row(page, "w3"))?.tone, limitIn(row(page, "w3"))?.coverage, tryAgain(page, "w3")?.getAttribute("aria-label")];

    // The stop was not confirmed: the task and that reason, as the host gave them. The hold stays, with its retry.
    reply = started(held(), "T-9: its terminal did not confirm its stop");
    await again();
    expect(problem()).toBe("failed to start: T-9: its terminal did not confirm its stop");
    expect(stillHeld()).toEqual(["hold", "T-9 on hold · no backup", "Try @w3 again now: resumes T-9"]);
    // The stop was confirmed and the launch failed: the launch's own reason, never the stop's.
    reply = started(held(), "T-9: no such folder");
    await again();
    expect(problem()).toBe("failed to start: T-9: no such folder");
    expect(stillHeld()).toEqual(["hold", "T-9 on hold · no backup", "Try @w3 again now: resumes T-9"]);
    // The host refused the request outright: its words, and no start said.
    reply = { kind: "error", code: "refused", message: "T-9: @w3's terminal did not confirm its stop" };
    await again();
    expect(problem()).toBe("T-9: @w3's terminal did not confirm its stop");
    // A clean start: the problem goes, and the row claims nothing. What changed is the host's next board to say.
    reply = started(member("w3", { running: true, paneId: "p10" }), null);
    await again();
    expect(problem()).toBeNull();
    expect(stillHeld()).toEqual(["hold", "T-9 on hold · no backup", "Try @w3 again now: resumes T-9"]);
    expect(page.textContent).not.toMatch(/restarted|cleared|failed/i);
    expect(asked).toEqual(Array(4).fill({ call: "memberStart", name: "w3" }));
    expect(changed).toBe(4);
    // No other member's row says anything of it.
    expect(row(page, "w2").querySelector(".row-refused")).toBeNull();
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // Its own terminal card: the same reply, the same words; and a refused seat's failure names no task.
    const seat = heldLimit({ next: { kind: "notRunning" } });
    delete seat.task;
    const chief = member("chief", { role: "chief", tier: null, off: "ended", limit: seat });
    const cases: Array<[MemberView, string, string]> = [
      [held(), "T-9: no such folder", "failed to start: T-9: no such folder"],
      [chief, "its terminal did not confirm its stop", "failed to start: its terminal did not confirm its stop"],
    ];
    for (const [who, failed, shown] of cases) {
      const own = document.body.appendChild(document.createElement("div"));
      root = createRoot(own);
      act(() => root?.render(<TerminalCard bridge={host} project="p" member={who} since={1} lit={false} onKeys={() => undefined} onChanged={() => undefined} />));
      const press = async () => act(async () => own.querySelector<HTMLButtonElement>(".terminal-off .primary-button")!.click());
      const bad = () => [...own.querySelectorAll('.terminal-note[data-tone="bad"]')].map((one) => one.textContent);
      reply = started(who, failed);
      await press();
      expect(bad(), who.name).toEqual([shown]);
      expect(limitIn(own)?.tone, who.name).toBe("hold");
      reply = started({ ...who, running: true, paneId: "p11" }, null);
      await press();
      expect(bad(), who.name).toEqual([]);
      expect(own.textContent, who.name).not.toMatch(/restarted|cleared|failed/i);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps an older host's pause on a terminal card as its heading and a clock time, with no Try again, expanded and folded (QM-A26)", () => {
    // Its terminal ended: Start is the card's ordinary button, and nothing of a retry, a refusal or a reset is said.
    const page = card(older("w1", { off: "ended" }));
    expect(limitIn(page)).toEqual({ tone: "neutral", line: "On hold · Board pause ends 15:14", coverage: null, next: null });
    const ends = page.querySelector("[data-limit] time")!;
    expect([ends.textContent, ends.getAttribute("datetime")]).toEqual(["15:14", new Date(NOW + 14 * MIN + 20_000).toISOString()]);
    expect([...page.querySelectorAll("button")].filter((one) => TRY_AGAIN.test(one.textContent ?? ""))).toEqual([]);
    expect(page.querySelector('button[aria-label^="Try "]')).toBeNull();
    expect(page.textContent).not.toMatch(/70 h|quota|resets|provider|refused|tries|retry/i);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    // Folded to its head: the heading, with the pause's end in its tip, and still no retry.
    const folded = card(older("w1", { off: "ended" }), { collapsed: true });
    const fact = folded.querySelector(".terminal-head > [data-limit]")!;
    expect([fact.className, fact.textContent, fact.getAttribute("title")]).toEqual(["terminal-meta", "On hold", "On hold · Board pause ends 15:14"]);
    expect(folded.querySelector('button[aria-label^="Try "]')).toBeNull();
    // One wake, for the pause's own end, and none after it.
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(14 * MIN + 20_000));
    expect(folded.querySelector("[data-limit]")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("the Board column", () => {
  const several = () => board([held(), fable(), fableBackup(), rateLimited()], false, [heldTask(), movedTask(), task("T-12", { assignee: "w4" })]);
  const HELD_NAME = `@w3: ${HELD_LINE} / T-9 on hold · no backup`;
  const OTHER_NAMES = `@fe2: ${MOVED_LINE} / T-21 now with @fe2-b (backup); @w4: Rate limited by provider on T-12`;

  it("counts holds in amber and other limits neutrally on the collapsed rail, with every name in its accessible name", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const page = await workspace(several());
    const rail = () => page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label');
    const counts = () => [...page.querySelectorAll(".board-rail-report")].map((one) => [one.getAttribute("data-tone"), one.getAttribute("title")]);
    expect(counts()).toEqual([["hold", HELD_NAME], ["neutral", OTHER_NAMES]]);
    // The button's own text is its accessible name: the counts first, each followed by its members' words.
    expect(rail()?.textContent).toBe(`Board · 1 on hold: ${HELD_NAME} · 2 limits: ${OTHER_NAMES}`);
    expect([...page.querySelectorAll(".board-rail-report .visually-hidden")].map((one) => one.textContent)).toEqual([`: ${HELD_NAME}`, `: ${OTHER_NAMES}`]);
    expect(rail()?.textContent).not.toMatch(OLD_WORDS);
    expect(vi.getTimerCount()).toBe(0);

    // Expanded, the same members are listed a row each, and Settings lists them in the same words.
    act(() => rail()!.click());
    expect(rail()).toBeNull();
    const strip = page.querySelector(".board-col .board-cooldowns")!;
    expect(stripRows(page)).toEqual(["w3", "fe2", "w4"]);
    await openSettings(page);
    const inSettings = page.querySelector("dialog .board-cooldowns")!;
    expect(inSettings.textContent).toBe(strip.textContent);
    // One view per page announces a hold: the Board's list. Settings repeats it silently.
    expect(page.querySelectorAll('.limit-coverage[role="status"]')).toHaveLength(1);
    expect(inSettings.querySelector('[role="status"]')).toBeNull();
    const slot = (name: string) => page.querySelector(`.slot-card[data-member="${name}"]`)!;
    const retry = (name: string) => [...slot(name).querySelectorAll("button")].filter((one) => /again/.test(one.textContent ?? "")).map((one) => one.getAttribute("aria-label"));
    expect(limitIn(slot("w3"))).toEqual(limitIn(row(page, "w3")));
    expect(slot("w3").querySelector(".member-cooldown")?.getAttribute("data-tone")).toBe("hold");
    expect(slot("w3").textContent).toContain("has T-9");
    expect(retry("w3")).toEqual(["Try @w3 again now: resumes T-9"]);
    expect(limitIn(slot("fe2"))).toEqual(limitIn(row(page, "fe2")));
    expect(slot("fe2").querySelectorAll(".member-cooldown")).toHaveLength(1);
    expect(retry("fe2")).toEqual([]);
    expect(retry("w4")).toEqual(["Try @w4 again now: resumes T-12"]);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(page.textContent).not.toMatch(/paid|upgrade|billing/i);
  });

  it("does not carry a limit into another project with the same member names", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const page = await workspace(several());
    const rail = () => page.querySelector(".board-col .col-rail-label")?.textContent;
    expect(rail()).toContain("1 on hold");
    expect(rail()).toContain("2 limits");
    await act(async () => page.querySelector<HTMLButtonElement>('.project[data-slug="q"] .project-select')!.click());
    expect(rail()).toBe("Board");
    await openSettings(page);
    expect(page.querySelector('.slot-card[data-member="fe2"]')).not.toBeNull();
    expect(page.querySelector('.slot-card[data-member="w3"]')).not.toBeNull();
    expect(page.querySelector(".member-cooldown, .board-cooldowns, .board-rail-report, [data-limit], .card-refusal")).toBeNull();
    expect(page.textContent).not.toMatch(/Fable|limit reached|Rate limited|on hold|Board pause|Try (@\S+ )?again|T-9|T-21/);
  });

  it("lists two members refused separately on the same harness a row each, and both by name on the rail (QM-A24)", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const other = held("w7", { limit: heldLimit({ atMs: clockAt(14, 30), task: "T-10", next: { kind: "afterHeld", task: "T-10" } }) });
    const page = await workspace(board([held(), other], false, [heldTask()]));
    const reports = [...page.querySelectorAll(".board-rail-report[data-tone]")];
    // The same heading on the same harness is still two members' own refusals: a count, and each name with its own words.
    expect(reports.map((one) => [one.getAttribute("data-tone"), one.firstChild?.nextSibling?.textContent])).toEqual([["hold", "2 on hold"]]);
    expect(reports[0]?.getAttribute("title")).toBe(
      `${HELD_NAME}; @w7: Usage limit reached · refused 14:30 on T-10 · provider gave no reset time / T-10 on hold · no backup`,
    );
    act(() => page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label')!.click());
    expect(stripRows(page)).toEqual(["w3", "w7"]);
    expect([...page.querySelectorAll(".board-cooldowns .limit-heading")].map((one) => one.textContent)).toEqual(["Usage limit reached", "Usage limit reached"]);
    expect([...page.querySelectorAll(".board-cooldowns .limit-coverage")].map((one) => one.textContent)).toEqual(["T-9 on hold · no backup", "T-10 on hold · no backup"]);
  });

  it("says the same of a refused Chief, a Counsel and a backup on the collapsed rail, a folded band, the list, their cards and Settings (QM-A27)", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const seat = (over: Partial<LimitView> = {}) => {
      const one = heldLimit({ next: { kind: "notRunning" }, ...over });
      delete one.task;
      return one;
    };
    // A backup refused in its turn has a fact of its own, beside its primary's.
    const backupToo = member("fe2-b", {
      role: "frontend", backupOf: "fe2", off: "ended",
      limit: heldLimit({ heading: "Opus limit reached", atMs: clockAt(13, 40), task: "T-21", coverage: { state: "held", why: { reason: "alreadyMoved" } }, next: { kind: "afterHeld", task: "T-21" } }),
    });
    const team = [
      member("chief", { role: "chief", tier: null, off: "ended", limit: seat() }),
      member("counsel", { role: "counsel", tier: null, off: "ended", limit: seat({ kind: "credit", heading: "Out of credit", atMs: clockAt(14, 10) }) }),
      fable(), backupToo,
    ];
    // Each member's words, once: every view below must say exactly these.
    const words: Record<string, string> = {
      chief: "Usage limit reached · refused 14:02 · provider gave no reset time / Its work on hold · no backup",
      counsel: "Out of credit · refused 14:10 · does not reset by itself / Its work on hold · no backup",
      fe2: `${MOVED_LINE} / T-21 now with @fe2-b (backup)`,
      "fe2-b": "Opus limit reached · refused 13:40 on T-21 · provider gave no reset time / T-21 on hold · already moved once",
    };
    const named = (...names: string[]) => names.map((name) => `@${name}: ${words[name]}`).join("; ");
    /** A drawn limit as one run of words, its tone first: what its lines say, with nothing of the slot's next task. */
    const wordsIn = (within: Element | null) => {
      const one = limitIn(within);
      return one ? [one.tone, [one.line, one.coverage].filter(Boolean).join(" / ")] : null;
    };
    const page = await workspace(board(team, false, [movedTask()]));

    // The collapsed rail: holds counted in amber and the rest neutrally, every member by name with its own words.
    const rail = () => page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label');
    expect([...page.querySelectorAll(".board-rail-report[data-tone]")].map((one) => [one.getAttribute("data-tone"), one.firstChild?.nextSibling?.textContent, one.getAttribute("title")])).toEqual([
      ["hold", "3 on hold", named("chief", "counsel", "fe2-b")], ["neutral", "1 limit", named("fe2")],
    ]);
    expect(rail()?.textContent).toBe(`Board · 3 on hold: ${named("chief", "counsel", "fe2-b")} · 1 limit: ${named("fe2")}`);

    // Expanded with its bands folded: the backup's hold and its primary's limit are counted apart on their band.
    act(() => rail()!.click());
    expect(page.querySelector('tr[data-member="fe2"], tr[data-member="fe2-b"]')).toBeNull();
    expect([...page.querySelectorAll('tbody[data-group="frontend"] .group-mark:is([data-mark="hold"], [data-mark="limit"])')]
      .map((one) => [one.getAttribute("data-mark"), one.firstChild?.textContent, one.getAttribute("title")])).toEqual([
      ["hold", "1 on hold", named("fe2-b")], ["limit", "1 limit", named("fe2")],
    ]);
    // The Chief's row is never folded, and a Counsel has no row: the list above words all four.
    expect(wordsIn(page.querySelector(".board-col tr.chief-lane"))).toEqual(["hold", words.chief]);
    expect(stripRows(page)).toEqual(["chief", "counsel", "fe2", "fe2-b"]);
    const listed = (within: string, name: string) => wordsIn(page.querySelector(`${within} .board-cooldowns li[data-limit-member="${name}"]`));
    expect(["chief", "counsel", "fe2", "fe2-b"].map((name) => listed(".board-col", name))).toEqual([
      ["hold", words.chief], ["hold", words.counsel], ["neutral", words.fe2], ["hold", words["fe2-b"]],
    ]);
    // A seat's own terminal card says the same, with its retry by the seat's name alone.
    for (const role of ["chief", "counsel"] as const) {
      const own = page.querySelector(`.terminal-card[data-role="${role}"]`);
      expect(wordsIn(own), role).toEqual(["hold", words[role]]);
      expect([...(own?.querySelectorAll('button[aria-label^="Try "]') ?? [])].map((one) => [one.textContent, one.getAttribute("aria-label")]), role).toEqual([
        [`Try @${role} again now`, `Try @${role} again now`],
      ]);
    }

    // Settings: the same list, each on its own card (a backup's under its primary's), and Try again where the facts offer it.
    await openSettings(page);
    expect(page.querySelector("dialog .board-cooldowns")?.textContent).toBe(page.querySelector(".board-col .board-cooldowns")?.textContent);
    expect(page.querySelector('dialog [role="status"]')).toBeNull();
    const inSettings = (name: string) => [...page.querySelectorAll(`dialog :is(.slot-card, .leader-card)[data-member="${name}"] .member-cooldown`)]
      .map((one) => [one.getAttribute("data-tone"), [one.querySelector(".limit-line")?.textContent, one.querySelector(".limit-coverage")?.textContent].filter(Boolean).join(" / ")]);
    expect(inSettings("chief")).toEqual([["hold", words.chief]]);
    expect(inSettings("counsel")).toEqual([["hold", words.counsel]]);
    expect(inSettings("fe2")).toEqual([["neutral", words.fe2], ["hold", words["fe2-b"]]]);
    expect([...page.querySelectorAll('dialog button[aria-label^="Try "]')].map((one) => [one.textContent, one.getAttribute("aria-label")])).toEqual([
      ["Try @chief again now", "Try @chief again now"],
      ["Try @counsel again now", "Try @counsel again now"],
      ["Try @fe2-b again now", "Try @fe2-b again now: resumes T-21"],
    ]);
    expect(page.textContent).not.toMatch(OLD_WORDS);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("lists each member on its own row and never groups by a shared reason, dropping only the ended pause", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const first = older("w1", { cooldownUntilMs: NOW + 1000 });
    const page = await workspace(board([first, older("fe2")]));
    const count = () => page.querySelector(".board-rail-report")?.firstChild?.nextSibling?.textContent;
    const names = () => page.querySelector(".board-rail-report")?.getAttribute("title");
    expect(page.querySelectorAll(".board-rail-report")).toHaveLength(1);
    expect(page.querySelector(".board-rail-report")?.getAttribute("data-tone")).toBe("neutral");
    expect(count()).toBe("2 limits");
    expect(names()).toBe("@w1: On hold · Board pause ends 15:00; @fe2: On hold · Board pause ends 15:14");
    act(() => void vi.advanceTimersByTime(1000));
    expect(count()).toBe("1 limit");
    expect(names()).toBe("@fe2: On hold · Board pause ends 15:14");
    act(() => page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label')!.click());
    expect(stripRows(page)).toEqual(["fe2"]);
    act(() => void vi.advanceTimersByTime(15 * MIN));
    expect(page.querySelector(".board-cooldowns, .board-rail-report")).toBeNull();
  });

  it("keeps a count on each folded band, with the words in the list above and no control there", () => {
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const page = drawn(several());
    expect(page.querySelector(".row-head")).toBeNull();
    const marks = (group: string) => [...page.querySelectorAll(`tbody[data-group="${group}"] .group-mark:is([data-mark="hold"], [data-mark="limit"])`)]
      .map((one) => [one.getAttribute("data-mark"), one.firstChild?.textContent, one.getAttribute("title")]);
    expect(marks("worker")).toEqual([["hold", "1 on hold", HELD_NAME], ["limit", "1 limit", "@w4: Rate limited by provider on T-12"]]);
    expect(marks("frontend")).toEqual([["limit", "1 limit", `@fe2: ${MOVED_LINE} / T-21 now with @fe2-b (backup)`]]);
    // Folded or not, the list above the bands words every one of them.
    expect(stripRows(page)).toEqual(["w3", "fe2", "w4"]);
    expect(limitIn(page.querySelector('.board-cooldowns li[data-limit-member="w3"]'))?.coverage).toBe("T-9 on hold · no backup");
    expect(page.querySelector(".board-cooldowns button")).toBeNull();
    expect(page.querySelector(".foryou-status")?.textContent).toBe("Nothing waiting");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("preserves the waiting task's words when opening a crowded cell", async () => {
    const tasks = [1, 2, 3, 4].map((n) => lined({ id: `T-${n}` }));
    const page = await workspace(board([pausedFable()], false, tasks));
    act(() => page.querySelector<HTMLButtonElement>(".stack")!.click());
    expect(page.querySelectorAll(".stack-cards .card-resting")).toHaveLength(4);
    expect(page.querySelector(".stack-cards .card-resting")?.textContent).toBe("@fe2 · Model unavailable");
    expect(page.querySelector(".stack-cards")?.textContent).not.toMatch(/retry|Board pause|claude-fable|Reported/i);
    act(() => void vi.advanceTimersByTime(15 * MIN));
    expect(page.querySelector(".stack-cards .card-resting")).toBeNull();
    expect(page.querySelectorAll(".stack-cards .card")).toHaveLength(4);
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
    expect(page.querySelector(".board-cooldowns")?.textContent).toContain("T-598 in line");
  });

  it("names each member of a routed slot on its own line and drops only the one whose pause ended", () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2, fe3" } });
    const page = drawn(board([
      older("fe2", { role: "frontend", cooldownUntilMs: NOW + 1000 }),
      older("fe3", { role: "frontend", cooldownReason: "repeated harness errors" }),
    ], false, [waiting]));
    const wait = () => page.querySelector(".card-resting")?.textContent;
    expect(wait()).toBe("@fe2 · On hold\n@fe3 · Paused after errors");
    act(() => void vi.advanceTimersByTime(1000));
    expect(wait()).toBe("@fe3 · Paused after errors");
  });

  it("never echoes an older host's stored sentence: a model name and a private suffix stay out", () => {
    const page = drawn(board([
      older("w1", { harness: "claude", model: "claude-opus-5-5" }),
      older("fe2", {
        role: "frontend", harness: "claude", modelName: "Fable 5.2", model: "fable",
        cooldownReason: "quota reached; resets in about 70 h 5 min: private harness reply\nsecret",
      }),
    ], false, [lined()]));
    expect([...page.querySelectorAll(".board-cooldowns .limit-heading")].map((one) => one.textContent)).toEqual(["On hold", "On hold"]);
    expect(page.querySelector('.board-cooldowns li[data-limit-member="w1"]')?.textContent).not.toContain("T-598");
    expect(page.querySelector('.board-cooldowns li[data-limit-member="fe2"] .cooldown-tasks')?.textContent).toBe("T-598 in line");
    expect(page.querySelector(".card-resting")?.textContent).toBe("@fe2 · On hold");
    expect(page.textContent).not.toMatch(/(Opus|Fable) limit|private harness|secret|70 h/);
  });

  it("uses the exact members from SlotWait, not the route's first row, and keeps the original task actions and needs", () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2, fe3", until_ms: NOW + 10_000 }, needs: ["T-22"], continueFrom: "T-20" });
    const open = vi.fn();
    const page = drawn(board([
      member("fe1", { role: "frontend", model: "unrelated" }), pausedFable(),
      older("fe3", { role: "frontend", model: "small", cooldownReason: "repeated harness errors" }),
    ], false, [waiting]), { ...actions(), onOpenTask: open });
    // Three primaries hold the slot: the card is in the line they share, on no member's row (BUC-02).
    expect(page.querySelector("tr[data-member] .card")).toBeNull();
    const short = page.querySelector<HTMLButtonElement>("tr.shared-queue .card")!;
    expect(short.textContent).toContain("Queued for standard frontend (after T-20)");
    expect(short.textContent).toContain("needs T-22");
    expect(short.querySelector(".card-resting")?.textContent).toBe("@fe2 · Model unavailable\n@fe3 · Paused after errors");
    expect(short.textContent).not.toMatch(/@fe1|claude-fable|small|Board pause|Reported/);
    act(() => short.click());
    expect(open).toHaveBeenCalledWith(waiting);
    expect(calls).toEqual([]);
    // A backup can free this slot before the named primary's own pause ends. No board event is needed.
    act(() => void vi.advanceTimersByTime(10_000));
    expect(short.querySelector(".card-resting")).toBeNull();
    expect(page.querySelector(".cooldown-tasks")).toBeNull();
    expect(tryAgain(page, "fe2")).toBeDefined();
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
    expect(page.querySelector(".cooldown-tasks")?.textContent).toBe("4 tasks in line");
    act(() => page.querySelector<HTMLButtonElement>(".stack")!.click());
    expect(open).toHaveBeenCalledWith("Queued · @fe2", [...tasks].reverse());
    expect(calls).toEqual([]);
  });

  it("shows a wait in the task drawer until the slot's time, with no retry action or extra requests", async () => {
    const waiting = lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 10_000 } });
    const shown = board([pausedFable()], false, [waiting]);
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<TaskDrawer task={waiting} board={shown} bridge={bridge} onClose={vi.fn()} onChanged={vi.fn()} />));
    expect(page.querySelector(".drawer-meta")?.textContent).toContain("@fe2 · claude-fable-5-2\nModel unavailable\nBoard pause ends 15:00");
    expect(page.textContent).not.toMatch(TRY_AGAIN);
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

describe("names and words that agree", () => {
  const HELD_NAME = `@w3: ${HELD_LINE} / T-9 on hold · no backup`;
  const OTHER_NAMES = `@fe2: ${MOVED_LINE} / T-21 now with @fe2-b (backup); @w4: Rate limited by provider on T-12`;
  const several = () => board([held(), fable(), fableBackup(), rateLimited()], false, [heldTask(), movedTask(), task("T-12", { assignee: "w4" })]);
  /** What a screen reader is given of `el`: its text, without what is hidden from it. */
  const read = (el: Element): string => [...el.childNodes]
    .map((node) => (node instanceof Element ? (node.getAttribute("aria-hidden") === "true" ? "" : read(node)) : node.textContent ?? ""))
    .join("");
  const times = (text: string, part: string) => text.split(part).length - 1;
  const retries = (within: ParentNode) => [...within.querySelectorAll<HTMLButtonElement>('button[aria-label^="Try "]')];
  /**
   * Each Try again as it is drawn: the words shown begin its name, in one piece; its name is the
   * one thing said of it; a pointer finds on its words what the name adds; and no two are alike.
   */
  const agree = (buttons: HTMLButtonElement[]) => {
    for (const one of buttons) {
      const name = one.getAttribute("aria-label") ?? "";
      const shown = one.textContent ?? "";
      expect(shown, name).toMatch(/^Try @\S+ again now$/);
      expect(name.startsWith(shown), name).toBe(true);
      expect([one.getAttribute("title"), one.getAttribute("aria-describedby"), one.getAttribute("aria-description")], name).toEqual([null, null, null]);
      expect(one.querySelector("[title]")?.getAttribute("title") ?? null, name).toBe(name === shown ? null : name);
      // Saying its words picks this button alone.
      expect(buttons.filter((other) => (other.getAttribute("aria-label") ?? "").includes(shown)), name).toEqual([one]);
    }
    const names = buttons.map((one) => one.getAttribute("aria-label"));
    expect(new Set(names).size).toBe(names.length);
  };
  /** The window's own style rules as written, those inside `@media`, `@container` and `@supports` too: a selector, and what it declares. */
  const styleRules = (...files: string[]) => {
    const rules: Array<{ selector: string; body: string }> = [];
    const walk = (text: string) => {
      let at = 0;
      while (at < text.length) {
        const open = text.indexOf("{", at);
        if (open < 0) break;
        let depth = 1;
        let close = open + 1;
        while (close < text.length && depth > 0) {
          if (text[close] === "{") depth += 1;
          if (text[close] === "}") depth -= 1;
          close += 1;
        }
        const head = text.slice(at, open).trim();
        const body = text.slice(open + 1, close - 1);
        if (/^@(media|container|supports)\b/.test(head)) walk(body);
        else if (!head.startsWith("@")) rules.push({ selector: head, body });
        at = close;
      }
    };
    for (const file of files) {
      walk(readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles", file), "utf8").replace(/\/\*[\s\S]*?\*\//g, ""));
    }
    return rules;
  };
  /** A list of selectors, apart: a comma inside brackets is not a break. */
  const selectorsOf = (list: string) => {
    const parts: string[] = [];
    let depth = 0;
    let from = 0;
    [...list].forEach((ch, at) => {
      if (ch === "(" || ch === "[") depth += 1;
      if (ch === ")" || ch === "]") depth -= 1;
      if (ch === "," && depth === 0) {
        parts.push(list.slice(from, at));
        from = at + 1;
      }
    });
    return [...parts, list.slice(from)].map((one) => one.trim()).filter(Boolean);
  };
  const matches = (el: Element, selector: string) => {
    try {
      return el.matches(selector);
    } catch {
      return false; // A pseudo-element, or a selector this DOM does not read: it is not this element's.
    }
  };
  /** Each value the rules that match `el` give `property`, in the order written. */
  const declared = (rules: ReturnType<typeof styleRules>, el: Element, property: string) => rules
    .filter(({ selector }) => selectorsOf(selector).some((one) => matches(el, one)))
    .flatMap(({ body }) => body.split(";").map((one) => one.split(":")).filter(([name]) => name?.trim() === property).map(([, ...value]) => value.join(":").trim()));
  const isAmber = (rules: ReturnType<typeof styleRules>, el: Element) =>
    ["color", "border-color", "background"].flatMap((property) => declared(rules, el, property)).some((value) => /var\(--amber\)|252, 211, 77/.test(value));

  it("shows on each Board row's Try again the words its name begins with: a seat, a primary, a backup, a rate error and a board pause", async () => {
    const again = heldLimit({ coverage: { state: "held", why: { reason: "alreadySwapped" } }, next: { kind: "notRunning" } });
    delete again.task;
    const backupToo = member("fe2-b", {
      role: "frontend", backupOf: "fe2", off: "ended",
      limit: heldLimit({ heading: "Opus limit reached", atMs: clockAt(13, 40), task: "T-21", coverage: { state: "held", why: { reason: "alreadyMoved" } }, next: { kind: "afterHeld", task: "T-21" } }),
    });
    const team = [member("lead1", { role: "lead", tier: null, off: "ended", limit: again }), held(), fable(), backupToo, rateLimited(), paused("w5")];
    const page = drawn(board(team, false, [heldTask(), movedTask(), task("T-12", { assignee: "w4" })]));
    const buttons = retries(page);
    expect(Object.fromEntries(buttons.map((one) => [one.closest("tr")?.getAttribute("data-member"), [one.textContent, one.getAttribute("aria-label")]]))).toEqual({
      lead1: ["Try @lead1 again now", "Try @lead1 again now"],
      w3: ["Try @w3 again now", "Try @w3 again now: resumes T-9"],
      "fe2-b": ["Try @fe2-b again now", "Try @fe2-b again now: resumes T-21"],
      w4: ["Try @w4 again now", "Try @w4 again now: resumes T-12"],
      w5: ["Try @w5 again now", "Try @w5 again now: ends its board pause"],
    });
    agree(buttons);
    // The primary whose task its backup took is offered none: the backup's button is the backup's own, and starts it.
    expect(retries(row(page, "fe2"))).toEqual([]);
    await act(async () => retries(row(page, "fe2-b"))[0]?.click());
    expect(calls).toEqual([{ call: "memberStart", name: "fe2-b" }]);
    // Its longer words wrap inside its button, which keeps to its row's width.
    const rules = styleRules("board.css");
    for (const one of buttons) {
      expect(declared(rules, one, "white-space"), one.textContent ?? "").toEqual(["normal"]);
      expect(declared(rules, one, "max-width"), one.textContent ?? "").toContain("100%");
    }
  });

  it("shows the same words on a terminal card's own Try again: by its task, by its seat, and for a board pause", () => {
    const seat = heldLimit({ next: { kind: "notRunning" } });
    delete seat.task;
    const cases: Array<[MemberView, string, string]> = [
      [held(), "Try @w3 again now", "Try @w3 again now: resumes T-9"],
      [member("chief", { role: "chief", tier: null, off: "ended", limit: seat }), "Try @chief again now", "Try @chief again now"],
      [paused("w5"), "Try @w5 again now", "Try @w5 again now: ends its board pause"],
    ];
    const rules = styleRules("board.css");
    for (const [who, shown, name] of cases) {
      const page = card(who);
      const buttons = retries(page);
      expect(buttons.map((one) => [one.className, one.textContent, one.getAttribute("aria-label")]), who.name).toEqual([["primary-button", shown, name]]);
      agree(buttons);
      expect(declared(rules, buttons[0]!, "white-space"), who.name).toEqual(["normal"]);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });

  it("shows a name whole where it is not its member's own, so that the words shown are always in the name", () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    act(() => root?.render(
      <>
        <TryAgain member="w3" name="Try @w3-b again now: resumes T-9" onClick={() => undefined} />
        <TryAgain member="chief" name="Try @chief again now" onClick={() => undefined} />
      </>,
    ));
    // Shown, named, and the tip on its words: none where the words shown are the whole name.
    expect(retries(page).map((one) => [one.textContent, one.getAttribute("aria-label"), one.querySelector("[title]")?.getAttribute("title") ?? null])).toEqual([
      ["Try @w3-b again now: resumes T-9", "Try @w3-b again now: resumes T-9", null],
      ["Try @chief again now", "Try @chief again now", null],
    ]);
  });

  it("reads a folded band's count and its members' words once, with the same words in a pointer's tip", () => {
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const page = drawn(several());
    const items = (group: string) => [...page.querySelectorAll(`tbody[data-group="${group}"] .group-marks > li`)].filter((li) => /hold|limit/.test(li.textContent ?? ""));
    const drawnAs = (group: string) => items(group).map((li) => {
      const pill = li.querySelector(".group-mark");
      return {
        read: read(li),
        // What a screen reader would be given a second time: a tip, a label or a description on anything it reads.
        again: [li, ...li.querySelectorAll("*")].filter((el) => !el.closest('[aria-hidden="true"]'))
          .flatMap((el) => ["title", "aria-label", "aria-description", "aria-describedby"].filter((name) => el.hasAttribute(name))),
        shown: pill ? [pill.getAttribute("data-mark"), pill.textContent, pill.getAttribute("title")] : null,
      };
    });
    expect(drawnAs("worker")).toEqual([
      { read: `1 on hold: ${HELD_NAME}`, again: [], shown: ["hold", "1 on hold", HELD_NAME] },
      { read: "1 limit: @w4: Rate limited by provider on T-12", again: [], shown: ["limit", "1 limit", "@w4: Rate limited by provider on T-12"] },
    ]);
    expect(drawnAs("frontend")).toEqual([
      { read: `1 limit: @fe2: ${MOVED_LINE} / T-21 now with @fe2-b (backup)`, again: [], shown: ["limit", "1 limit", `@fe2: ${MOVED_LINE} / T-21 now with @fe2-b (backup)`] },
    ]);
    // Each member's words are said once in its band, and the band announces nothing: the list above does.
    const band = page.querySelector('tbody[data-group="worker"] .group-marks')!;
    expect([times(read(band), HELD_LINE), times(read(band), "Rate limited by provider on T-12")]).toEqual([1, 1]);
    expect(band.querySelector('[role="status"]')).toBeNull();
    expect(page.querySelectorAll('.limit-coverage[role="status"]')).toHaveLength(1);
  });

  it("keeps every member's words in the collapsed rail's accessible name, once, and announces none of them there", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const page = await workspace(several());
    const rail = page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label')!;
    // Its text is its name: no label of its own replaces it, and its own tip says only what a press does.
    expect([rail.getAttribute("aria-label"), rail.getAttribute("aria-labelledby"), rail.getAttribute("title")]).toEqual([null, null, "Expand Board"]);
    expect(read(rail)).toBe(`Board · 1 on hold: ${HELD_NAME} · 2 limits: ${OTHER_NAMES}`);
    for (const words of [HELD_NAME, ...OTHER_NAMES.split("; ")]) expect(times(read(rail), words), words).toBe(1);
    // A count's tip is inside the button, on no element a screen reader reads apart from it.
    expect([...rail.querySelectorAll(".board-rail-report[data-tone]")].map((one) => one.getAttribute("title"))).toEqual([HELD_NAME, OTHER_NAMES]);
    expect(rail.querySelector('.board-rail-report[data-tone][role], .board-rail-report[data-tone] [role], [aria-live]')).toBeNull();
  });

  it("cuts short a rail's long report of board links and never its counts, by the styles as written", () => {
    const lost = held("w3", { boardLinks: [{ task: "T-9", state: "lost", sinceMs: NOW, action: "personInspect" }] });
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    act(() => root?.render(
      <div className="board-col" data-collapsed="true">
        <button type="button" className="col-rail-label" title="Expand Board">
          Board
          <BoardRailLinks members={[lost, rateLimited()]} />
          <BoardRailReports members={[lost, rateLimited()]} />
        </button>
      </div>,
    ));
    const rules = styleRules("board.css");
    const links = page.querySelector(".board-rail-report:not([data-tone]) > span")!;
    const counts = [...page.querySelectorAll(".board-rail-report[data-tone]")];
    expect(counts.map((one) => one.getAttribute("data-tone"))).toEqual(["hold", "neutral"]);
    // The link report's own words give way where the rail is short: clipped, with all of them in its tip.
    expect([declared(rules, links, "overflow"), declared(rules, links, "text-overflow")]).toEqual([["hidden"], ["ellipsis"]]);
    for (const count of counts) {
      // The rule that clips is the link report's: it is not the rule of a count's hidden names.
      expect(declared(rules, count.querySelector(".visually-hidden")!, "text-overflow"), count.textContent ?? "").toEqual([]);
      // A count is short, and whole: it neither shrinks nor is cut.
      expect(declared(rules, count, "flex"), count.textContent ?? "").toEqual(["none"]);
      expect(declared(rules, count, "white-space"), count.textContent ?? "").toEqual(["nowrap"]);
    }
  });

  it("lights the board's own pause plainly, and keeps amber for a hold's words, a paused project and what waits for the person", () => {
    const waiting = member("w6", { running: true, paneId: "p6", status: { state: "blocked", msg: "Allow writing b.txt?" } });
    const page = drawn(board([paused("w5"), member("w7", { off: "paused" }), waiting, held()], false, [heldTask()]));
    const lamp = (name: string) => row(page, name).querySelector(".row-title .lamp")!;
    expect(["w5", "w7", "w6"].map((name) => lamp(name).getAttribute("data-state"))).toEqual(["cooldown", "paused", "waiting"]);
    expect(said(page, "w5", ".row-status")).toEqual(["Board pause"]);
    const rules = styleRules("board.css");
    // Amber is only for a held task: the board's pause of a member is none, lamp or words.
    expect(isAmber(rules, lamp("w5"))).toBe(false);
    expect(declared(rules, lamp("w5"), "border-color")).toEqual(["var(--muted)"]);
    expect(isAmber(rules, row(page, "w5").querySelector(".row-status")!)).toBe(false);
    expect(isAmber(rules, row(page, "w5").querySelector("[data-limit] .limit-heading")!)).toBe(false);
    // The hold is: its heading and what the host did with it.
    expect(row(page, "w3").querySelector("[data-limit]")?.getAttribute("data-tone")).toBe("hold");
    expect(isAmber(rules, row(page, "w3").querySelector("[data-limit] .limit-coverage")!)).toBe(true);
    // A paused project, and a member that waits for the person, are as they were.
    expect(isAmber(rules, lamp("w7"))).toBe(true);
    expect(isAmber(rules, lamp("w6"))).toBe(true);
    expect(isAmber(rules, row(page, "w6").querySelector(".row-status")!)).toBe(true);
  });

  it("keeps a folded terminal card's limit to one line whatever its tone, with all of it in its tip", () => {
    const blocked = held("w3", { limit: heldLimit({ coverage: { state: "blocked", to: "w3-b" } }) });
    const long = "Move of T-9 to @w3-b blocked: its terminal did not confirm its stop";
    const cases: Array<[MemberView, string, string, string]> = [
      [blocked, "terminal-note", long, `${HELD_LINE} / ${long}`],
      [paused("w5"), "terminal-meta", "Model unavailable", "Model unavailable · Board pause ends 15:14"],
    ];
    const rules = styleRules("dock.css");
    for (const [who, tone, shown, tip] of cases) {
      const page = card(who, { collapsed: true });
      const fact = page.querySelector(".terminal-head > [data-limit]")!;
      expect([fact.className, fact.textContent, fact.getAttribute("title")], who.name).toEqual([tone, shown, tip]);
      // One line in a head that does not wrap: cut short where the card is narrow, never broken over lines.
      for (const [property, value] of [["white-space", "nowrap"], ["overflow", "hidden"], ["text-overflow", "ellipsis"], ["min-width", "0"]] as const) {
        expect([...new Set(declared(rules, fact, property))], `${who.name} ${property}`).toEqual([value]);
      }
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });

  it("keeps every line of a limit, a held task's card and Try again in the narrow Board's rules (< 680 px), by the styles as written (QM-A27)", () => {
    /** The rules written inside the `@container` blocks of `board.css` with exactly this condition, and how many such blocks there are. */
    const containerRules = (condition: string) => {
      const text = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/board.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
      const rules: Array<{ selector: string; body: string }> = [];
      let blocks = 0;
      for (let at = text.indexOf("@container"); at >= 0; at = text.indexOf("@container", at + 1)) {
        const open = text.indexOf("{", at);
        if (text.slice(at, open).trim() !== `@container ${condition}`) continue;
        blocks += 1;
        let depth = 1;
        let close = open + 1;
        let from = close;
        for (; close < text.length && depth > 0; close += 1) {
          if (text[close] === "{") depth += 1;
          if (text[close] !== "}") continue;
          depth -= 1;
          if (depth !== 1) continue;
          const [selector, ...body] = text.slice(from, close).split("{");
          rules.push({ selector: (selector ?? "").trim(), body: body.join("{") });
          from = close + 1;
        }
      }
      return { rules, blocks };
    };
    /** Whether a rule of `rules` takes `el`, or anything it is drawn inside, off the screen. */
    const hiddenBy = (rules: ReturnType<typeof styleRules>, el: Element) => {
      for (let node: Element | null = el; node; node = node.parentElement) {
        if (declared(rules, node, "display").includes("none") || declared(rules, node, "visibility").length > 0) return true;
      }
      return false;
    };
    // No layout runs here. The Board is drawn, and the rules of that width are read as written against it.
    const page = drawn(board([held(), fable(), fableBackup(), rateLimited(), paused("w5")], false, [heldTask(), movedTask(), task("T-12", { assignee: "w4" })]));
    const { rules: compact, blocks } = containerRules("(max-width: 679px)");
    expect(blocks).toBe(1);
    // These rules are read by this DOM: an empty cell of a row goes, and the cell that holds the held task's card stays, under its state's name.
    const emptyCell = row(page, "w3").querySelector("td:empty")!;
    const heldCell = row(page, "w3").querySelector(".card")!.closest("td")!;
    expect([hiddenBy(compact, emptyCell), hiddenBy(compact, heldCell)]).toEqual([true, false]);
    expect(heldCell.getAttribute("data-label")).toBe("Working");
    expect(compact.filter(({ selector, body }) => selector === ".kanban tbody td::before" && /content:\s*attr\(data-label\)/.test(body))).toHaveLength(1);

    // Every member's limit, each of its lines, each task's mark and each Try again is still drawn.
    const shown = [
      ...page.querySelectorAll(".kanban .row-limit, .kanban .row-limit :is(.limit-line, .limit-heading, .limit-coverage, .limit-next, time)"),
      ...page.querySelectorAll(".kanban .card-refusal, .kanban .card[data-hold], .kanban .row-status, .kanban button[aria-label^='Try ']"),
      ...page.querySelectorAll(".board-cooldowns li, .board-cooldowns :is(.cooldown-member, .limit-line, .limit-coverage, .limit-next)"),
    ];
    expect(page.querySelectorAll(".kanban .row-limit")).toHaveLength(4);
    expect(page.querySelectorAll(".kanban .card-refusal")).toHaveLength(2);
    expect(page.querySelectorAll(".kanban button[aria-label^='Try ']")).toHaveLength(3);
    expect(shown.filter((el) => hiddenBy(compact, el)).map((el) => `${el.className}: ${el.textContent}`)).toEqual([]);
    // Its words wrap and are never cut, clamped or kept to one line there, and amber is as it was.
    const all = styleRules("board.css");
    for (const el of page.querySelectorAll(".kanban .row-limit, .kanban .row-limit :is(.limit-line, .limit-coverage, .limit-next), .kanban .card-refusal")) {
      for (const property of ["text-overflow", "white-space", "-webkit-line-clamp", "overflow", "max-height", "color"]) {
        expect(declared(compact, el, property), `${el.className} ${property}`).toEqual([]);
      }
    }
    for (const limit of page.querySelectorAll(".kanban .row-limit")) {
      expect(declared(all, limit, "overflow-wrap")).toEqual(["anywhere"]);
      // The narrow row sets the limit's own size, as it does the status above it.
      expect(declared(compact, limit, "font-size")).toHaveLength(1);
    }
    // Try again stays in its row's flow, under the limit it acts on: only a row with icons alone tucks them into its corner.
    const tools = (name: string) => row(page, name).querySelector(".row-tools")!;
    expect(["w3", "w4", "w5"].map((name) => declared(compact, tools(name), "position"))).toEqual([[], [], []]);
    expect(["fe2", "fe2-b"].map((name) => declared(compact, tools(name), "position"))).toEqual([["absolute"], ["absolute"]]);
    for (const again of page.querySelectorAll(".kanban button[aria-label^='Try ']")) {
      expect([declared(compact, again, "white-space"), declared(all, again, "white-space")]).toEqual([[], ["normal"]]);
    }

    // The list above the rows has its own widths: each kind of line in one column beside the member, then all in one.
    const listed = page.querySelector('.board-cooldowns li[data-limit-member="w3"]')!;
    for (const [condition, column] of [["(max-width: 860px)", "2"], ["(max-width: 500px)", "1"]] as const) {
      const narrow = containerRules(condition);
      expect(narrow.blocks, condition).toBe(1);
      for (const part of [".limit-line", ".limit-coverage", ".limit-next"]) {
        expect(declared(narrow.rules, listed.querySelector(part)!, "grid-column"), `${condition} ${part}`).toEqual([column]);
        expect(hiddenBy(narrow.rules, listed.querySelector(part)!), `${condition} ${part}`).toBe(false);
      }
    }
  });

  it("retires moved refusal warnings from top Cooldowns strip, @fe2 member card, BoardRailReports, and Settings while preserving TaskDrawer provenance and active holds (m-6074)", async () => {
    // Owner alpha.38 repro: @fe2 hit quota on T-1900, @chief reassigned T-1900 to @fe1 (done
    // awaiting acceptance), and @fe2-backup was added. The host retires `fe2.limit` immediately
    // on move commit while keeping `T-1900`'s `Moved` refusal provenance intact.
    const fe1 = member("fe1", { role: "frontend", tier: "standard", harness: "agy", model: "gemini-4-neon-xhigh" });
    const fe2 = member("fe2", { role: "frontend", tier: "complex", harness: "claude", model: "claude-fable-5-2", off: "ready" });
    const fe2Backup = member("fe2-backup", { role: "frontend", tier: "complex", backupOf: "fe2", harness: "pi", model: "gemini-4-carbon", off: "ready" });
    const t1900 = task("T-1900", {
      title: "Polish Capabilities checks",
      state: "done",
      assignee: "fe1",
      result: "Done.",
      refusal: {
        member: "fe2",
        heading: "Fable limit reached",
        atMs: clockAt(13, 5),
        coverage: { state: "moved", to: "fe1", by: "chief" },
      },
    });

    // 1. BoardPage: BOTH top Cooldowns strip AND @fe2 member card have zero stale warning lines.
    const page = drawn(board([fe1, fe2, fe2Backup], false, [t1900]));
    expect(page.querySelector(".board-cooldowns")).toBeNull();
    expect(stripRows(page)).toEqual([]);
    expect(said(page, "fe2", ".row-status")).toEqual(["Ready"]);
    expect(row(page, "fe2").querySelector(".lamp")?.getAttribute("data-state")).toBe("ready");
    expect(limitIn(row(page, "fe2"))).toBeNull();
    expect(row(page, "fe2").querySelector(".row-limit")).toBeNull();
    expect(row(page, "fe2").textContent).not.toMatch(/Fable limit reached|moved to @fe1|tries @fe2 first/);
    // Provenance stays intact on T-1900's card under @fe1.
    const doneCard = row(page, "fe1").querySelector(".card")!;
    expect(doneCard.querySelector(".card-refusal")?.textContent).toBe("from @fe2 · Fable limit reached 13:05 · moved by @chief");

    // 2. Collapsed BoardRailReports omits @fe2 completely when only a moved refusal occurred.
    act(() => root?.render(<BoardRailReports members={[fe1, fe2, fe2Backup]} />));
    expect(page.textContent).toBe("");

    // 3. TaskDrawer still preserves full refusal provenance for T-1900 (T-1900 moved to @fe1 by @chief).
    const drawerBoard = board([fe1, fe2, fe2Backup], false, [t1900]);
    act(() => root?.render(
      <TaskDrawer bridge={bridge} board={drawerBoard} task={t1900} onClose={() => undefined} onChanged={() => undefined} />,
    ));
    expect(page.textContent).toContain("Fable limit reached · refused 13:05 on @fe2");
    expect(page.textContent).toContain("T-1900 moved to @fe1 by @chief");

    // 4. Active holds (Held / Blocked / Moving / Swapped) STILL render normally in top strip,
    // member cards, and BoardRailReports, while @fe2 stays clean beside them.
    const activeHeld = held("w3");
    const activeBlocked = held("w4", { limit: heldLimit({ task: "T-10", coverage: { state: "blocked", to: "w4-b" }, next: { kind: "afterHeld", task: "T-10" } }) });
    const activeMoving = member("w5", { limit: heldLimit({ task: "T-11", coverage: { state: "moving", to: "w5-b" }, next: { kind: "afterTask", task: "T-11", on: "w5" } }) });
    const swappedLimit = heldLimit({ coverage: { state: "swapped", runsOn: "lead1-b" }, next: { kind: "notRunning" } });
    delete swappedLimit.task;
    const activeSwapped = member("lead1", { role: "lead", tier: null, limit: swappedLimit });
    const mixedMembers = [activeSwapped, fe1, fe2, fe2Backup, activeHeld, activeBlocked, activeMoving];
    const mixedBoard = board(mixedMembers, false, [
      t1900,
      heldTask(),
      task("T-10", { assignee: "w4", refusal: { member: "w4", heading: "Usage limit reached", atMs: clockAt(14, 2), coverage: { state: "blocked", to: "w4-b" } } }),
      task("T-11", { assignee: "w5", refusal: { member: "w5", heading: "Usage limit reached", atMs: clockAt(14, 2), coverage: { state: "moving", to: "w5-b" } } }),
    ]);
    act(() => root?.render(<BoardPage bridge={bridge} board={mixedBoard} actions={actions()} />));
    expect(stripRows(page)).toEqual(["lead1", "w3", "w4", "w5"]);
    expect(limitIn(row(page, "fe2"))).toBeNull();
    expect(said(page, "fe2", ".row-status")).toEqual(["Ready"]);
    expect(limitIn(row(page, "w3"))?.coverage).toBe("T-9 on hold · no backup");
    expect(limitIn(row(page, "w4"))?.coverage).toContain("Move of T-10 to @w4-b blocked");
    expect(limitIn(row(page, "w5"))?.coverage).toBe("Moving T-11 to @w5-b");
    expect(limitIn(row(page, "lead1"))?.coverage).toBe("Seat now runs its backup's model; the refused runs are on @lead1-b");

    act(() => root?.render(<BoardRailReports members={mixedMembers} />));
    expect(page.textContent).toContain("2 on hold");
    expect(page.textContent).toContain("2 limits");
    expect(page.textContent).not.toContain("@fe2");

    // 5. Project Settings (SlotGrid) shows @fe2 as "ready" with zero limit lines.
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const appPage = await workspace(board([fe1, fe2, fe2Backup], false, [t1900]));
    await openSettings(appPage);
    const fe2Slot = appPage.querySelector('.slot-card[data-member="fe2"]')!;
    expect(fe2Slot.textContent).toContain("ready");
    expect(fe2Slot.querySelector("[data-limit]")).toBeNull();
    expect(appPage.querySelector(".board-cooldowns")).toBeNull();
  });
});
