// @vitest-environment jsdom
// Multi-column terminal workspace: task terminals, Coordinator "New session", focus-safe worker
// reveal, and zero unmount / exactly 1 paneAttach per pane across collapses, expands, worker
// show/hide, hires, fires, and transient reconnects (`A2-15`, `#17`, `#30`).

import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage } from "./Board";
import { ChiefColumn } from "./ChiefColumn";
import { cardAsked, cardsOf, TerminalCard } from "./TerminalCard";
import { WorkersColumn } from "./WorkersColumn";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom lacks ResizeObserver; provide a harmless stub for App and TerminalPane.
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

const bridge: Bridge = {
  request: async () => ({ kind: "ok" }),
  onEvent: () => () => undefined,
};

const terminal = (task: string | null, paneId: string, over: Partial<TerminalView> = {}): TerminalView => ({
  task,
  paneId,
  running: true,
  status: { state: "working" },
  held: null,
  ...over,
});
const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
  model: "small",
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
  ownHands: false,
  backupOf: null,
  tier: "standard",
  terminals: [],
  ...over,
});
const chief: MemberView = member("chief", {
  role: "chief",
  tier: null,
  paneId: "pane-chief",
  running: true,
  status: { state: "idle" },
  terminals: [terminal(null, "pane-chief", { status: { state: "idle" } })],
});
const lead1: MemberView = member("lead1", {
  role: "lead",
  tier: null,
  paneId: "pane-lead1",
  running: true,
  status: { state: "idle" },
  terminals: [terminal(null, "pane-lead1", { status: { state: "idle" } })],
});
const w1: MemberView = member("w1", {
  paneId: "pane-1",
  running: true,
  status: { state: "working", msg: "on T-1" },
  terminals: [
    terminal("T-1", "pane-1"),
    terminal("T-2", "pane-2", { status: { state: "blocked", kind: "permission", msg: "Allow writing b.txt?" } }),
  ],
});
const task = (n: number, state: TaskState, assignee: string | null): TaskView => ({
  id: `T-${n}`,
  title: `task ${n}`,
  brief: `brief ${n}`,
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
const nothing = () => undefined;

function drawn(element: ReactElement): Document {
  return new DOMParser().parseFromString(`<!doctype html><body>${renderToStaticMarkup(element)}</body>`, "text/html");
}
const text = (node: Element | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();

let root: Root | null = null;
function live(element: ReactElement): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  return page;
}
const press = (page: HTMLElement, label: string) => {
  const button = [...page.querySelectorAll("button")].find(
    (one) => one.getAttribute("aria-label") === label || one.textContent === label || one.title === label,
  );
  if (!button) throw new Error(`no button ${label}`);
  act(() => button.click());
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
});

describe("the workspace columns with Chief and task terminals", () => {
  it("renders Chief in ChiefColumn and each worker task terminal as directly interactive in WorkersColumn", () => {
    const view = board([chief, w1, member("w2")], []);
    const page = drawn(
      <>
        <ChiefColumn bridge={bridge} project="p" chief={chief} since={1} lit={false} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onChanged={nothing} />
        <WorkersColumn bridge={bridge} board={view} workers={[w1, member("w2")]} since={1} lit={null} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onHide={nothing} onChanged={nothing} />
      </>,
    );
    const cards = [...page.querySelectorAll(".terminal-card")];
    expect(cards.map((card) => text(card.querySelector(".terminal-name")))).toEqual(["Chief of Staff", "@w1 · T-1", "@w1 · T-2", "@w2"]);
    expect(cards.map((card) => card.getAttribute("data-task"))).toEqual([null, "T-1", "T-2", null]);
    for (const card of cards.slice(1, 3)) {
      expect(card.getAttribute("data-member")).toBe("w1");
      expect(card.querySelectorAll(".terminal-host")).toHaveLength(1);
      expect(card.querySelector(".typing-switch")).toBeNull();
      expect(card.querySelector(".terminal-head .icon-button")?.getAttribute("aria-label")).toBe("Hide @w1's terminals");
    }
    expect(text(cards[1]?.querySelector(".terminal-status"))).toBe("Working");
    expect(text(cards[2]?.querySelector(".terminal-status"))).toBe("Waiting for you: Allow writing b.txt?");
    expect(cards[3]?.querySelector(".terminal-host")).toBeNull();
  });

  it("brings the card asked for into view: a task's by its task, a member's first", () => {
    const cards = cardsOf([chief, w1]);
    expect(cards.map((card) => card.key)).toEqual(["chief", "w1 · T-1", "w1 · T-2"]);
    expect(cardAsked(cards, "w1", "T-2")).toBe("w1 · T-2");
    expect(cardAsked(cards, "w1", null)).toBe("w1 · T-1");
    expect(cardAsked(cards, "w1", "T-9")).toBe("w1 · T-1");
    expect(cardAsked(cards, "chief", null)).toBe("chief");
  });

  it("offers New session with confirmation on Chief and Lead cards, calling MemberNewSession", async () => {
    const sent: BoardCall[] = [];
    const mockBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          sent.push(req.call);
          if (req.call.call === "memberNewSession") {
            return { kind: "board", reply: { reply: "memberSwitched", member: chief } };
          }
        }
        return { kind: "ok" };
      },
    };
    const page = live(<TerminalCard bridge={mockBridge} project="p" member={chief} inHand since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
    press(page, "New session");
    expect(sent).toEqual([]);
    await act(async () => {
      press(page, "Confirm new session for chief");
    });
    expect(sent).toEqual([{ call: "memberNewSession", name: "chief" }]);
    // Workers have no New session button.
    const workerDoc = drawn(<TerminalCard bridge={bridge} project="p" member={w1} inHand since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
    expect([...workerDoc.querySelectorAll("button")].some((b) => b.textContent === "New session")).toBe(false);
  });
});

