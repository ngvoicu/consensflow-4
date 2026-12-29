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
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage } from "./Board";
import { TaskDrawer } from "./TaskDrawer";
import { TerminalCard } from "./TerminalCard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
if (typeof globalThis.ResizeObserver === "undefined") {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}
if (typeof window !== "undefined" && typeof window.matchMedia === "undefined") {
  window.matchMedia = () =>
    ({
      matches: false,
      media: "",
      onchange: null,
      addListener: () => undefined,
      removeListener: () => undefined,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      dispatchEvent: () => false,
    }) as MediaQueryList;
}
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
  isConsensusCoordinator: false,
  inConsensus: false,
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
  id, title: "Check the menu", brief: "", state: "working", assignee: null, result: null, changedAtMs: 0, routed: null, ...over,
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
  defaultTeamDiffering: [],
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
          calls.push(request.call);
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
      { ...blocked("chief"), role: "chief", tier: null }, { ...blocked("c1"), role: "counsel", tier: null },
      { ...blocked("d1"), role: "designer", tier: "standard" }, blocked(), member("w3-backup"), rateLimited(),
    ]));
    const head = page.querySelector(".board-col .col-head")!;
    expect(button(head, "Blocked 4")?.getAttribute("aria-pressed")).toBe("false");
    expect(row(page, "w3-backup")).not.toBeNull();
    await click(head, "Blocked 4");
    expect(button(head, "Blocked 4")?.getAttribute("aria-pressed")).toBe("true");
    for (const name of ["w3", "c1", "d1"]) expect(row(page, name)).not.toBeNull();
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

  it("renders RecoveryActions inside blocked terminal cards and dispatches memberRetry with the member RetryKey", async () => {
    const chiefKey = { incident: 7, version: 2 };
    const counselKey = { incident: 8, version: 1 };
    const designerKey = { incident: 9, version: 1 };
    const workerKey = { incident: 10, version: 3 };
    const chiefBlocked: MemberView = {
      ...blocked("chief", { key: chiefKey, actions: ["tryAgain", "scheduleRetry", "switch"] }),
      role: "chief",
      tier: null,
    };
    const counselBlocked: MemberView = {
      ...blocked("c1", { key: counselKey, kind: "credit", actions: ["verifyAccess", "switch"] }),
      role: "counsel",
      tier: null,
    };
    const designerBlocked: MemberView = {
      ...blocked("d1", { key: designerKey, actions: ["tryAgain", "switch"] }),
      role: "designer",
      tier: "standard",
    };
    const workerBlocked = blocked("w3", { key: workerKey, actions: ["tryAgain", "switch"] });
    const page = await workspace(board([chiefBlocked, counselBlocked, designerBlocked, workerBlocked]));

    const chiefOff = page.querySelector(".chief-col .terminal-off")!;
    expect(chiefOff).not.toBeNull();
    expect(chiefOff.querySelector(".terminal-off-what")?.textContent).toBe("Usage limit reached.");
    expect(chiefOff.querySelector(".terminal-off-why")?.textContent).not.toContain("Board");
    expect(button(chiefOff, "Try again")?.className).toBe("primary-button");
    expect(button(chiefOff, "Schedule retry")?.className).toBe("quiet-button");
    expect(button(chiefOff, "Switch harness")?.className).toBe("quiet-button");

    await click(chiefOff, "Try again");
    expect(calls).toContainEqual({ call: "memberRetry", name: "chief", key: chiefKey });

    const counselOff = page.querySelector(".counsel-col .terminal-off")!;
    expect(counselOff.querySelector(".terminal-off-what")?.textContent).toBe("Credits exhausted.");
    expect(button(counselOff, "Verify access")?.className).toBe("quiet-button");
    expect(button(counselOff, "Switch harness")?.className).toBe("quiet-button");

    // Reveal a blocked designer and blocked worker in TerminalsColumn and verify RecoveryActions there too.
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @d1\'s terminal"]')?.click());
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @w3\'s terminal"]')?.click());
    const designerOff = page.querySelector('.terminals-col .terminal-card[data-member="d1"] .terminal-off')!;
    const workerOff = page.querySelector('.terminals-col .terminal-card[data-member="w3"] .terminal-off')!;
    expect(button(designerOff, "Try again")?.className).toBe("primary-button");
    expect(button(workerOff, "Try again")?.className).toBe("primary-button");
    await click(designerOff, "Try again");
    await click(workerOff, "Try again");
    expect(calls).toContainEqual({ call: "memberRetry", name: "d1", key: designerKey });
    expect(calls).toContainEqual({ call: "memberRetry", name: "w3", key: workerKey });

    // Standalone TerminalCard without recovery prop remains backward-compatible.
    const standalone = document.createElement("div");
    document.body.append(standalone);
    const soloRoot = createRoot(standalone);
    act(() => soloRoot.render(
      <TerminalCard bridge={bridge} project="p" member={chiefBlocked} since={1} lit={false} onKeys={() => undefined} onChanged={() => undefined} />,
    ));
    expect(standalone.querySelector(".terminal-off .recovery-actions")).toBeNull();
    act(() => soloRoot.unmount());
    standalone.remove();
  });

  it("styles Try again as primary when available and Switch harness as primary only when no retry or verify action exists", () => {
    const withTryAgain = drawn(board([
      { ...blocked("chief", { actions: ["tryAgain", "scheduleRetry", "switch"] }), role: "chief", tier: null },
    ]));
    expect(button(withTryAgain, "Try again")?.className).toBe("primary-button");
    expect(button(withTryAgain, "Schedule retry")?.className).toBe("quiet-button");
    expect(button(withTryAgain, "Switch harness")?.className).toBe("quiet-button");
    act(() => root?.unmount());

    const withVerify = drawn(board([
      { ...blocked("chief", { kind: "credit", actions: ["verifyAccess", "switch"] }), role: "chief", tier: null },
    ]));
    expect(button(withVerify, "Verify access")?.className).toBe("quiet-button");
    expect(button(withVerify, "Switch harness")?.className).toBe("quiet-button");
    act(() => root?.unmount());

    const switchOnly = drawn(board([
      { ...blocked("chief", { actions: ["scheduleRetry", "switch"] }), role: "chief", tier: null },
    ]));
    expect(button(switchOnly, "Schedule retry")?.className).toBe("quiet-button");
    expect(button(switchOnly, "Switch harness")?.className).toBe("primary-button");
  });

  it("gives a blocked task its own recovery card alongside a running sibling task without putting recovery on the sibling", async () => {
    const t1Key = { incident: 11, version: 1 };
    const worker: MemberView = {
      ...blocked("w1", { task: "T-1", key: t1Key, actions: ["tryAgain", "switch"] }),
      terminals: [{ task: "T-2", paneId: "p2", running: true, status: { state: "working" }, held: null }],
    };
    const page = await workspace(board([member("chief", { role: "chief", tier: null }), worker]));
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @w1\'s terminal"]')?.click());

    const t1Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-1"]')!;
    const t2Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-2"]')!;
    expect(t1Card).not.toBeNull();
    expect(t2Card).not.toBeNull();

    // T-1 gets its own pane-less card with RecoveryActions dispatching memberRetry for T-1's RetryKey.
    const t1Off = t1Card.querySelector(".terminal-off")!;
    expect(t1Off.querySelector(".terminal-off-what")?.textContent).toBe("Usage limit reached.");
    expect(button(t1Off, "Try again")?.className).toBe("primary-button");
    await click(t1Off, "Try again");
    expect(calls).toContainEqual({ call: "memberRetry", name: "w1", key: t1Key });

    // Running sibling T-2 stays clean: no RecoveryActions, no Blocked status.
    expect(t2Card.querySelector(".terminal-off")).toBeNull();
    expect(t2Card.querySelector(".recovery-actions")).toBeNull();
    expect(t2Card.querySelector(".terminal-status")?.textContent).toBe("Working");
  });

  it("scopes blocked recovery to T-1 and omits RecoveryActions and blocked text on a pane-less sibling with a lost board link", async () => {
    const t1Key = { incident: 12, version: 2 };
    const worker: MemberView = {
      ...blocked("w1", { task: "T-1", key: t1Key, actions: ["tryAgain", "switch"] }),
      terminals: [],
      boardLinks: [{ task: "T-2", state: "lost", action: "personInspect", sinceMs: 1 }],
    };
    const page = await workspace(board([member("chief", { role: "chief", tier: null }), worker]));
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @w1\'s terminal"]')?.click());

    const t1Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-1"]')!;
    const t2Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-2"]')!;
    expect(t1Card).not.toBeNull();
    expect(t2Card).not.toBeNull();

    // T-1 gets its own card with RecoveryActions.
    const t1Off = t1Card.querySelector(".terminal-off")!;
    expect(t1Off.querySelector(".terminal-off-what")?.textContent).toBe("Usage limit reached.");
    expect(button(t1Off, "Try again")?.className).toBe("primary-button");
    await click(t1Off, "Try again");
    expect(calls).toContainEqual({ call: "memberRetry", name: "w1", key: t1Key });

    // Pane-less sibling T-2 shows its own lost-link state with zero RecoveryActions, zero Start, and no T-1 blocked text.
    const t2Off = t2Card.querySelector(".terminal-off")!;
    expect(t2Off).not.toBeNull();
    expect(t2Off.querySelector(".terminal-off-what")?.textContent).toBe("No terminal to show.");
    expect(t2Card.querySelector(".recovery-actions")).toBeNull();
    expect(t2Off.querySelector("button")).toBeNull();
    expect(t2Card.textContent).toContain("@w1 · T-2 · Board link lost.");
    expect(t2Card.textContent).not.toContain("Blocked");
    expect(t2Card.textContent).not.toContain("Usage limit reached");
  });

  it("suppresses the host-joined Blocked suffix on an older pane-less lost-link sibling when a newer task owns the block", async () => {
    const t2Key = { incident: 13, version: 1 };
    const worker: MemberView = {
      ...blocked("w1", { task: "T-2", key: t2Key, actions: ["tryAgain", "switch"] }),
      held: "board link lost; no screen is available; check this member's status and holds on the Board; Blocked",
      terminals: [],
      boardLinks: [{ task: "T-1", state: "lost", action: "personInspect", sinceMs: 1 }],
    };
    const page = await workspace(board([member("chief", { role: "chief", tier: null }), worker]));
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @w1\'s terminal"]')?.click());

    const t1Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-1"]')!;
    const t2Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-2"]')!;
    expect(t1Card).not.toBeNull();
    expect(t2Card).not.toBeNull();

    // Older T-1 keeps only its lost-link notice without leaking T-2's "Blocked" suffix or recovery buttons.
    const t1Off = t1Card.querySelector(".terminal-off")!;
    expect(t1Off.querySelector(".terminal-off-what")?.textContent).toBe("No terminal to show.");
    expect(t1Off.querySelector(".terminal-off-why")?.textContent).toBe("");
    expect(t1Card.querySelector(".recovery-actions")).toBeNull();
    expect(t1Off.querySelector("button")).toBeNull();
    expect(t1Card.textContent).not.toContain("Blocked");

    // Newer T-2 owns the block and dispatches its RetryKey on Try again.
    const t2Off = t2Card.querySelector(".terminal-off")!;
    expect(t2Off.querySelector(".terminal-off-what")?.textContent).toBe("Usage limit reached.");
    expect(button(t2Off, "Try again")?.className).toBe("primary-button");
    await click(t2Off, "Try again");
    expect(calls).toContainEqual({ call: "memberRetry", name: "w1", key: t2Key });
  });

  it("hides the redundant header Switch button when an expanded pane-less blocked TerminalCard renders Switch harness, and restores it when recovery does not", () => {
    const counselBlocked: MemberView = {
      ...blocked("c3", { actions: ["tryAgain", "switch"] }),
      role: "counsel",
      tier: null,
    };
    const renderCard = (
      one: MemberView,
      opts: {
        collapsed?: boolean;
        paused?: boolean;
        archived?: boolean;
        withRecovery?: boolean;
        boardPaused?: boolean;
        boardArchived?: boolean;
      } = {},
    ) => {
      const shownBoard = board([one], opts.boardPaused ?? false);
      if (opts.boardArchived) shownBoard.project = { ...shownBoard.project, archived: true };
      const container = document.createElement("div");
      document.body.append(container);
      const cardRoot = createRoot(container);
      act(() =>
        cardRoot.render(
          <TerminalCard
            bridge={bridge}
            project="p"
            paused={opts.paused}
            archived={opts.archived}
            member={one}
            since={1}
            lit={false}
            collapsed={opts.collapsed}
            onToggleCollapse={() => undefined}
            onKeys={() => undefined}
            onChanged={() => undefined}
            recovery={opts.withRecovery === false ? undefined : { board: shownBoard, actions: actions() }}
          />,
        ),
      );
      const tools = container.querySelector(".terminal-tools")!;
      const off = container.querySelector(".terminal-off");
      const result = {
        headerSwitch: button(tools, "Switch") !== undefined,
        headerHistory: button(tools, "History") !== undefined,
        offSwitchHarness: off ? button(off, "Switch harness") !== undefined : false,
      };
      act(() => cardRoot.unmount());
      container.remove();
      return result;
    };

    // Expanded, pane-less blocked card with RecoveryActions showing Switch harness: dedupe header Switch.
    expect(renderCard(counselBlocked)).toEqual({ headerSwitch: false, headerHistory: true, offSwitchHarness: true });

    // Collapsed cards fold all header buttons and the off panel into the single-line amber status bar via dock.css
    // (no orphan header Switch overriding Try again until the user expands the card).
    const dockSheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/dock.css"), "utf8");
    expect(dockSheet).toContain(
      '.terminal-card[data-collapsed="true"] .terminal-tools > button,\n' +
      '.terminal-card[data-collapsed="true"] .terminal-about,\n' +
      '.terminal-card[data-collapsed="true"] .terminal-wrap,\n' +
      '.terminal-card[data-collapsed="true"] .terminal-off { display: none; }',
    );
    expect(renderCard(counselBlocked, { collapsed: true })).toEqual({ headerSwitch: false, headerHistory: true, offSwitchHarness: true });

    // Restored in header whenever RecoveryActions does not render Switch harness.
    expect(renderCard({ ...counselBlocked, paneId: "p-c3" })).toEqual({ headerSwitch: true, headerHistory: true, offSwitchHarness: false });
    expect(renderCard({ ...counselBlocked, availability: { ...(counselBlocked.availability as Block), retrying: true } })).toEqual({
      headerSwitch: true,
      headerHistory: true,
      offSwitchHarness: false,
    });
    expect(renderCard(counselBlocked, { paused: true, boardPaused: true })).toEqual({ headerSwitch: true, headerHistory: true, offSwitchHarness: false });
    expect(renderCard(counselBlocked, { archived: true, boardArchived: true })).toEqual({ headerSwitch: true, headerHistory: true, offSwitchHarness: false });
    expect(renderCard({ ...counselBlocked, stopped: true })).toEqual({ headerSwitch: true, headerHistory: true, offSwitchHarness: false });
    expect(renderCard(counselBlocked, { withRecovery: false })).toEqual({ headerSwitch: true, headerHistory: true, offSwitchHarness: false });

    // When host disallows switch on the block, neither button appears.
    const noSwitch: MemberView = { ...blocked("c3", { actions: ["tryAgain"] }), role: "counsel", tier: null };
    expect(renderCard(noSwitch)).toEqual({ headerSwitch: false, headerHistory: true, offSwitchHarness: false });
  });

  it("marks blocked TerminalCard header statuses with data-blocked=true for amber styling while keeping resting pauses plain", async () => {
    const dockSheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/dock.css"), "utf8");
    expect(dockSheet).toMatch(/\.terminal-status\[data-blocked="true"\]\s*\{\s*color:\s*var\(--amber\);/);
    expect(dockSheet).toMatch(/\.terminal-collapsed-status\[data-blocked="true"\]\s*\{\s*color:\s*var\(--amber\);/);
    expect(dockSheet).not.toMatch(/\.terminal-(?:collapsed-)?status\[data-state="cooldown"\]/);

    const blockedCounsel: MemberView = {
      ...blocked("c1", { actions: ["tryAgain", "switch"] }),
      role: "counsel",
      tier: null,
    };
    const restingCounsel: MemberView = {
      ...paused("c2"),
      role: "counsel",
      tier: null,
    };
    const workerWithSibling: MemberView = {
      ...blocked("w1", { task: "T-1", actions: ["tryAgain"] }),
      terminals: [{ task: "T-2", paneId: "p2", running: true, status: { state: "working" }, held: null }],
    };

    const page = await workspace(board([member("chief", { role: "chief", tier: null }), blockedCounsel, restingCounsel, workerWithSibling]));
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @w1\'s terminal"]')?.click());

    const c1Card = page.querySelector('.counsel-col .terminal-card[data-member="c1"]')!;
    expect(c1Card.querySelector(".terminal-status")?.getAttribute("data-state")).toBe("cooldown");
    expect(c1Card.querySelector(".terminal-status")?.getAttribute("data-blocked")).toBe("true");

    const c2Card = page.querySelector('.counsel-col .terminal-card[data-member="c2"]')!;
    expect(c2Card.querySelector(".terminal-status")?.getAttribute("data-state")).toBe("cooldown");
    expect(c2Card.querySelector(".terminal-status")?.getAttribute("data-blocked")).toBeNull();

    const t1Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-1"]')!;
    const t2Card = page.querySelector('.terminals-col .terminal-card[data-member="w1"][data-task="T-2"]')!;
    expect(t1Card.querySelector(".terminal-status")?.getAttribute("data-blocked")).toBe("true");
    expect(t2Card.querySelector(".terminal-status")?.getAttribute("data-blocked")).toBeNull();
  });

  it("renders blocked-since and provider-reset timing cues in TerminalCard and Board rows for future, past, and unknown resets without timers", async () => {
    const chiefFuture: MemberView = {
      ...blocked("chief", { sinceMs: clockAt(14, 20), actions: ["tryAgain", "switch"] }),
      role: "chief",
      tier: null,
      limit: { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(16, 25) },
    };
    const counselPast: MemberView = {
      ...blocked("c1", { sinceMs: clockAt(13, 10), actions: ["tryAgain", "switch"] }),
      role: "counsel",
      tier: null,
      limit: { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(14, 45) },
    };
    const designerUnknown: MemberView = {
      ...blocked("d3", { sinceMs: clockAt(14, 50), actions: ["tryAgain", "switch"] }),
      role: "designer",
      tier: "standard",
    };
    const healthy = member("w2");

    const page = await workspace(board([chiefFuture, counselPast, designerUnknown, healthy]));
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Show @d3\'s terminal"]')?.click());

    // TerminalCard .terminal-off-meta cues (future, past, unknown reset).
    expect(page.querySelector(".chief-col .terminal-off-meta")?.textContent).toBe("Blocked since 14:20 · Est. reset 16:25");
    expect(page.querySelector('.counsel-col .terminal-card[data-member="c1"] .terminal-off-meta')?.textContent).toBe(
      "Blocked since 13:10 · Est. reset passed (14:45)",
    );
    expect(page.querySelector('.terminals-col .terminal-card[data-member="d3"] .terminal-off-meta')?.textContent).toBe(
      "Blocked since 14:50",
    );

    // Compact timing cues on blocked Board rows (chief, counsel, designer) without duplicating "Blocked".
    expect(page.querySelector("tr.chief-lane .row-timing")?.textContent).toBe("Since 14:20 · Est. reset 16:25");
    expect(row(page, "c1").querySelector(".row-timing")?.textContent).toBe("Since 13:10 · Est. reset passed (14:45)");
    expect(row(page, "d3").querySelector(".row-timing")?.textContent).toBe("Since 14:50");
    expect(row(page, "w2").querySelector(".row-timing")).toBeNull();

    // Clock times only — blocked timing cues never schedule countdown timers.
    expect(vi.getTimerCount()).toBe(0);
  });

  it("labels a blocked Consensus Coordinator row as 'consensus coordinator' and a regular blocked Counsel row as 'counsel'", () => {
    const coordinator: MemberView = {
      ...blocked("coord"),
      role: "counsel",
      tier: null,
      harness: "claude",
      model: "opus",
      isConsensusCoordinator: true,
    };
    const regularCounsel: MemberView = {
      ...blocked("c1"),
      role: "counsel",
      tier: null,
      harness: "codex",
      model: "gpt-5",
      isConsensusCoordinator: false,
    };
    const page = drawn(board([member("chief", { role: "chief", tier: null }), coordinator, regularCounsel]));

    expect(row(page, "coord").querySelector(".row-meta")?.textContent).toBe("consensus coordinator · Claude Code · opus");
    expect(row(page, "c1").querySelector(".row-meta")?.textContent).toBe("counsel · Codex · gpt-5");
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
