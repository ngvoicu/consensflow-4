// @vitest-environment jsdom
// A resting member on the board (`TEAM-34`): its row says it is cooling down, why, and how long
// is left, and one press tries it again. The board is drawn for real and its clock moved.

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
import { TerminalCard } from "./TerminalCard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

const NOW = 1_800_000_000_000;
const MIN = 60_000;

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  ownHands: false,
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
  note: null,
  terminals: [],
  off: "ready",
  ...over,
});
const resting = (name: string, over: Partial<MemberView> = {}) =>
  member(name, { cooldownReason: "quota reached; resets in about 70 h 5 min", cooldownUntilMs: NOW + 14 * MIN + 20_000, ...over });
const fable = () => resting("fe2", {
  role: "frontend", harness: "claude", model: "claude-fable-5-2",
  cooldownReason: "Fable limit reached · routing pause 60 min · provider reset about 70 h 5 min after refusal",
});
const lined = (over: Partial<TaskView> = {}): TaskView => ({
  id: "T-598", title: "Check the menu", brief: "", state: "lined", assignee: null, result: null, checked: null,
  changedAtMs: NOW, routed: { role: "frontend", tier: "standard", asked: null },
  slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 14 * MIN + 20_000 },
  ...over,
});
const board = (members: MemberView[], paused = false): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused },
  members,
  tasks: [],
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
  const second = board([member("fe2", { role: "frontend" })]);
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
const said = (page: HTMLElement, name: string, selector: string) => [...row(page, name).querySelectorAll(selector)].map((one) => one.textContent);
const tryAgain = (page: HTMLElement, name: string) =>
  [...row(page, name).querySelectorAll<HTMLButtonElement>(".row-tools .quiet-button")].find((button) => button.textContent === "Try again");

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