describe("a task's terminal, from the board", () => {
  const shown: Array<[string, string | null | undefined]> = [];
  const actions: BoardActions = {
    shown: [],
    onShowTerminal: (name, taskId) => shown.push([name, taskId]),
    onHideTerminal: nothing,
    onOpenTask: nothing,
    onOpenStack: nothing,
    onInbox: nothing,
    onChanged: nothing,
  };
  afterEach(() => {
    shown.length = 0;
  });

  it("is shown from its task's card, from beside the card and not from inside it", () => {
    const view = board([chief, w1, member("w2")], [task(1, "working", "w1"), task(2, "working", "w1"), task(3, "queued", "w2")]);
    const page = live(<BoardPage bridge={bridge} board={view} actions={actions} />);
    const button = page.querySelector("button[aria-label=\"Show T-2's terminal\"]");
    expect(button?.closest(".card")).toBeNull();
    expect(button?.closest("li")?.querySelector(".card-number")?.textContent).toBe("T-2");
    expect(page.querySelector("button[aria-label=\"Show T-3's terminal\"]")).toBeNull();
    press(page, "Show T-2's terminal");
    expect(shown).toEqual([["w1", "T-2"]]);
  });

  it("is listed on its member's row, each with what it does, and shown by a press", () => {
    const view = board([chief, w1], [task(1, "working", "w1"), task(2, "working", "w1")]);
    const page = live(<BoardPage bridge={bridge} board={view} actions={actions} />);
    const lines = [...page.querySelectorAll("tr[data-member='w1'] .row-terminal")].map(text);
    expect(lines).toEqual(["T-1Working", "T-2Waiting for you: Allow writing b.txt?"]);
    const second = page.querySelectorAll<HTMLButtonElement>("tr[data-member='w1'] .row-terminal")[1];
    act(() => second?.click());
    expect(shown).toEqual([["w1", "T-2"]]);
  });

  it("waits for the person in For you by its task, when it is not its member's first", () => {
    const view = board([chief, w1], [task(1, "working", "w1"), task(2, "working", "w1")]);
    const page = live(<BoardPage bridge={bridge} board={view} actions={actions} />);
    const strip = page.querySelector(".strip[data-kind='terminal']");
    expect(text(strip?.querySelector(".strip-number"))).toBe("T-2");
    expect(text(strip?.querySelector(".strip-title"))).toContain("@w1 · T-2 waits for you in its terminal: Allow writing b.txt?");
    press(page, "Show terminal");
    expect(shown).toEqual([["w1", "T-2"]]);
  });
});