describe("a resting member on the board", () => {
  it("is cooling down in amber, with why and how long, and one press tries it again", async () => {
    const page = drawn(board([resting("w1"), member("w2")]));
    expect(said(page, "w1", ".row-status")).toEqual(["Cooling down"]);
    expect(row(page, "w1").querySelector(".row-status")?.getAttribute("data-state")).toBe("cooldown");
    expect(row(page, "w1").querySelector(".lamp")?.getAttribute("data-state")).toBe("cooldown");
    expect(said(page, "w1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~14m"]);
    // A member that is not resting is as it was.
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w2", ".row-held")).toEqual([]);
    expect(tryAgain(page, "w2")).toBeUndefined();

    await act(async () => tryAgain(page, "w1")?.click());
    expect(calls).toEqual([{ call: "memberStart", name: "w1" }]);
    expect(changed).toBe(1);
    expect(row(page, "w1").querySelector(".row-refused")).toBeNull();
  });

  it("counts down on its own, and is Ready again with no note or button once the rest is over", () => {
    const page = drawn(board([resting("w1"), resting("w2", { cooldownUntilMs: NOW + 10_000 })]));
    // Right as a rest ends, not at the next half minute; then every half minute for the other.
    act(() => void vi.advanceTimersByTime(10_000));
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~14m"]);
    act(() => void vi.advanceTimersByTime(30_000));
    expect(said(page, "w1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~13m"]);
    act(() => void vi.advanceTimersByTime(14 * MIN));
    expect(said(page, "w1", ".row-status")).toEqual(["Ready"]);
    expect(row(page, "w1").querySelector(".lamp")?.getAttribute("data-state")).toBe("ready");
    expect(said(page, "w1", ".row-held")).toEqual([]);
    expect(tryAgain(page, "w1")).toBeUndefined();
    // Nothing is left ticking once no cooldown has time left, nor when none ever had.
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps no clock for a team with no cooldown", () => {
    const page = drawn(board([member("w1")]));
    expect(page.querySelector(".board-cooldowns")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says why under an error or a stopped member too, where Start is the one button", () => {
    const page = drawn(
      board([
        resting("w1", { running: true, paneId: "p1", status: { state: "error", msg: "rate limit" } }),
        resting("w2", { stopped: true, off: "stopped" }),
      ]),
    );
    expect(said(page, "w1", ".row-status")).toEqual(["Error: rate limit"]);
    expect(said(page, "w1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~14m"]);
    expect(tryAgain(page, "w1")).toBeDefined();
    expect(said(page, "w2", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~14m"]);
    expect(said(page, "w2", ".row-tools .quiet-button")).toEqual(["Start"]);
  });

  it("is Ready again on its terminal card as its rest ends, with no board news and nothing left ticking", () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    const idle = resting("w1", { cooldownUntilMs: NOW + 15_000 });
    act(() => root?.render(<TerminalCard bridge={bridge} project="p" member={idle} since={1} lit={false} onKeys={() => undefined} onChanged={() => undefined} />));
    const head = () => [page.querySelector(".terminal-status")?.textContent, page.querySelector(".terminal-head .lamp")?.getAttribute("data-state")];
    expect(head()).toEqual(["Cooling down", "cooldown"]);
    // One wake, at the end of its rest: it shows no countdown, so nothing redraws it before.
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(14_999));
    expect(head()).toEqual(["Cooling down", "cooldown"]);
    act(() => void vi.advanceTimersByTime(1));
    expect(head()).toEqual(["Ready", "ready"]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not offer Try again while the project is paused", () => {
    const page = drawn(board([resting("w1", { off: "paused" })], true));
    expect(said(page, "w1", ".row-status")).toEqual(["Paused"]);
    expect(said(page, "w1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~14m"]);
    expect(tryAgain(page, "w1")).toBeUndefined();
  });
});

describe("the Board column", () => {
  it("shows a Pi quota report with no backup or reset, leaving the other provider ready", async () => {
    // Reduced BoardView after a refused turn. No provider text or transcript enters the fixture.
    const model = "google-ai-ultra/gemini-4-carbon";
    const affected = resting("w1", {
      harness: "pi", model, modelName: model, running: true, paneId: "p1", status: { state: "error" },
      cooldownReason: "quota reached", cooldownUntilMs: NOW + 11 * MIN + 20_000,
    });
    const other = member("w2", { harness: "pi", model: "other-provider/another-model" });
    const view = board([affected, other]);
    view.tasks.push({
      id: "T-1", title: "Check the menu", brief: "", state: "working", assignee: "w1", result: null,
      checked: null, changedAtMs: NOW, routed: null,
    });
    const page = await workspace(view);
    const report = page.querySelector(".board-cooldowns")!;
    expect(report.querySelectorAll("li")).toHaveLength(1);
    expect(report.textContent).toContain(`@w1 · ${model}`);
    expect(report.textContent).toContain("No backup");
    expect(report.textContent).toContain("Reported · quota reached");
    expect(report.textContent).toContain("Board pause ends in ~11m");
    expect(report.querySelector(".cooldown-reset")?.textContent).toBe("Provider reset unknown");
    expect(report.textContent).not.toMatch(/w2|other-provider|in line|account quota/i);
    expect(said(page, "w1", ".row-status")).toEqual(["Error"]);
    expect(tryAgain(page, "w1")).toBeDefined();
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w2", ".row-held")).toEqual([]);
    expect(tryAgain(page, "w2")).toBeUndefined();
    expect(page.querySelector(".card-resting")).toBeNull();
    act(() => page.querySelector<HTMLButtonElement>('[aria-label="Hide Board"]')!.click());
    const rail = page.querySelector(".board-rail-report")!;
    expect(rail.textContent).toContain("quota reached");
    expect(rail.textContent).toContain("@w1");
    expect(rail.textContent).not.toMatch(/w2|reset|11m|Pi/);
    await openSettings(page);
    expect(page.querySelector("dialog .board-cooldowns")?.textContent).toBe(report.textContent);
    const slot = page.querySelector('.slot-card[data-member="w2"]')!;
    expect(slot.textContent).toContain("ready");
    expect(slot.querySelector(".member-cooldown")).toBeNull();
    expect(page.textContent).not.toMatch(/paid|upgrade|billing|provider reset ~|Pi unavailable/i);
    act(() => void vi.advanceTimersByTime(12 * MIN));
    expect(page.querySelector(".board-rail-report, .board-cooldowns, .member-cooldown")).toBeNull();
    // A Board timer expiring says nothing about a fresh attempt.
    expect(said(page, "w1", ".row-status")).toEqual(["Error"]);
  });

  it("keeps a Google pause visible after cancellation without implying a retry of the replaced task", async () => {
    const ad1 = resting("ad1", {
      role: "advisor", harness: "pi", model: "google-ai-ultra/gemini-4-carbon",
      cooldownReason: "quota reached", cooldownUntilMs: NOW + 11 * MIN,
    });
    const ad2 = member("ad2", {
      role: "advisor", harness: "pi", model: "other-provider/another-model",
      running: true, paneId: "p2", status: { state: "working" },
    });
    const view = board([ad1, ad2]);
    const common = { title: "Check the menu", brief: "", result: null, checked: null, changedAtMs: NOW, routed: null };
    view.tasks.push(
      { ...common, id: "T-614", state: "cancelled", assignee: "ad1" },
      { ...common, id: "T-617", state: "working", assignee: "ad2" },
    );
    const page = await workspace(view);
    const report = page.querySelector(".board-cooldowns")!;
    expect(report.textContent).toContain("@ad1 · google-ai-ultra/gemini-4-carbon");
    expect(report.textContent).toContain("Board pause ends in ~11m");
    expect(report.querySelector(".cooldown-reset")?.textContent).toBe("Provider reset unknown");
    expect(report.textContent).not.toMatch(/T-614|T-617|ad2|in line/);
    expect(page.querySelector(".cooldown-tasks, .card-resting")).toBeNull();
    expect(said(page, "ad1", ".row-held")).toEqual(["Reported · quota reached (scope unknown) · Board pause ends in ~11m"]);
    expect(said(page, "ad2", ".row-status")).toEqual(["Working"]);
    expect(said(page, "ad2", ".row-held")).toEqual([]);
    await openSettings(page);
    const slot = page.querySelector('.slot-card[data-member="ad1"]')!;
    expect(slot.textContent).toContain("Board pause ends in ~11m");
    expect(slot.textContent).not.toMatch(/busy|T-614/);
    expect(page.querySelector("dialog .board-cooldowns")?.textContent).toBe(report.textContent);
    expect(page.textContent).not.toMatch(/retry|scheduled|provider reset ~/i);
    act(() => void vi.advanceTimersByTime(MIN));
    expect(report.textContent).toContain("Board pause ends in ~10m");
    expect(slot.textContent).toContain("Board pause ends in ~10m");
    act(() => void vi.advanceTimersByTime(10 * MIN));
    expect(page.querySelector(".board-cooldowns, .member-cooldown")).toBeNull();
    expect(said(page, "ad2", ".row-status")).toEqual(["Working"]);
  });

  it("omits the missing-backup label on backed primaries, backups and roles without backups", () => {
    const page = drawn(board([
      resting("w1"), resting("w1-backup", { backupOf: "w1" }),
      resting("counsel", { role: "counsel", tier: null }),
      resting("designer", { role: "designer", tier: null }),
    ]));
    expect(page.querySelectorAll(".board-cooldowns li")).toHaveLength(4);
    expect(page.querySelector(".cooldown-backup")).toBeNull();
  });

  it("keeps the affected member and reason on the actual collapsed rail, including through expansion and expiry", async () => {
    const fe2 = { ...fable(), cooldownReason: "Fable limit reached · routing pause 60 min · provider reset about 68 h 0 min after refusal" };
    const page = await workspace({ ...board([member("w1", { model: "Opus" }), fe2]), tasks: [lined()] });
    const fold = () => page.querySelector<HTMLButtonElement>('[aria-label="Hide Board"]')!.click();
    const rail = () => page.querySelector<HTMLButtonElement>('.board-col[data-collapsed="true"] .col-rail-label');
    act(fold);
    expect(rail()?.textContent).toContain("Fable limit reached · @fe2");
    expect(rail()?.textContent).not.toMatch(/w1|Opus|Try again|reset|routing pause|retry/i);
    act(() => rail()!.click());
    expect(rail()).toBeNull();
    const waiting = page.querySelector(".board-col .card-resting");
    expect(waiting?.textContent).toBe("@fe2 · Fable limit reached");
    act(fold);
    await openSettings(page);
    const summaries = [...page.querySelectorAll(".board-cooldowns")];
    expect(summaries).toHaveLength(2);
    act(() => void vi.advanceTimersByTime(MIN));
    for (const summary of summaries) {
      expect(summary.textContent).toContain("Board pause ends in ~13m");
      expect(summary.querySelector(".cooldown-reset")?.textContent).toBe("Provider reset ~68h after refusal");
      expect(summary.textContent).not.toMatch(/60 min|retry|restart|Opus/i);
    }
    act(() => void vi.advanceTimersByTime(15 * MIN));
    expect(rail()?.textContent).toBe("Board");
    expect(page.querySelector(".board-cooldowns, .card-resting")).toBeNull();
  });

  it("does not carry reports into another project with the same member name", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const page = await workspace(board([resting("w1"), fable()]));
    const rail = () => page.querySelector(".board-col .col-rail-label")?.textContent;
    expect(rail()).toContain("2 members");
    expect(rail()).toContain("quota reached (scope unknown) · @w1");
    expect(rail()).toContain("Fable limit reached · @fe2");
    await act(async () => page.querySelector<HTMLButtonElement>('.project[data-slug="q"] .project-select')!.click());
    expect(rail()).toBe("Board");
    await openSettings(page);
    expect(page.querySelector('.slot-card[data-member="fe2"]')).not.toBeNull();
    expect(page.querySelector(".member-cooldown, .board-cooldowns, .board-rail-report")).toBeNull();
    expect(page.textContent).not.toMatch(/Fable|quota reached|Provider reset|Try again/);
  });

  it("groups a shared report on the rail and removes only the expired name", async () => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    const page = await workspace(board([resting("w1", { cooldownUntilMs: NOW + 1000 }), resting("fe2")]));
    const report = () => page.querySelector(".board-rail-report span:last-child")?.textContent;
    expect(report()).toBe("quota reached (scope unknown) · @w1, @fe2");
    act(() => void vi.advanceTimersByTime(1000));
    expect(report()).toBe("quota reached (scope unknown) · @fe2");
  });

  it("preserves the waiting task's report when opening a crowded cell", async () => {
    const tasks = [1, 2, 3, 4].map((n) => lined({ id: `T-${n}` }));
    const page = await workspace({ ...board([fable()]), tasks });
    act(() => page.querySelector<HTMLButtonElement>(".stack")!.click());
    expect(page.querySelectorAll(".stack-cards .card-resting")).toHaveLength(4);
    expect(page.querySelector(".stack-cards .card-resting")?.textContent).toBe("@fe2 · Fable limit reached");
    expect(page.querySelector(".stack-cards")?.textContent).not.toMatch(/retry|Board pause|claude-fable|Reported/i);
    act(() => void vi.advanceTimersByTime(15 * MIN));
    expect(page.querySelector(".stack-cards .card-resting")).toBeNull();
    expect(page.querySelectorAll(".stack-cards .card")).toHaveLength(4);
  });
});

describe("why a task is in line", () => {
  it("names the assignee once on a short card and opens its full report in the drawer", async () => {
    const task = lined({ assignee: "fe2", routed: null });
    const page = await workspace({ ...board([fable()]), tasks: [task] });
    const card = page.querySelector<HTMLButtonElement>(".board-col .card")!;
    expect(card.textContent).toContain("Queued for @fe2");
    expect(card.textContent?.match(/@fe2/g)).toHaveLength(1);
    expect(card.querySelector(".card-resting")?.textContent).toBe("Fable limit reached");
    expect(card.textContent).not.toMatch(/Reported|claude-fable|Board pause|Provider reset|retry/i);
    await act(async () => card.click());
    const detail = page.querySelector(".drawer-meta .card-resting");
    expect(detail?.textContent).toBe("@fe2 · claude-fable-5-2\nReported · Fable limit reached\nBoard pause ends in ~14m");
    expect(page.querySelector(".board-cooldowns")?.textContent).toContain("Provider reset ~70h 5m after refusal");
  });

  it("groups matching reports for a routed slot and drops only expired names", () => {
    const task = lined({ slotWait: { reason: "resting", member: "fe2, fe3" } });
    const page = drawn({ ...board([
      resting("fe2", { role: "frontend", cooldownUntilMs: NOW + 1000 }),
      resting("fe3", { role: "frontend" }),
    ]), tasks: [task] });
    const wait = () => page.querySelector(".card-resting")?.textContent;
    expect(wait()).toBe("@fe2, @fe3 · quota reached (scope unknown)");
    act(() => void vi.advanceTimersByTime(1000));
    expect(wait()).toBe("@fe3 · quota reached (scope unknown)");
  });

  it("shows a named limit even with folded groups, leaving unrelated models and the person's queue alone", () => {
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const page = drawn({ ...board([member("w1", { harness: "claude", model: "claude-opus-5-5" }), fable()]), tasks: [lined()] });
    expect(page.querySelector(".row-head")).toBeNull();
    expect(page.querySelector(".foryou-status")?.textContent).toBe("Nothing waiting");
    const summary = page.querySelector(".board-cooldowns")!;
    expect(summary.querySelectorAll("li")).toHaveLength(1);
    expect(summary.querySelector("button")).toBeNull();
    expect(summary.textContent).toContain("@fe2 · claude-fable-5-2");
    expect(summary.textContent).toContain("T-598 in line");
    expect(summary.textContent).toContain("Fable limit reached");
    expect(summary.textContent).toContain("Board pause ends in ~14m");
    expect(summary.textContent).toContain("Provider reset ~70h 5m after refusal");
    expect(summary.textContent).not.toMatch(/w1|opus|60 min|routing pause|retry/i);
    act(() => void vi.advanceTimersByTime(MIN));
    expect(summary.textContent).toContain("Board pause ends in ~13m");
    expect(summary.textContent).toContain("Provider reset ~70h 5m after refusal");
    act(() => void vi.advanceTimersByTime(14 * MIN));
    expect(page.querySelector(".board-cooldowns")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps legacy shared quota holds generic, even when a model name and a private error suffix are present", () => {
    const page = drawn({ ...board([
      resting("w1", { harness: "claude", model: "claude-opus-5-5" }),
      resting("fe2", {
        role: "frontend", harness: "claude", modelName: "Fable 5.2", model: "fable",
        cooldownReason: "quota reached; resets in about 70 h 5 min: private harness reply\nsecret",
      }),
    ]), tasks: [lined()] });
    expect([...page.querySelectorAll(".board-cooldowns strong")].map((one) => one.textContent)).toEqual([
      "Reported · quota reached (scope unknown)", "Reported · quota reached (scope unknown)",
    ]);
    expect(page.querySelector(".board-cooldowns li")?.textContent).not.toContain("T-598");
    expect(page.querySelector(".card-resting")?.textContent).toBe("@fe2 · quota reached (scope unknown)");
    expect(page.textContent).not.toMatch(/(Opus|Fable) limit|private harness|secret/);
  });

  it("uses the exact members from SlotWait, not the route's first row, and keeps the original task actions and needs", () => {
    const task = lined({ slotWait: { reason: "resting", member: "fe2, fe3", until_ms: NOW + 10_000 }, needs: ["T-22"], continueFrom: "T-20" });
    const open = vi.fn();
    const page = drawn({ ...board([
      member("fe1", { role: "frontend", model: "unrelated" }), fable(),
      resting("fe3", { role: "frontend", model: "small", cooldownReason: "model unavailable or moved" }),
    ]), tasks: [task] }, { ...actions(), onOpenTask: open });
    const card = row(page, "fe1").querySelector<HTMLButtonElement>(".card")!;
    expect(card.textContent).toContain("Queued for standard frontend (after T-20)");
    expect(card.textContent).toContain("needs T-22");
    expect(card.querySelector(".card-resting")?.textContent).toBe("@fe2 · Fable limit reached\n@fe3 · model unavailable or moved");
    expect(card.textContent).not.toMatch(/@fe1|claude-fable|small|Board pause|Reported/);
    act(() => card.click());
    expect(open).toHaveBeenCalledWith(task);
    expect(calls).toEqual([]);
    // A resting backup can free this slot before the named primary. No board event is needed.
    act(() => void vi.advanceTimersByTime(10_000));
    expect(card.querySelector(".card-resting")).toBeNull();
    expect(page.querySelector(".cooldown-tasks")).toBeNull();
    expect(tryAgain(page, "fe2")).toBeDefined();
    expect(card.textContent).toContain("Queued for standard frontend (after T-20)");
  });

  it("shows only the slot's own facts if its member is missing, expiring at the deadline even without a member timer", () => {
    const page = drawn({ ...board([member("w1")]), tasks: [lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 10_000 } })] });
    expect(page.querySelector(".card-resting")?.textContent).toBe("@fe2 · Cooling down");
    expect(page.textContent).not.toMatch(/quota|Try again|reset/i);
    act(() => void vi.advanceTimersByTime(10_000));
    expect(page.querySelector(".card-resting")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("honours a named continuation's member expiry without a slot deadline", () => {
    const task = lined({ assignee: "fe2", continueFrom: "T-8", slotWait: { reason: "resting", member: "fe2" } });
    const page = drawn({ ...board([fable()]), tasks: [task] });
    expect(page.querySelector(".card-mark")?.textContent).toContain("Queued for @fe2 (after T-8)");
    expect(page.querySelector(".card-resting")?.textContent).toBe("Fable limit reached");
    expect(page.querySelector(".card")?.textContent?.match(/@fe2/g)).toHaveLength(1);
    act(() => void vi.advanceTimersByTime(14 * MIN + 20_000));
    expect(page.querySelector(".card-resting, .board-cooldowns, .row-held")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not infer a resting wait from the assignee or from an unmet need", () => {
    const task = lined({ assignee: "fe2", needs: ["T-5"] });
    delete task.slotWait;
    const page = drawn({ ...board([fable()]), tasks: [task] });
    expect(page.querySelector(".card-resting, .cooldown-tasks")).toBeNull();
    expect(page.querySelector(".card-mark")?.textContent).toBe("Queued for @fe2");
    expect(page.querySelector(".card-needs")?.textContent).toBe("needs T-5");
  });

  it("counts the waiting tasks in a stack and keeps the normal stack action", () => {
    const tasks = [1, 2, 3, 4].map((n) => lined({ id: `T-${n}` }));
    const open = vi.fn();
    const page = drawn({ ...board([fable()]), tasks }, { ...actions(), onOpenStack: open });
    expect(page.querySelector(".cooldown-tasks")?.textContent).toBe("4 tasks in line");
    act(() => page.querySelector<HTMLButtonElement>(".stack")!.click());
    expect(open).toHaveBeenCalledWith("Queued · @fe2", [...tasks].reverse());
    expect(calls).toEqual([]);
  });

  it("shows a wait in the task drawer until the slot deadline, with no retry action or extra requests", async () => {
    const task = lined({ slotWait: { reason: "resting", member: "fe2", until_ms: NOW + 10_000 } });
    const shown = { ...board([fable()]), tasks: [task] };
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<TaskDrawer task={task} board={shown} bridge={bridge} onClose={vi.fn()} onChanged={vi.fn()} />));
    expect(page.querySelector(".drawer-meta")?.textContent).toContain("@fe2 · claude-fable-5-2\nReported · Fable limit reached\nBoard pause ends in <1m");
    expect(page.textContent).not.toContain("Try again");
    act(() => void vi.advanceTimersByTime(10_000));
    expect(page.querySelector(".card-resting")).toBeNull();
    expect(calls.map((one) => one.call)).toEqual(["logPage"]);
  });

  it("lists a Chief's cooldown without adding recovery controls or using next-start settings as a refused model", () => {
    const page = drawn(board([resting("chief", { role: "chief", tier: null, model: "next-model", startedOn: "claude (old-model)" })]));
    expect(page.querySelector(".cooldown-member")?.textContent).toBe("@chief");
    expect(page.querySelector(".board-cooldowns")?.textContent).not.toContain("next-model");
    expect(page.textContent).not.toContain("Try again");
  });

  it.each<Partial<TaskView>>([
    { slotWait: { reason: "empty" } },
    { slotWait: { reason: "busy", member: "fe2", holding: ["T-1"] } },
    { slotWait: { reason: "stopped", member: "fe2" } },
    { slotWait: { reason: "resting", member: "fe2", until_ms: NOW } },
    { state: "queued" },
    { state: "waiting" },
  ])("does not attribute another wait to a resting row (%j)", (over) => {
    const page = drawn({ ...board([fable()]), tasks: [lined(over)] });
    expect(page.querySelector(".card-resting, .cooldown-tasks")).toBeNull();
    expect(page.querySelector(".card")?.textContent).not.toMatch(/retry|limit|quota|cooling/i);
  });
});