describe("zero unmount / exactly 1 paneAttach per pane across workspace changes (#17, #30)", () => {
  it("keeps Lead and Chief panes mounted (1 attach each) across collapse/expand, worker show/hide, hire/fire, and transient reconnect", async () => {
    let currentBoard: BoardView = board([chief, lead1, w1], [task(1, "working", "w1")]);
    const hostInfo = { hostId: "h1", bootId: "b1", os: "macos", arch: "aarch64", hostname: "local", homeDir: "/Users/test", pathSep: "/", capabilities: [] as string[] };
    let linkState: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.2", since: 1, host: hostInfo };
    const stateListeners = new Set<() => void>();
    const eventListeners = new Set<(event: HostEvent) => void>();
    const attaches: Record<string, number> = {};
    const detaches: Record<string, number> = {};

    const fakeLink: Link = {
      state: () => linkState,
      onState: (fn) => {
        stateListeners.add(fn);
        return () => stateListeners.delete(fn);
      },
      onEvent: (fn) => {
        eventListeners.add(fn);
        return () => eventListeners.delete(fn);
      },
      request: async (req: HostRequest): Promise<HostResponse> => {
        if (req.op === "paneAttach") {
          // Only count fresh mounts (`since_seq === null`), not incremental resyncs (`since_seq !== null`).
          if (req.since_seq === null) {
            attaches[req.pane_id] = (attaches[req.pane_id] ?? 0) + 1;
          }
          return {
            kind: "paneAttached",
            attach: 1,
            pane: {
              paneId: req.pane_id,
              cols: 80,
              rows: 24,
              seq: 1,
              alive: true,
              exitCode: null,
              rootStatus: null,
              subStatuses: [],
            },
            replay_base64: "",
            replay_end_seq: 1,
            truncated: false,
            replay_chunked: false,
          };
        }
        if (req.op === "paneDetach") {
          detaches[req.pane_id] = (detaches[req.pane_id] ?? 0) + 1;
          return { kind: "ok" };
        }
        if (req.op === "board") {
          if (req.call.call === "projectList") {
            return { kind: "board", reply: { reply: "projects", projects: [currentBoard.project] } };
          }
          if (req.call.call === "show") {
            return { kind: "board", reply: { reply: "board", board: currentBoard } };
          }
        }
        return { kind: "ok" };
      },
    };

    const flush = async () => {
      await act(async () => {
        await new Promise((r) => setTimeout(r, 10));
      });
    };

    const page = live(<App link={fakeLink} />);
    await flush();
    await flush();

    // Initial mount: Leads | Chief | Board left-to-right; 1 fresh attach for pane-chief and pane-lead1.
    expect([...page.querySelectorAll(".workspace-col")].map((el) => el.getAttribute("data-column"))).toEqual(["leads", "chief", "board"]);
    expect(attaches["pane-chief"]).toBe(1);
    expect(attaches["pane-lead1"]).toBe(1);
    expect(detaches["pane-chief"] ?? 0).toBe(0);
    expect(detaches["pane-lead1"] ?? 0).toBe(0);

    // 1. Collapse and expand Projects, Chief, and Leads: vertical rail label appears & CSS display:none ONLY, zero unmount/remount!
    press(page, "Hide projects");
    await flush();
    expect(page.querySelector(".shell")?.getAttribute("data-projects")).toBe("hidden");
    const projectsRail = page.querySelector<HTMLButtonElement>(".sidebar .col-rail-label");
    expect(projectsRail?.textContent).toBe("Projects");
    act(() => projectsRail?.click());
    await flush();
    expect(page.querySelector(".shell")?.getAttribute("data-projects")).toBe("shown");
    expect(page.querySelector(".sidebar .col-rail-label")).toBeNull();

    press(page, "Hide Chief");
    await flush();
    expect(page.querySelector(".workspace-col[data-column='chief']")?.getAttribute("data-collapsed")).toBe("true");
    press(page, "Show Chief");
    await flush();
    press(page, "Hide leads");
    await flush();
    press(page, "Show leads");
    await flush();

    // 2. Show worker terminal (opens 4th column Workers), collapse/expand it, then hide it!
    press(page, "Show @w1's terminal");
    await flush();
    expect(page.querySelector(".workspace-col[data-column='workers']")).not.toBeNull();
    expect([...page.querySelectorAll(".workspace-col")].map((el) => el.getAttribute("data-column"))).toEqual([
      "leads",
      "chief",
      "board",
      "workers",
    ]);
    expect(attaches["pane-1"]).toBe(1);
    press(page, "Hide workers");
    await flush();
    press(page, "Show workers");
    await flush();
    press(page, "Hide @w1's terminals");
    await flush();

    // 3. Hire a second lead and fire it via live board updates: existing Chief & lead1 stay mounted!
    const lead2 = member("lead2", { role: "lead", tier: null, paneId: "pane-lead2", running: true, terminals: [terminal(null, "pane-lead2")] });
    currentBoard = { ...board([chief, lead1, lead2, w1], [task(1, "working", "w1")]), change: 2 };
    act(() => {
      for (const fn of eventListeners) fn({ event: "boardChanged", project: "p", change: 2, listed: false });
    });
    await flush();
    expect(attaches["pane-lead2"]).toBe(1);

    currentBoard = { ...board([chief, lead1, w1], [task(1, "working", "w1")]), change: 3 };
    act(() => {
      for (const fn of eventListeners) fn({ event: "boardChanged", project: "p", change: 3, listed: false });
    });
    await flush();

    // 4. Transient reconnect (`since` increments with same hostId/bootId): board stays mounted, zero fresh remount!
    linkState = { kind: "connected", hostVersion: "4.0.0-alpha.2", since: 2, host: hostInfo };
    act(() => {
      for (const fn of stateListeners) fn();
    });
    await flush();

    // Verify exact stability invariant: 1 fresh paneAttach & 0 detaches for both Chief and Lead 1!
    expect(attaches["pane-chief"]).toBe(1);
    expect(attaches["pane-lead1"]).toBe(1);
    expect(detaches["pane-chief"] ?? 0).toBe(0);
    expect(detaches["pane-lead1"] ?? 0).toBe(0);
  });
});
