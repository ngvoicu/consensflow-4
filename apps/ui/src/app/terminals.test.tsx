// @vitest-environment jsdom
// Multi-column terminal workspace: task terminals, Coordinator "Switch", focus-safe worker
// reveal, and zero unmount / exactly 1 paneAttach per pane across collapses, expands, worker
// show/hide, hires, fires, and transient reconnects (`A2-15`, `#17`, `#30`).

import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { Terminal } from "@xterm/xterm";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { BoardView } from "../bindings/BoardView";
import type { HarnessView } from "../bindings/HarnessView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ModelChoice } from "../bindings/ModelChoice";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage, BoardRailLinks } from "./Board";
import { ChiefColumn } from "./ChiefColumn";
import { CounselColumn } from "./CounselColumn";
import { cardAsked, cardsOf, TerminalCard } from "./TerminalCard";
import { TerminalsColumn } from "./TerminalsColumn";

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

// jsdom lacks modal dialogs; the Switch dialog opens as one.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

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
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" as const },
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

const hostInfo = (bootId: string) => ({ hostId: "h1", bootId, os: "macos", arch: "aarch64", hostname: "local", homeDir: "/Users/test", pathSep: "/", capabilities: [] as string[] });

/** A link to a host that shows `currentBoard`, and that goes and comes back as the test says. */
function linkThroughDrops(currentBoard = board([chief], [])) {
  let linkState: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.10", since: 1, host: hostInfo("b1") };
  const stateListeners = new Set<() => void>();
  const attaches: Array<{ pane: string; since: number | null }> = [];
  const detaches: Array<{ pane: string; attach: number | null | undefined }> = [];
  const link: Link = {
    state: () => linkState,
    onState: (fn) => {
      stateListeners.add(fn);
      return () => stateListeners.delete(fn);
    },
    onEvent: () => () => undefined,
    request: async (req: HostRequest): Promise<HostResponse> => {
      if (req.op === "paneAttach") {
        attaches.push({ pane: req.pane_id, since: req.since_seq });
        return {
          kind: "paneAttached",
          attach: attaches.length,
          pane: { paneId: req.pane_id, cols: 100, rows: 30, seq: 5, alive: true, exitCode: null, rootStatus: null, subStatuses: [] },
          replay_base64: "",
          replay_end_seq: 5,
          truncated: false,
          replay_chunked: false,
        };
      }
      if (req.op === "paneDetach") {
        detaches.push({ pane: req.pane_id, attach: req.attach });
        return { kind: "ok" };
      }
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [currentBoard.project] } };
      }
      if (req.op === "board" && req.call.call === "show") {
        return { kind: "board", reply: { reply: "board", board: currentBoard } };
      }
      return { kind: "ok" };
    },
  };
  const become = (next: LinkState) => {
    linkState = next;
    act(() => {
      for (const fn of stateListeners) fn();
    });
  };
  return { link, attaches, detaches, become };
}

const flush = async () => {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 10));
  });
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
});

describe("the workspace columns with Chief and task terminals", () => {
  it("renders Chief in ChiefColumn and each worker task terminal as directly interactive in TerminalsColumn", () => {
    const view = board([chief, w1, member("w2")], []);
    const page = drawn(
      <>
        <ChiefColumn bridge={bridge} project="p" chief={chief} since={1} lit={false} collapsed={false} autoRailed={false} foldsTo="left" reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onChanged={nothing} />
        <TerminalsColumn bridge={bridge} board={view} shown={["w1", "w2"]} workers={[w1, member("w2")]} open since={1} lit={null} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onHide={nothing} onChanged={nothing} />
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

  it("offers Switch, and no New session button of its own, on Chief and Counsel cards", () => {
    const buttons = (one: MemberView) =>
      [...drawn(<TerminalCard bridge={bridge} project="p" member={one} since={1} lit={false} onKeys={nothing} onChanged={nothing} />).querySelectorAll("button")].map((b) => b.textContent);
    // A new session is started from Switch, by picking what the member runs on now.
    for (const standing of [chief, member("counsel", { role: "counsel", tier: null })]) {
      expect(buttons(standing)).toContain("Switch");
      expect(buttons(standing)).not.toContain("New session");
    }
    // Workers have neither.
    expect(buttons(w1)).not.toContain("Switch");
    expect(buttons(w1)).not.toContain("New session");
  });

  it("dismisses MemberNote per paneId in sessionStorage without swallowing a new pane's note", () => {
    sessionStorage.clear();
    const withNote = member("w1", { paneId: "pane-a", running: true, note: "Started on a fresh conversation." });
    const page = live(<BoardPage bridge={bridge} board={board([chief, withNote], [])} actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }} />);
    expect(page.querySelector("tr[data-member='w1'] .row-note")).not.toBeNull();
    press(page, "Dismiss note for @w1");
    expect(page.querySelector("tr[data-member='w1'] .row-note")).toBeNull();
    expect(sessionStorage.getItem("cf4.note.dismissed.pane-a")).toBe("Started on a fresh conversation.");

    // A fresh pane with a new paneId displays its note cleanly.
    act(() =>
      root?.render(
        <BoardPage
          bridge={bridge}
          board={board([chief, { ...withNote, paneId: "pane-b" }], [])}
          actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }}
        />,
      ),
    );
    expect(page.querySelector("tr[data-member='w1'] .row-note")).not.toBeNull();
    sessionStorage.clear();
  });
});

describe("a member's note shown in two places (R5)", () => {
  it("goes from the terminal card's head the moment it is dismissed on the board's row", () => {
    sessionStorage.clear();
    const withNote = member("w1", { paneId: "pane-a", running: true, status: { state: "idle" }, note: "Started on a fresh conversation." });
    const page = live(
      <>
        <BoardPage bridge={bridge} board={board([chief, withNote], [])} actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }} />
        <TerminalCard bridge={bridge} project="p" member={withNote} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
      </>,
    );
    expect(page.querySelector("tr[data-member='w1'] .row-note")).not.toBeNull();
    expect(page.querySelector(".terminal-card .row-note")).not.toBeNull();
    act(() => page.querySelector<HTMLButtonElement>("tr[data-member='w1'] .note-dismiss")?.click());
    expect(page.querySelector("tr[data-member='w1'] .row-note")).toBeNull();
    expect(page.querySelector(".terminal-card .row-note")).toBeNull();
    sessionStorage.clear();
  });
});

describe("a terminal launched without its harness's hooks (launchWarning)", () => {
  // As the host words it.
  const WARNING =
    "This terminal runs without ConsensFlow's hooks, so changes to its rules and its team reach it only when it reads its board inbox. Codex starts here through a batch file, which cannot be given them. Install Codex so that codex.exe is found first, then restart this terminal.";
  const counsel = member("counsel", { role: "counsel", tier: null, paneId: "pane-counsel", running: true, status: { state: "idle" } });
  const single = member("w2", { paneId: "pane-3", running: true, status: { state: "idle" }, terminals: [terminal("T-3", "pane-3")] });
  const boardActions: BoardActions = { shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing };
  /** The Chief's and a Counsel's columns, every worker's terminals, and the Board of them all. */
  const workspace = (chiefSeat: MemberView, counselSeat: MemberView, workers: MemberView[]) => {
    const view = board([chiefSeat, counselSeat, ...workers], []);
    const column = { bridge, project: "p", since: 1, collapsed: false, autoRailed: false, reveal: null, onToggle: nothing, onFocusColumn: nothing, onLit: nothing, onChanged: nothing };
    return (
      <>
        <CounselColumn {...column} counsels={[counselSeat]} lit={null} />
        <ChiefColumn {...column} chief={chiefSeat} lit={false} foldsTo="left" />
        <TerminalsColumn {...column} board={view} shown={workers.map((one) => one.name)} workers={workers} open lit={null} onHide={nothing} />
        <BoardPage bridge={bridge} board={view} actions={boardActions} />
      </>
    );
  };
  const strip = (page: ParentNode, card: string) => page.querySelector(`.terminal-card${card} .row-note[data-tone="warn"]`);
  const mark = (page: ParentNode, where: string) => page.querySelector(`${where} .launch-warning`);

  afterEach(() => sessionStorage.clear());

  it("says it in the host's own words in the head of that very terminal, and in short on its Board line", () => {
    const [t1, t2] = w1.terminals as [TerminalView, TerminalView];
    const warned = { launchWarning: WARNING };
    const page = drawn(workspace({ ...chief, ...warned }, { ...counsel, ...warned }, [{ ...w1, terminals: [t1, { ...t2, ...warned }] }, { ...single, terminals: [terminal("T-3", "pane-3", warned)] }]));
    for (const card of ['[data-member="chief"]', '[data-member="counsel"]', '[data-task="T-2"]', '[data-task="T-3"]']) {
      expect(strip(page, card)?.querySelector(".row-note-text")?.textContent, card).toBe(WARNING);
      expect(strip(page, card)?.getAttribute("role"), card).toBe("note");
    }
    // The other terminal of the same worker lacks nothing.
    expect(strip(page, '[data-task="T-1"]')).toBeNull();

    // On the Board: the Chief's row, a worker's one terminal on its row, and of several the one alone.
    expect(page.querySelectorAll("tbody .launch-warning")).toHaveLength(3);
    const lines = [...page.querySelectorAll("tr[data-member='w1'] .row-terminals > li")];
    expect(lines.map((line) => line.querySelector(".launch-warning")?.getAttribute("title"))).toEqual([undefined, WARNING]);
    for (const row of ["tr.chief-lane", "tr[data-member='w2']"]) {
      expect(mark(page, row)?.textContent, row).toBe("Launch warning");
      expect(mark(page, row)?.getAttribute("title"), row).toBe(WARNING);
      // The tip is for a pointer: the words are read out as well.
      expect(text(mark(page, row)?.parentElement), row).toBe(`Launch warning: ${WARNING}`);
    }
  });

  it("draws nothing where the host sends none", () => {
    const page = drawn(workspace(chief, counsel, [w1, single]));
    expect(page.querySelectorAll(".terminal-card")).toHaveLength(5);
    expect(page.querySelectorAll('.launch-warning, .row-note, [title="Dismiss note"]')).toHaveLength(0);
    expect(page.body.textContent).not.toMatch(/launch warning/i);
  });

  it("gives the terminal its room back when dismissed, leaves the mark, and is said in full again of the next launch", () => {
    const note = "Started on a fresh conversation.";
    const warned: MemberView = { ...chief, note, launchWarning: WARNING };
    const page = live(workspace(warned, counsel, []));
    press(page, "Dismiss launch warning for Chief of Staff");
    expect(strip(page, '[data-member="chief"]')).toBeNull();
    expect(mark(page, '.terminal-card[data-member="chief"]')?.getAttribute("title")).toBe(WARNING);
    expect(mark(page, "tr.chief-lane")?.getAttribute("title")).toBe(WARNING);
    // Its note is dismissed by itself, and neither brings the other back.
    expect(text(page.querySelector(".terminal-card[data-member='chief'] .row-note-text"))).toBe(note);
    press(page, "Dismiss note for @chief");
    expect(page.querySelector(".row-note")).toBeNull();

    act(() => root?.render(workspace({ ...warned, paneId: "pane-chief-2" }, counsel, [])));
    expect(strip(page, '[data-member="chief"]')).not.toBeNull();
    act(() => root?.render(workspace({ ...chief, paneId: "pane-chief-3" }, counsel, [])));
    expect(page.querySelector(".row-note, .launch-warning")).toBeNull();
  });
});

describe("a Chief or Counsel whose pane ended and is kept (R4)", () => {
  const counsel = member("counsel", { role: "counsel", tier: null });
  // While it runs, only the Counsel's can be stopped from here.
  for (const [who, seat, whileRunning] of [["Chief", chief, ["Switch", "History"]], ["Counsel", counsel, ["Switch", "History", "Stop"]]] as const) {
    it(`offers Start in the ${who}'s card head, never beside Stop`, async () => {
      const calls: BoardCall[] = [];
      const recording: Bridge = {
        request: async (req) => {
          if (req.op === "board") calls.push(req.call);
          return { kind: "ok" };
        },
        onEvent: () => () => undefined,
      };
      const dead = { ...seat, paneId: `pane-${seat.name}`, running: false, off: "ended" as const, status: null, terminals: [] };
      const page = live(<TerminalCard bridge={recording} project="p" member={dead} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
      const head = page.querySelector(".terminal-head .terminal-tools");
      const labels = [...(head?.querySelectorAll("button") ?? [])].map((one) => one.textContent);
      expect(labels).toEqual(["Switch", "History", "Start"]);
      // The kept pane is still shown, not the off panel.
      expect(page.querySelector(".terminal-off")).toBeNull();
      await act(async () => press(page, "Start"));
      expect(calls).toContainEqual({ call: "memberStart", name: seat.name });

      act(() => root?.unmount());
      root = null;
      const running = { ...dead, running: true, status: { state: "idle" as const } };
      const again = live(<TerminalCard bridge={recording} project="p" member={running} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
      const now = [...again.querySelectorAll(".terminal-head .terminal-tools button")].map((one) => one.textContent);
      expect(now).toEqual(whileRunning);
    });
  }
});

describe("which terminals can be stopped from their card", () => {
  const CHIEF_TOOLS = ["Switch", "History"];
  const tools = (card: Element | null) => [...(card?.querySelectorAll(".terminal-tools button") ?? [])].map(text);
  const seat = (name: string, over: Partial<MemberView>) =>
    member(name, { tier: null, running: true, paneId: `pane-${name}`, status: { state: "working" }, terminals: [terminal(null, `pane-${name}`)], ...over });
  const recorder = () => {
    const calls: BoardCall[] = [];
    const recording: Bridge = {
      request: async (req) => {
        if (req.op === "board") calls.push(req.call);
        return { kind: "ok" };
      },
      onEvent: () => () => undefined,
    };
    return { calls, recording };
  };
  const cardOf = (recording: Bridge, one: MemberView) =>
    live(<TerminalCard bridge={recording} project="p" member={one} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);

  // Neither a Chief's name nor its harness says what it is: only its role does.
  const chiefs = [["chief", "claude"], ["boss", "codex"], ["w1", "pi"], ["d1", "agy"]] as const;
  const columns = [["open", false, false], ["collapsed", true, false], ["railed", true, true]] as const;
  const states = [{ state: "idle" }, { state: "working", msg: "on it" }, { state: "blocked", kind: "permission", msg: "allow it?" }, { state: "error", msg: "rate limit" }] as const;
  it.each(chiefs)("offers no Stop for a Chief named %s on %s, whatever it does and however its column stands", (name, harness) => {
    for (const [stands, collapsed, autoRailed] of columns) {
      for (const status of states) {
        const page = drawn(
          <ChiefColumn bridge={bridge} project="p" chief={seat(name, { role: "chief", harness, status })} since={1} lit collapsed={collapsed} autoRailed={autoRailed} foldsTo="left" reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onChanged={nothing} />,
        );
        // Exactly these two: no Stop, none disabled in its place, and nothing to confirm.
        expect(tools(page.querySelector(".terminal-card")), `${stands}, ${status.state}`).toEqual(CHIEF_TOOLS);
        expect(page.querySelector(".terminal-tools :is(:disabled, .danger-button)"), `${stands}, ${status.state}`).toBeNull();
      }
    }
  });

  it("keeps Stop off the Chief, and on everyone else, through every arrangement of the window's columns", async () => {
    const boss = seat("boss", { role: "chief" });
    const d1 = member("d1", {
      role: "designer",
      tier: "standard",
      running: true,
      paneId: "pane-d1",
      status: { state: "working" },
      terminals: [terminal("T-2", "pane-d1")],
    });
    const team = [boss, seat("counsel", { role: "counsel" }), d1, w1];
    const { link } = linkThroughDrops(board(team, [task(1, "working", "w1"), task(2, "working", "d1")]));
    const page = live(<App link={link} />);
    await flush();
    await flush();
    const railed = () =>
      [...page.querySelectorAll(".workspace-col:not([hidden])")].map((one) => `${one.getAttribute("data-column")}${one.hasAttribute("data-collapsed") ? " (rail)" : ""}`);
    const seen = new Set<string>();
    const check = () => {
      seen.add(railed().join(" | "));
      expect(tools(page.querySelector(".chief-col .terminal-card")), railed().join(" | ")).toEqual(CHIEF_TOOLS);
      expect(page.querySelector(".chief-col .danger-button")).toBeNull();
      expect(tools(page.querySelector(".terminal-card[data-role='counsel']"))).toEqual(["Switch", "History", "Stop"]);
    };
    check();
    for (const turn of ["Show @d1's terminal", "Show @w1's terminal", "Hide Terminals", "Hide Chief", "Show Chief", "Hide Board", "Show Terminals"]) {
      press(page, turn);
      await flush();
      check();
    }
    expect(tools(page.querySelector(".terminal-card[data-role='designer']"))).toContain("Stop");
    expect(tools(page.querySelector(".terminal-card[data-role='worker']"))).toContain("Stop");
    // The turns above did rearrange the window, the Chief's column railed among them.
    expect(seen.size).toBeGreaterThan(4);
    expect([...seen].some((one) => one.includes("chief (rail)"))).toBe(true);
  });

  it.each([
    ["Counsel", seat("counsel", { role: "counsel" })],
    ["designer", member("d1", { role: "designer", tier: "standard", running: true, paneId: "pane-d1", status: { state: "working" } })],
    ["worker", member("w2", { running: true, paneId: "pane-w2", status: { state: "working" } })],
    // Named as a Chief often is, and not one.
    ["worker named chief", member("chief", { running: true, paneId: "pane-chief", status: { state: "working" } })],
  ])("asks before it stops a %s, and stops it once told", async (_who, one) => {
    const { calls, recording } = recorder();
    const page = cardOf(recording, one);
    const before = tools(page);
    expect(before).toContain("Stop");
    press(page, "Stop");
    expect(tools(page)).toEqual([...before.filter((label) => label !== "Stop"), "Yes, stop", "Cancel"]);
    press(page, "Cancel");
    expect(tools(page)).toEqual(before);
    expect(calls).toEqual([]);
    press(page, "Stop");
    await act(async () => press(page, "Yes, stop"));
    expect(calls).toEqual([{ call: "memberStop", name: one.name }]);
  });

  it.each([
    ["stopped from the command line", { stopped: true, off: "stopped" as const }],
    ["ended by itself", { off: "ended" as const }],
  ])("starts again a Chief whose terminal was %s", async (_how, how) => {
    const { calls, recording } = recorder();
    const page = cardOf(recording, seat("boss", { role: "chief", running: false, paneId: null, status: null, terminals: [], ...how }));
    expect(tools(page)).toEqual(CHIEF_TOOLS);
    const start = [...page.querySelectorAll<HTMLButtonElement>(".terminal-off button")];
    expect(start.map(text)).toEqual(["Start"]);
    await act(async () => start[0]?.click());
    expect(calls).toEqual([{ call: "memberStart", name: "boss" }]);
  });

  it("ends the Chief's terminal with its project's Close, and has it back with Resume", async () => {
    const boss = seat("boss", { role: "chief" });
    const asleep = { ...boss, running: false, paneId: null, status: null, off: "paused" as const, terminals: [] };
    const calls: string[] = [];
    let shown = board([boss], []);
    const { link } = linkThroughDrops(shown);
    const listeners = new Set<(event: HostEvent) => void>();
    const become = (paused: boolean) => {
      shown = { ...shown, project: { ...shown.project, paused }, members: [paused ? asleep : boss], change: shown.change + 1 };
      for (const fn of listeners) fn({ event: "boardChanged", project: "p", change: shown.change, listed: true });
      return shown.project;
    };
    const host: Link = {
      ...link,
      onEvent: (fn) => {
        listeners.add(fn);
        return () => listeners.delete(fn);
      },
      request: async (req) => {
        const call = req.op === "board" ? req.call.call : null;
        if (call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [shown.project] } };
        if (call === "show") return { kind: "board", reply: { reply: "board", board: shown } };
        if (call !== "projectClose" && call !== "projectResume") return link.request(req);
        calls.push(call);
        return call === "projectClose"
          ? { kind: "board", reply: { reply: "projectClosed", project: become(true), ended: ["boss"], all_ended: true } }
          : { kind: "board", reply: { reply: "projectResumed", project: become(false), started: ["boss"], not_started: [] } };
      },
    };
    const page = live(<App link={host} />);
    await flush();
    await flush();
    const own = () => page.querySelector(".chief-col .terminal-card");
    expect(own()?.querySelector(".terminal-host")).not.toBeNull();
    press(page, "Close p");
    await flush();
    await flush();
    expect(own()?.querySelector(".terminal-host")).toBeNull();
    expect(tools(own())).toEqual(CHIEF_TOOLS);
    const resume = page.querySelector<HTMLButtonElement>("button[aria-label='Resume p']");
    expect(resume?.disabled).toBe(false);
    press(page, "Resume p");
    await flush();
    await flush();
    expect(calls).toEqual(["projectClose", "projectResume"]);
    expect(own()?.querySelector(".terminal-host")).not.toBeNull();
    expect(tools(own())).toEqual(CHIEF_TOOLS);
  });
});

describe("notes in a terminal card's head (T-173)", () => {
  const PI: HarnessView = { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false };
  const fable: ModelChoice = { id: "fable", provider: "anthropic", label: "Fable", efforts: [] };
  const luna: ModelChoice = { id: "luna", provider: "openai", label: "Luna", efforts: [] };
  const settled = async () => {
    await act(async () => {
      await new Promise((done) => setTimeout(done, 0));
    });
  };

  /** A host that shows any pane, holds each piece typed until the test answers it, and answers Switch: at once, or put off to the turn's end with what `deferredTo` names. */
  function cardHost(deferredTo: () => string | null = () => null) {
    const typed: Array<{ pane: string; answer: (reply: HostResponse) => void }> = [];
    const switched: BoardCall[] = [];
    let showings = 0;
    const request = async (req: HostRequest): Promise<HostResponse> => {
      if (req.op === "paneAttach") {
        showings += 1;
        return {
          kind: "paneAttached",
          attach: showings,
          pane: { paneId: req.pane_id, cols: 100, rows: 30, seq: 0, alive: true, exitCode: null, rootStatus: null, subStatuses: [] },
          replay_base64: "",
          replay_end_seq: 0,
          truncated: false,
          replay_chunked: false,
        };
      }
      if (req.op === "paneInput") {
        return new Promise((answer) => typed.push({ pane: req.pane_id, answer }));
      }
      if (req.op === "board") {
        switch (req.call.call) {
          case "harnesses":
            return { kind: "board", reply: { reply: "harnesses", harnesses: [PI] } };
          case "models":
            return { kind: "board", reply: { reply: "models", harness: "pi", listing: { models: [fable, luna], readAt: 1, freshness: { state: "fresh" }, how: "pi --mode rpc" }, read: "r.1" } };
          case "memberSwitch":
            switched.push(req.call);
            return { kind: "board", reply: { reply: "memberSwitched", member: { ...chief, harness: "pi", model: req.call.model, modelName: req.call.model, effort: req.call.effort, switchingTo: deferredTo() } } };
          default:
            break;
        }
      }
      return { kind: "ok" };
    };
    /** Answers the oldest piece typed that waits, and says which pane it was typed into. */
    const answerTyped = async (reply: HostResponse): Promise<string> => {
      const one = typed.shift();
      if (!one) throw new Error("nothing typed waits for an answer");
      await act(async () => {
        one.answer(reply);
        await new Promise((done) => setTimeout(done, 0));
      });
      return one.pane;
    };
    return { bridge: { request, onEvent: () => () => undefined } satisfies Bridge, answerTyped, switched };
  }

  const card = (host: Bridge, paneId: string) => (
    <TerminalCard bridge={host} project="p" member={{ ...chief, paneId }} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
  );
  const closed: HostResponse = { kind: "error", code: "write-failed", message: "pane is already closed" };
  const notTaken = "the terminal did not take what was typed: pane is already closed";

  it("keeps what did not go into a pane with that pane: gone on a new pane, when dismissed, or once typing goes in again", async () => {
    const opened = vi.spyOn(Terminal.prototype, "open");
    try {
      const host = cardHost();
      const page = live(card(host.bridge, "pane-a"));
      await settled();
      /** Types into the terminal shown last, as the person would. */
      const type = async (keys: string) => {
        const shown = opened.mock.contexts.at(-1) as Terminal | undefined;
        if (!shown) throw new Error("no terminal shown");
        act(() => shown.input(keys, true));
        await settled();
      };
      const problem = () => text(page.querySelector(".terminal-about .terminal-note[data-tone='bad']"));

      await type("a");
      expect(await host.answerTyped(closed)).toBe("pane-a");
      expect(problem()).toContain(notTaken);
      // Dismissed: gone.
      press(page, "Dismiss input problem for Chief of Staff");
      expect(problem()).toBe("");

      // Typed again and taken: the problem is past.
      await type("b");
      await host.answerTyped(closed);
      expect(problem()).toContain(notTaken);
      await type("c");
      await host.answerTyped({ kind: "ok" });
      expect(problem()).toBe("");

      // A new pane in the card: the old pane's problem goes in the same moment.
      await type("d");
      await host.answerTyped(closed);
      expect(problem()).toContain(notTaken);
      act(() => root?.render(card(host.bridge, "pane-b")));
      expect(problem()).toBe("");
      await settled();

      // A write to the outgoing pane that fails after the card moved on is not the new pane's.
      await type("e");
      act(() => root?.render(card(host.bridge, "pane-c")));
      await settled();
      expect(await host.answerTyped(closed)).toBe("pane-b");
      expect(problem()).toBe("");
      // The new pane's own problem is shown.
      await type("f");
      expect(await host.answerTyped(closed)).toBe("pane-c");
      expect(problem()).toContain(notTaken);
    } finally {
      opened.mockRestore();
    }
  });

  /** A host that takes all that is typed, and Shift+Enter pressed in the terminal shown in `at`: what each pane is sent. */
  function typingHost() {
    const sent: Array<[pane: string, data: string]> = [];
    const { bridge } = cardHost();
    const host: Bridge = {
      ...bridge,
      request: async (req) => {
        if (req.op !== "paneInput") return bridge.request(req);
        sent.push([req.pane_id, atob(req.data_base64)]);
        return { kind: "ok" };
      },
    };
    const shiftEnter = async (at: ParentNode | null) => {
      const keys = at?.querySelector(".xterm-helper-textarea");
      if (!keys) throw new Error("no terminal shown");
      act(() => void keys.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, shiftKey: true, bubbles: true, cancelable: true })));
      await settled();
      return sent.splice(0);
    };
    return { host, shiftEnter };
  }

  it("sends Shift+Enter as the harness in the terminal takes it, which a changed member's still running one is not", async () => {
    const opened = vi.spyOn(Terminal.prototype, "open");
    try {
      const { host, shiftEnter } = typingHost();
      const on = (over: Partial<MemberView>) => (
        <TerminalCard bridge={host} project="p" member={{ ...chief, paneId: "pane-a", ...over }} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
      );
      const page = live(on({ harness: "pi" }));
      await settled();
      expect(await shiftEnter(page)).toEqual([["pane-a", "\n"]]);
      // Changed to Grok Build while Pi still runs: `ESC` Enter would send what is written in Pi.
      act(() => root?.render(on({ harness: "grok", startedOn: "pi (anthropic/fable · low)" })));
      expect(await shiftEnter(page)).toEqual([["pane-a", "\n"]]);
      act(() => root?.render(on({ harness: "grok" })));
      expect(await shiftEnter(page)).toEqual([["pane-a", "\x1b\r"]]);
      act(() => root?.render(on({ harness: "pi", startedOn: "grok" })));
      expect(await shiftEnter(page)).toEqual([["pane-a", "\x1b\r"]]);
      expect(opened).toHaveBeenCalledTimes(1);
    } finally {
      opened.mockRestore();
    }
  });

  it("sends Shift+Enter to each of a member's terminals as the harness in that one takes it", async () => {
    const { host, shiftEnter } = typingHost();
    // `startedOn` is of the first terminal alone; an older host does not name each one's harness.
    const shown = async (over: Partial<MemberView>, first: Partial<TerminalView>, second: Partial<TerminalView>) => {
      const who = member("w1", { paneId: "pane-1", running: true, ...over, terminals: [terminal("T-1", "pane-1", first), terminal("T-2", "pane-2", second)] });
      const page = live(<>{cardsOf([who]).map((one) => <TerminalCard key={one.key} bridge={host} project="p" member={one.member} terminal={one.terminal} since={1} lit={false} onKeys={nothing} onChanged={nothing} />)}</>);
      await settled();
      const sent = [...(await shiftEnter(page.querySelector("[data-task='T-1']"))), ...(await shiftEnter(page.querySelector("[data-task='T-2']")))];
      act(() => root?.unmount());
      root = null;
      return sent;
    };
    const grokThenPi = [["pane-1", "\x1b\r"], ["pane-2", "\n"]];
    expect(await shown({ harness: "grok" }, { harness: "grok" }, { harness: "pi" })).toEqual(grokThenPi);
    expect(await shown({ harness: "pi", startedOn: "grok" }, { harness: "grok" }, { harness: "pi" })).toEqual(grokThenPi);
    expect(await shown({ harness: "grok" }, {}, {})).toEqual([["pane-1", "\x1b\r"], ["pane-2", "\x1b\r"]]);
  });

  it("says a switch and a new session in one note that can be dismissed, the later taking the earlier's place, and keeps it over the fresh pane", async () => {
    const host = cardHost();
    const onFable = (paneId: string) => (
      <TerminalCard bridge={host.bridge} project="p" member={{ ...chief, harness: "pi", model: "anthropic/fable", modelName: "anthropic/fable", paneId }} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
    );
    const page = live(onFable("pane-a"));
    await settled();
    const notes = () => [...page.querySelectorAll(".terminal-about .row-note-text")].map((one) => one.textContent);
    const field = (label: string) => {
      const found = page.querySelector<HTMLSelectElement>(`[aria-label='${label}']`);
      if (!found) throw new Error(`no ${label}`);
      return found;
    };
    const pick = (label: string, value: string) =>
      act(() => {
        const one = field(label);
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(one, value);
        one.dispatchEvent(new Event("change", { bubbles: true }));
      });
    /** Through the Switch dialog, which opens on what it runs on now: to a model, or as it is when none is named. */
    const through = async (model: string | null, { history = true }: { history?: boolean } = {}) => {
      press(page, "Switch");
      await settled();
      expect(field("Harness for the switch of chief").value).toBe("pi");
      if (model !== null) pick("Model for the switch of chief", model);
      if (!history) act(() => page.querySelector<HTMLInputElement>("[aria-label='Start fresh']")?.click());
      expect(page.querySelector("form button[type=submit]")?.textContent).toBe(model === null ? "New session" : "Switch");
      await act(async () => page.querySelector("form")?.requestSubmit());
      await settled();
      expect(page.querySelector("#switch-title")).toBeNull();
    };
    const fresh = "Started a new session for @chief on Pi · anthropic/fable.";
    const switched = "Switched @chief to Pi · openai/luna on a fresh session.";

    // No New session button on the card: it is the Switch dialog's, for what the member runs on now.
    expect([...page.querySelectorAll("button")].map((one) => one.textContent)).not.toContain("New session");
    await through(null);
    expect(host.switched).toMatchObject([{ call: "memberSwitch", name: "chief", harness: "pi", model: "anthropic/fable", now: false, skip_history: false }]);
    expect(notes()).toEqual([fresh]);
    // The fresh session's pane arrives: the note stays until it is dismissed.
    act(() => root?.render(onFable("pane-b")));
    expect(notes()).toEqual([fresh]);
    press(page, "Dismiss switch note for Chief of Staff");
    expect(notes()).toEqual([]);

    // A switch after a new session takes the note's place, and nothing comes back once it is dismissed.
    await through(null);
    await through("openai/luna");
    expect(notes()).toEqual([switched]);
    press(page, "Dismiss switch note for Chief of Staff");
    expect(notes()).toEqual([]);

    // A new session after a switch takes its note's place, likewise; with no handover, it says so.
    await through("openai/luna");
    expect(notes()).toEqual([switched]);
    await through(null, { history: false });
    expect(host.switched.at(-1)).toMatchObject({ model: "anthropic/fable", skip_history: true });
    expect(notes()).toEqual(["Started a new session for @chief on Pi · anthropic/fable, with no handover."]);
    press(page, "Dismiss switch note for Chief of Staff");
    expect(notes()).toEqual([]);
  });

  it("says a switch put off to the turn's end only while it waits: nothing of it, or of an earlier note, is left once it is done (T-191)", async () => {
    let deferredTo: string | null = null;
    const host = cardHost(() => deferredTo);
    const onFable = (paneId: string, switchingTo: string | null = null) => (
      <TerminalCard bridge={host.bridge} project="p" member={{ ...chief, harness: "pi", model: "anthropic/fable", modelName: "anthropic/fable", paneId, switchingTo }} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
    );
    const page = live(onFable("pane-a"));
    await settled();
    const notes = () => [...page.querySelectorAll(".terminal-about .row-note-text")].map((one) => one.textContent);
    const waiting = () => [...page.querySelectorAll(".terminal-about > .terminal-note")].map((one) => one.textContent);
    const about = () => text(page.querySelector(".terminal-about"));
    /** Through the Switch dialog: to a model, or as it is when none is named. */
    const through = async (model: string | null, { history = true }: { history?: boolean } = {}) => {
      press(page, "Switch");
      await settled();
      if (model !== null) {
        act(() => {
          const one = page.querySelector<HTMLSelectElement>("[aria-label='Model for the switch of chief']");
          if (!one) throw new Error("no model field");
          Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(one, model);
          one.dispatchEvent(new Event("change", { bubbles: true }));
        });
      }
      if (!history) act(() => page.querySelector<HTMLInputElement>("[aria-label='Start fresh']")?.click());
      await act(async () => page.querySelector("form")?.requestSubmit());
      await settled();
      expect(page.querySelector("#switch-title")).toBeNull();
    };
    const fresh = "Started a new session for @chief on Pi · anthropic/fable.";

    // Done at once: its note is shown.
    await through(null);
    expect(notes()).toEqual([fresh]);

    // Put off to the turn's end, both as a switch and as a new session, with and without a handover.
    for (const [model, history] of [["openai/luna", true], [null, false]] as const) {
      deferredTo = "Pi · openai/luna";
      await through(model, { history });
      // Nothing is kept of it, and the note of what was done before is not left to come back.
      expect(notes()).toEqual([]);
      expect(about()).not.toContain("after the current turn ends");
      // While it waits, the host's own line says so.
      act(() => root?.render(onFable("pane-a", deferredTo)));
      expect(waiting()).toEqual(["Switching to Pi · openai/luna after this turn"]);
      expect(notes()).toEqual([]);
      // Done: the line goes and no note of the wait, no longer true, takes its place.
      act(() => root?.render(onFable("pane-b")));
      expect(waiting()).toEqual([]);
      expect(notes()).toEqual([]);
      expect(about()).not.toContain("after the current turn ends");
      expect(about()).not.toContain("Started a new session");
    }

    // One done at once is still said, and still dismissed with its ×.
    deferredTo = null;
    await through(null);
    expect(notes()).toEqual([fresh]);
    press(page, "Dismiss switch note for Chief of Staff");
    expect(notes()).toEqual([]);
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

describe("board link displays", () => {
  const link = (state: BoardLinkView["state"], action: BoardLinkView["action"], task: string | null = "T-2"): BoardLinkView =>
    ({ task, state, action, sinceMs: 1_800_000_000_000 });
  const tasks = [task(1, "working", "w1"), task(2, "working", "w1")];
  const first = terminal("T-1", "pane-1");
  const second = terminal("T-2", "pane-2", { status: { state: "idle" } });
  const ready: MemberView = { ...w1, unread: 4, terminals: [first, second] };
  const lost: MemberView = {
    ...ready, boardLinks: [link("lost", "personInspect")],
    terminals: [first, { ...second, held: "board link lost; see: cf4 screen w1 T-2" }],
  };
  const warning = "@w1 · T-2 · Board link lost. Check this terminal.";
  const noScreen = "No screen is available. Check this member's status and holds on the Board.";
  const noScreenHold = "no screen is available; check this member's status and holds on the Board";
  const unconfirmed = "board link restart held; its previous terminal could not be confirmed stopped; " +
    "stop it, then start it: cf4 team stop w1, then cf4 team start w1 (this stops all its terminals)";
  const stopThenStart = "The board could not confirm that the previous terminal stopped. " +
    "Run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms all have stopped.";
  const startAdvice = "stopped by you; start again with: cf4 team start w1";
  const stoppedHolds = ["stopped by you", startAdvice]; // Current guarded host and the earlier wording.
  const labels = (within: Element | null) => [...(within?.querySelectorAll("[data-board-link]") ?? [])].map(text);
  const actions: BoardActions = {
    shown: ["w1"], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing,
    onOpenStack: nothing, onInbox: nothing, onChanged: nothing,
  };
  const attached: string[] = [];
  const starts: string[] = [];
  const stops: string[] = [];
  afterEach(() => { attached.length = 0; starts.length = 0; stops.length = 0; });
  const host: Bridge = {
    onEvent: () => () => undefined,
    async request(req) {
      if (req.op === "board" && req.call.call === "projectResume") {
        return { kind: "board", reply: {
          reply: "projectResumed", project: board([], []).project, started: ["chief"],
          not_started: [{ member: "w1", why: "T-2's terminal: inspect this terminal's board connection before starting the member" }],
        } };
      }
      if (req.op === "board" && req.call.call === "memberStop") {
        stops.push(req.call.name);
        return { kind: "board", reply: { reply: "memberStopped", member: member(req.call.name, { stopped: true }), all_ended: true } };
      }
      if (req.op === "board" && req.call.call === "memberStart") {
        starts.push(req.call.name);
        return { kind: "board", reply: { reply: "memberStarted", member: member(req.call.name), failed: null } };
      }
      if (req.op !== "paneAttach") return { kind: "ok" };
      attached.push(req.pane_id);
      const alive = req.pane_id !== "kept";
      return {
        kind: "paneAttached", attach: attached.length,
        pane: { paneId: req.pane_id, cols: 80, rows: 24, seq: 1, alive, exitCode: alive ? null : 1, rootStatus: null, subStatuses: [] },
        replay_base64: "", replay_end_seq: 1, truncated: false, replay_chunked: false,
      };
    },
  };
  // Mount the real cards with their individual fold prop, independently of folding
  // the Board column or hiding the whole Terminals column.
  const screen = (who: MemberView, collapsed = false, paused = false, setup = { tasks, actions }) => {
    const view = board([who], who.role === "worker" ? setup.tasks : []);
    view.project.paused = paused;
    if (paused && who.role !== "chief") view.members.push(member("chief", { role: "chief", tier: null, off: "paused" }));
    return (
      <>
        <BoardPage bridge={host} board={view} actions={setup.actions} />
        {cardsOf(view.members).map(({ key, member, terminal }) => (
          <TerminalCard key={key} bridge={host} project="p" member={member} terminal={terminal} since={1} lit={false}
            paused={paused} collapsed={collapsed} onToggleCollapse={nothing} onKeys={nothing} onChanged={nothing} />
        ))}
      </>
    );
  };
  const row = "tr[data-member='w1']";
  const card = ".terminal-card[data-task='T-2']";
  const band = ".role-group[data-group='worker'] .group-head";
  const fold = (page: HTMLElement) => act(() => page.querySelector<HTMLButtonElement>(`${band} .fold-group`)!.click());

  it("board link lost after a failed second read", async () => {
    const page = live(screen(ready));
    const mounted = page.querySelector(`${card} .terminal-host`);
    expect(mounted).not.toBeNull();
    expect(labels(page)).toEqual([]);
    await act(async () => root?.render(screen(lost)));
    const siblingRows = page.querySelectorAll(`${row} .row-terminals li`);
    expect(labels(siblingRows[0]!)).toEqual([]);
    expect(labels(siblingRows[1]!)).toEqual([warning]);
    expect(labels(page.querySelector(row))).toEqual([warning]);
    expect(labels(page.querySelector(".terminal-card[data-task='T-1']"))).toEqual([]);
    expect(labels(page.querySelector(`${card} .terminal-about`))).toEqual([warning]);
    expect(text(page.querySelector(`${card} .terminal-status`))).toBe("Idle");
    expect(text(page.querySelector(`${row} .row-status`))).toBe("Working: on T-1");
    expect(text(page)).not.toMatch(/cf4 screen|Held:|not read|stuck|silent|restart|stop this|closed|quota/i);
    expect(page.querySelectorAll('[data-board-link][role="status"]')).toHaveLength(1);
    const status = page.querySelector('[data-board-link][role="status"]');
    const changed = new MutationObserver(nothing);
    changed.observe(status!, { childList: true, characterData: true, subtree: true });
    act(() => root?.render(screen({ ...lost, boardLinks: [{ ...lost.boardLinks![0]!, sinceMs: 9 }] }, true)));
    expect(page.querySelector('[data-board-link][role="status"]')).toBe(status);
    expect(changed.takeRecords()).toEqual([]);
    changed.disconnect();
    expect(labels(page.querySelector(`${card}[data-collapsed='true'] .terminal-head`))).toEqual([warning]);
    expect(labels(page.querySelector(`${card} .terminal-about`))).toEqual([]);
    fold(page);
    expect(page.querySelector(row)).toBeNull();
    expect(labels(page.querySelector(band))).toEqual([warning]);
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(page.querySelectorAll('[data-board-link][role="status"]')).toHaveLength(1);

    // Ready is shown by the entry disappearing, before any of the four queued reads.
    act(() => root?.render(screen(ready, true)));
    expect(labels(page)).toEqual([]);
    expect(page.querySelector("[data-mark='attention']")).toBeNull();
    fold(page);
    act(() => root?.render(screen(ready)));
    expect(labels(page)).toEqual([]);
    expect(text(page.querySelector(`${row} .row-unread`))).toBe("4 unread");
    expect(page.querySelector(`${card} .terminal-host`)).toBe(mounted);
    expect(attached).toEqual(["pane-1", "pane-2"]);
  });

  it("board link lost on the actual Board rail shares the expand button with an independent limit count and clears on Ready", async () => {
    const other = member("w2", { off: "ready", limit: { kind: "rate", heading: "Rate limited" } });
    let view = board([ready], tasks);
    const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
    const events = new Set<(event: HostEvent) => void>();
    const connection: Link = {
      state: () => connected,
      onState: () => () => undefined,
      onEvent: (fn) => { events.add(fn); return () => events.delete(fn); },
      async request(req) {
        if (req.op === "board" && req.call.call === "projectList") {
          return { kind: "board", reply: { reply: "projects", projects: [view.project] } };
        }
        if (req.op === "board" && req.call.call === "show") return { kind: "board", reply: { reply: "board", board: view } };
        return host.request(req);
      },
    };
    const update = async (...members: MemberView[]) => {
      view = { ...view, members, change: view.change + 1 };
      await act(async () => {
        for (const fn of events) fn({ event: "boardChanged", project: "p", change: view.change, listed: false });
      });
    };
    const page = live(<App link={connection} />);
    await act(async () => {});
    await act(async () => press(page, "Show T-2's terminal"));
    press(page, "Hide Board");
    const rail = page.querySelector<HTMLButtonElement>(".board-col[data-collapsed='true'] .col-rail-label")!;
    expect(text(rail)).toBe("Board");
    await update({ ...ready, boardLinks: [link("connecting", "none", "T-1"), link("awaitingReceipt", "none")] });
    expect(text(rail)).toBe("Board");
    await update(lost, other);
    expect(labels(rail)).toEqual([warning]);
    expect(labels(page.querySelector(card))).toEqual([warning]);
    // The link's words and the count of limits are separate: each member's limit is in the button's name and tip.
    expect(text(rail)).toContain("· 1 limit: @w2: Rate limited");
    expect([...rail.querySelectorAll(".board-rail-report[data-tone]")].map((one) => [one.getAttribute("data-tone"), one.getAttribute("title")])).toEqual([
      ["neutral", "@w2: Rate limited"],
    ]);
    expect(text(rail)).not.toMatch(/Reported|cooldown/i);
    expect(rail.querySelector("button, a, [tabindex]")).toBeNull();
    await update(ready, other);
    expect(labels(rail)).toEqual([]);
    expect(labels(page.querySelector(card))).toEqual([]);
    expect(text(rail)).toContain("· 1 limit: @w2: Rate limited");
    act(() => rail.click());
    expect(page.querySelector(".board-col .col-rail-label")).toBeNull();
    expect(labels(page.querySelector(row))).toEqual([]);
    press(page, "Hide Board");
    await update({ ...lost, terminals: [first] }, other);
    const missing = [`@w1 · T-2 · Board link lost. ${noScreen}`];
    expect(labels(page.querySelector(".board-col .col-rail-label"))).toEqual(missing);
    expect(labels(page.querySelector(card))).toEqual(missing);
    expect(page.querySelector(`${card} .terminal-host`)).toBeNull();
    expect(attached).toEqual(["pane-1", "pane-2"]);

    const held = member("w1", { off: "paused", boardLinks: [link("unverified", "personInspect")] });
    const advice = `@w1 · T-2 · Board link unverified since the first message. This does not prove the link failed. ${noScreen}`;
    view = { ...view, project: { ...view.project, paused: true } };
    await update(held, other);
    const folded = page.querySelector(".board-col .col-rail-label");
    expect(labels(folded)).toEqual([`${advice} Resume leaves this terminal on hold.`]);
    expect(labels(page.querySelector(card))).toEqual(labels(folded));
    view = { ...view, project: { ...view.project, paused: false } };
    await update({ ...held, off: "ended" }, other);
    expect(labels(folded)).toEqual([advice]);
    expect(labels(page.querySelector(card))).toEqual([advice]);
    expect(attached).toEqual(["pane-1", "pane-2"]);
  });

  it.each([
    ["connecting", "none", "board link connecting", false],
    ["awaitingReceipt", "none", "board link connected; its first message is not read yet", false],
    ["promptHeld", "personInspect", "the board typed its first message but did not enter it; check its prompt: cf4 screen w1 T-2", true],
    ["unverified", "personInspect", "its board tools have not connected since its first message (not proof of failure); see: cf4 screen w1 T-2", true],
  ] as const)("board link %s preserves an independent hold with nothing unread", async (state, action, fallback, attention) => {
    const own = "you have unsent text in its terminal";
    const held = `${fallback}; ${own}`;
    const who = { ...w1, paneId: second.paneId, status: second.status, held, terminals: [{ ...second, held }], boardLinks: [link(state, action)] };
    const page = live(screen(who));
    const words = labels(page.querySelector(row));
    expect(words).toHaveLength(1);
    expect(words[0]).toContain("@w1 · T-2");
    expect(labels(page.querySelector(card))).toEqual(words);
    expect(page.querySelectorAll(`[data-board-link='${state}']`)).toHaveLength(2);
    for (const selector of [row, card]) {
      const line = text(page.querySelector(selector));
      expect(line.split(own)).toHaveLength(2);
      expect(line).not.toMatch(/cf4 screen|first message is not read yet|not proof of failure|restart|retry/i);
      expect(line.includes("did not enter it")).toBe(state === "promptHeld");
    }
    fold(page);
    await act(async () => root?.render(screen(who, true)));
    expect(labels(page.querySelector(card))).toEqual(attention ? words : []);
    expect(labels(page.querySelector(band))).toEqual(attention ? words : []);
    expect(!!page.querySelector("[data-mark='attention']")).toBe(attention);
  });

  it.each([
    ["restarting", "none", "board link restarting; its terminal is being started again", "The board is restarting this terminal."],
    ["endUnconfirmed", "personStopThenStart", unconfirmed, stopThenStart],
    ["restartFailed", "personInspect", "board link restart failed; see: cf4 screen w1 T-2",
      `The board could not restart this terminal. ${noScreen}`],
    ["lost", "personInspect", "board link lost; see: cf4 screen w1 T-2", `Board link lost. ${noScreen}`],
  ] as const)("board link %s keeps a no-pane key separate from its live sibling", async (state, action, held, reason) => {
    const entry = link(state, action);
    const who = { ...w1, terminals: [first], boardLinks: [entry] };
    const page = live(screen(who));
    const words = `@w1 · T-2 · ${reason}`;
    expect(cardAsked(cardsOf([who]), "w1", "T-2")).toBe("w1 · T-2");
    expect(labels(page.querySelector(row))).toEqual([words]);
    expect(labels(page.querySelector(card))).toEqual([words]);
    expect(labels(page.querySelector(".terminal-card[data-task='T-1']"))).toEqual([]);
    expect(page.querySelector(`${card} .terminal-host`)).toBeNull();
    expect(text(page.querySelector(card))).not.toMatch(/Terminal closed|automatically|no active task/i);
    await act(async () => root?.render(screen(member("w1", { off: "ended", boardLinks: [entry], held }), true)));
    expect(labels(page.querySelector(card))).toEqual([words]);
    expect(labels(page.querySelector(row))).toEqual([words]);
    expect(text(page)).not.toContain(held);
    expect(attached).toEqual(["pane-1"]);
    if (state === "restarting" || state === "endUnconfirmed") {
      expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    }
    fold(page);
    expect(labels(page.querySelector(band))).toEqual([words]);
  });

  it.each([
    ["lost", "Board link lost."],
    ["unverified", "Board link unverified since the first message. This does not prove the link failed."],
    ["restartFailed", "The board could not restart this terminal."],
  ] as const)("keeps a closed later task's %s board link visible through Resume without its own pane or hold", async (state, reason) => {
    const boardLinks = [link(state, "personInspect")];
    const pause = "project is paused; resume with: cf4 project resume";
    const paused = member("w1", { off: "paused", held: pause, boardLinks });
    const page = live(screen(paused, false, true));
    const message = `@w1 · T-2 · ${reason} ${noScreen}`;
    const onHold = [`${message} Resume leaves this terminal on hold.`];
    expect(labels(page.querySelector(row))).toEqual(onHold);
    expect(labels(page.querySelector(`${card} .terminal-about`))).toEqual(onHold);
    expect(text(page.querySelector(row))).toContain("Resume this thread with cf4 project resume."); // T-1 still starts on Resume.
    expect(text(page.querySelector(card))).not.toMatch(/cf4 project resume|Resume the thread|automatically|cf4 screen/);
    expect(text(page.querySelector(".paused-words"))).toBe("No terminals run while paused. Resume skips stopped members and terminals held for a board link check.");
    expect(text(page.querySelector(".terminal-card:not([data-task]) .terminal-off-why"))).toBe("Resume the thread to start this terminal.");
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    fold(page);
    await act(async () => root?.render(screen(paused, true, true)));
    expect(labels(page.querySelector(band))).toEqual(onHold);
    expect(labels(page.querySelector(`${card} .terminal-head`))).toEqual(onHold);
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(attached).toEqual([]);

    await act(async () => press(page, "Resume"));
    expect(text(page.querySelector(".paused"))).toContain("Not started: @w1");
    // T-1 started. Another Resume and more unread still leave T-2 held.
    const own = "you have unsent text in its terminal";
    const resumed = { ...w1, held: own, terminals: [{ ...first, held: own }], boardLinks };
    await act(async () => root?.render(screen(resumed, true)));
    expect(labels(page.querySelector(band))).toEqual([message]);
    expect(labels(page.querySelector(`${card} .terminal-head`))).toEqual([message]);
    fold(page);
    await act(async () => root?.render(screen({ ...resumed, unread: 2 })));
    expect(labels(page.querySelector(row))).toEqual([message]);
    expect(labels(page.querySelector(`${card} .terminal-about`))).toEqual([message]);
    expect(text(page.querySelector(row)).split(own)).toHaveLength(2);
    expect(text(page.querySelector(card))).not.toContain(own);
    expect(text(page.querySelector(`${card} .terminal-off-why`))).toBe("");
    expect(page.querySelector(`${card} .terminal-host`)).toBeNull();
    expect(attached).toEqual(["pane-1"]);

    if (state === "unverified") {
      press(page, "Stop");
      await act(async () => press(page, "Yes, stop"));
      expect(stops).toEqual(["w1"]);
      await act(async () => root?.render(screen(member("w1", { stopped: true, off: "stopped" }))));
      expect(attached).toEqual(["pane-1"]);
    } else {
      await act(async () => page.querySelector<HTMLButtonElement>(`${card} .terminal-off button`)!.click());
      expect(starts).toEqual(["w1"]);
      await act(async () => root?.render(screen(ready)));
      expect(attached).toEqual(["pane-1", "pane-2"]);
    }
    expect(labels(page)).toEqual([]);
    fold(page);
    expect(page.querySelector("[data-mark='attention']")).toBeNull();
  });

  // As in App, keep the Board mounted behind its rail. Fold worker bands and cards separately.
  const recovery = (who: MemberView, compact = false, setup = { tasks, actions }) => (
    <>
      {screen(who, compact, who.off === "paused", setup)}
      {compact ? <BoardRailLinks members={[who]} /> : null}
    </>
  );

  it.each([
    ["lost", "unverified"], ["unverified", "lost"], ["lost", null], ["unverified", null],
  ] as const)("keeps the first board link %s and later link %s distinct through Close and Resume", async (state, later) => {
    const name = later ? "w1" : "chief";
    const line = later ? row : ".chief-lane";
    const entries = later
      ? [link(state, "personInspect", "T-1"), link(later, "personInspect", "T-2")]
      : [link(state, "personInspect", null)];
    const panels = later ? [".terminal-card[data-task='T-1']", card] : [".terminal-card"];
    const reason = state === "lost" ? "board link lost" : "its board tools have not connected since its first message (not proof of failure)";
    const prefix = `${reason}; ${noScreenHold}`;
    const detail = "inspect this terminal's board connection before starting the member";
    const page = live(recovery(later ? ready : chief));
    for (const [paused, unread] of [[true, 0], [false, 0], [false, 2]] as const) {
      const own = paused ? "project is paused; resume with: cf4 project resume" : detail;
      const who = member(name, {
        ...(later ? {} : { role: "chief", tier: null }), boardLinks: entries,
        off: paused ? "paused" : "ended", unread, held: `${prefix}; ${own}`,
      });
      const messages = entries.map((entry) => {
        const key = entry.task ? `@w1 · ${entry.task}` : "@chief";
        const status = entry.state === "lost" ? "Board link lost." : "Board link unverified since the first message. This does not prove the link failed.";
        return `${key} · ${status} ${noScreen}${paused ? " Resume leaves this terminal on hold." : ""}`;
      });
      await act(async () => root?.render(recovery(who)));
      expect(labels(page.querySelector(line))).toEqual(messages);
      expect(text(page.querySelector(line)).split(detail)).toHaveLength(paused ? 1 : 2);
      for (const [index, panel] of panels.entries()) {
        expect(labels(page.querySelector(`${panel} .terminal-about`))).toEqual([messages[index]]);
        expect(text(page.querySelector(`${panel} .terminal-off-why`))).toBe(paused || index ? "" : detail);
        expect(text(page.querySelector(panel))).not.toMatch(/Resume the thread|automatically|cf4 screen|cf4 project resume/);
        expect(page.querySelector(`${panel} .terminal-host`)).toBeNull();
      }
      if (later) fold(page);
      await act(async () => root?.render(recovery(who, true)));
      expect(labels(page.querySelector(".board-rail-report"))).toEqual(messages);
      expect(labels(page.querySelector(later ? band : line))).toEqual(messages);
      for (const [index, panel] of panels.entries()) {
        expect(labels(page.querySelector(`${panel}[data-collapsed='true'] .terminal-head`))).toEqual([messages[index]]);
      }
      if (later) {
        expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
        fold(page);
      }
    }
    expect(attached).toEqual(later ? ["pane-1", "pane-2"] : ["pane-chief"]);
  });

  const draft = "you have unsent text in the terminal; send it, or clear it and press Enter";
  const startup = "harness exited during startup; last screen: cf4 screen w1 T-2";
  const retainedPane = (taskId: string, held: string | null = null) => terminal(taskId, "kept", { running: false, status: null, held });

  it.each([
    {
      kind: "live with a lost board link", later: { ...second, held: `board link lost; see: cf4 screen w1 T-2; ${draft}` },
      entry: link("lost", "personInspect"), words: [warning], own: draft,
    },
    {
      kind: "live without a board link", later: { ...second, held: draft },
      entry: null, words: [], own: draft,
    },
    {
      kind: "retained after a failed restart", later: retainedPane("T-2", `board link restart failed; see: cf4 screen w1 T-2; ${startup}`),
      entry: link("restartFailed", "personInspect"), words: ["@w1 · T-2 · The board could not restart this terminal. Check this terminal."],
      own: startup,
    },
  ])("keeps T-2 ($kind) on the row after T-1 loses its pane but still awaits acceptance", async ({ later, entry, words, own }) => {
    const onShowTerminal = vi.fn();
    const setup = {
      tasks: [{ ...task(1, "done", "w1"), result: "For review" }, task(2, "working", "w1")],
      actions: { ...actions, onShowTerminal },
    };
    // The host still summarizes T-1. Removing its last screen leaves no T-1 link or hold.
    const details = { unread: later.running ? 1 : 0, ...(entry ? { boardLinks: [entry] } : {}) };
    const after = member("w1", { ...details, off: "ended", terminals: [later] });
    const before = later.running
      ? { ...after, paneId: "kept", terminals: [retainedPane("T-1"), later] }
      : { ...w1, ...details, status: second.status, terminals: [{ ...first, status: second.status }, later] };
    const page = live(recovery(before, false, setup));
    const mounted = page.querySelector(`${card} .terminal-host`);
    expect(mounted).not.toBeNull();
    expect(page.querySelectorAll(`${row} .row-terminal`)).toHaveLength(2);
    expect(labels(page.querySelector(row))).toEqual(words);
    const announcement = page.querySelector(`${row} [data-board-link][role="status"]`);

    await act(async () => root?.render(recovery(after, false, setup)));
    const head = page.querySelector(`${row} .row-head`)!;
    const activity = later.running ? "Idle" : "Terminal closed";
    expect.soft(text(head.querySelector(":scope > .row-status"))).toBe("");
    expect(head.querySelector(".row-title .lamp")?.getAttribute("data-state")).toBe("unknown");
    const holds = head.querySelectorAll(".row-terminals .row-held:not([data-board-link])");
    expect.soft([...holds].map(text)).toEqual([later.running ? `Held: ${own}` : own]);
    expect([...head.querySelectorAll(".row-terminal")].map(text)).toEqual([`T-2${activity}`]);
    expect(labels(head.querySelector(".row-terminals li"))).toEqual(words);
    expect(head.querySelectorAll('[data-board-link][role="status"]')).toHaveLength(words.length);
    expect(head.querySelector('[data-board-link][role="status"]')).toBe(announcement);
    expect(text(head.querySelector(".row-unread"))).toBe(later.running ? "1 unread" : "");
    expect(text(head)).not.toMatch(/No terminal to show|board link (lost|restart failed);/);
    const panel = page.querySelector(card)!;
    expect(text(panel.querySelector(".terminal-status"))).toBe(activity);
    expect(page.querySelectorAll(".terminal-card")).toHaveLength(1);
    expect(page.querySelector(`${row} [aria-label="Show T-1's terminal"]`)).toBeNull();
    for (const surface of [head, panel]) {
      expect(labels(surface)).toEqual(words);
      expect(text(surface).split(own)).toHaveLength(2);
    }
    const show = head.querySelector<HTMLButtonElement>(".row-terminal")!;
    expect(show.title).toBe("Show T-2's terminal");
    act(() => show.click());
    const eye = page.querySelector<HTMLButtonElement>(`${row} .card-terminal [aria-label="Show T-2's terminal"]`)!;
    act(() => eye.click());
    expect(onShowTerminal.mock.calls).toEqual([["w1", "T-2"], ["w1", "T-2"]]);
    expect(cardAsked(cardsOf([after]), "w1", "T-2")).toBe("w1 · T-2");

    fold(page);
    await act(async () => root?.render(recovery(after, true, setup)));
    for (const selector of [band, ".board-rail-report", `${card}[data-collapsed='true'] .terminal-head`]) {
      expect(labels(page.querySelector(selector))).toEqual(words);
    }
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(text(page.querySelector(`${card} .terminal-collapsed-status`))).toBe(activity);
    expect(page.querySelector(`${card} .terminal-host`)).toBe(mounted);

    // After both screens go away, the link points to the Board and no screen can be opened.
    if (entry) {
      fold(page);
      await act(async () => root?.render(recovery({ ...after, terminals: [] }, false, setup)));
      const reason = entry.state === "lost" ? "Board link lost." : "The board could not restart this terminal.";
      expect(text(page.querySelector(`${row} .row-head > .row-status`))).toBe("No terminal to show");
      for (const selector of [row, card]) {
        expect(labels(page.querySelector(selector))).toEqual([`@w1 · T-2 · ${reason} ${noScreen}`]);
        expect(text(page.querySelector(selector))).not.toContain(own);
      }
      expect(page.querySelector(".row-terminal, .card-terminal, .terminal-host")).toBeNull();
    }
    expect(attached).toEqual([before.paneId, later.paneId]);
  });

  it("uses the summary once when only the first pane remains or it was the only task", async () => {
    const held = `board link lost; see: cf4 screen w1 T-1; ${draft}`;
    const earlier = { ...first, held };
    const who = { ...w1, unread: 1, status: earlier.status, held, terminals: [earlier], boardLinks: [link("lost", "personInspect", "T-1")] };
    const page = live(screen({ ...who, terminals: [earlier, second] }));
    for (const open of [tasks, [task(1, "working", "w1")]]) {
      await act(async () => root?.render(screen(who, false, false, { tasks: open, actions })));
      const head = page.querySelector(`${row} .row-head`)!;
      expect(head.querySelector(".row-terminals")).toBeNull();
      expect(text(head.querySelector(".row-status"))).toBe("Working");
      expect(text(head).split(draft)).toHaveLength(2);
      expect(labels(head)).toEqual(["@w1 · T-1 · Board link lost. Check this terminal."]);
      expect(labels(page.querySelector(".terminal-card[data-task='T-1']"))).toEqual(labels(head));
      expect(page.querySelector(card)).toBeNull();
    }
    expect(attached).toEqual(["pane-1", "pane-2"]);
  });

  it("keeps first-task startup guidance and member stop controls beside a later terminal", async () => {
    const waiting = "terminal has not started yet";
    const starting = member("w1", { off: "ready", held: waiting, unread: 1, terminals: [second] });
    const page = live(screen(starting));
    const head = page.querySelector(`${row} .row-head`)!;
    expect(text(head.querySelector(".row-status"))).toBe("Ready");
    expect(text(head.querySelector(":scope > .row-held"))).toBe(waiting);
    expect(text(head.querySelector(".row-tools .quiet-button"))).toBe("Start");
    expect(text(head.querySelector(".row-terminal"))).toBe("T-2Idle");
    expect(text(page.querySelector(card))).not.toContain(waiting);

    const stopped = member("w1", { off: "stopped", stopped: true, terminals: [retainedPane("T-2")] });
    await act(async () => root?.render(screen(stopped)));
    expect(text(head.querySelector(".row-status"))).toBe("Stopped");
    expect(text(head.querySelector(".row-tools .quiet-button"))).toBe("Start");
    const paused = member("w1", { off: "paused", terminals: stopped.terminals });
    await act(async () => root?.render(screen(paused, false, true)));
    expect(text(page.querySelector(`${row} .row-status`))).toBe("Paused");
    expect(page.querySelector(`${row} .row-tools .quiet-button`)).toBeNull();
    expect(attached).toEqual(["pane-2", "kept"]);
  });

  it.each([["w1", "T-1"], ["w1", "T-2"], ["chief", null]] as const)(
    "replaces the retained board link screen for @%s %s with its own status on removal", async (name, taskId) => {
      const later = taskId === "T-2";
      const who = taskId ? `@w1 · ${taskId}` : "@chief";
      const line = taskId ? row : ".chief-lane";
      const panel = taskId ? `.terminal-card[data-task='${taskId}']` : ".terminal-card";
      const sibling = taskId ? [second] : [];
      const own = "harness exited during startup";
      const command = `cf4 screen ${name}${taskId ? ` ${taskId}` : ""}`;
      const held = `board link restart failed; see: ${command}; ${own}; last screen: ${command}`;
      const kept = terminal(taskId, "kept", { running: false, status: null, held });
      const boardLinks = [link("restartFailed", "personInspect", taskId)];
      const before = later ? { ...w1, boardLinks, terminals: [first, kept] } : member(name, {
        ...(taskId ? {} : { role: "chief", tier: null }), off: "ended", held, paneId: kept.paneId,
        boardLinks, terminals: [kept, ...sibling],
      });
      const page = live(recovery(before));
      const message = `${who} · The board could not restart this terminal.`;
      expect(labels(page.querySelector(line))).toEqual([`${message} Check this terminal.`]);
      expect(text(page.querySelector(panel))).toContain(`${own}; last screen: ${command}`);
      expect(page.querySelector(`${panel} .terminal-host`)).not.toBeNull();

      const prefix = `board link restart failed; ${noScreenHold}`;
      const removed = later ? { ...w1, boardLinks, terminals: [first] } :
        { ...before, paneId: null, held: `${prefix}; ${own}`, terminals: sibling };
      if (taskId) fold(page);
      for (const [view, action] of [[before, "Check this terminal."], [removed, noScreen]] as const) {
        await act(async () => root?.render(recovery(view, true)));
        for (const selector of [taskId ? band : line, ".board-rail-report", `${panel}[data-collapsed='true'] .terminal-head`]) {
          expect(labels(page.querySelector(selector))).toEqual([`${message} ${action}`]);
        }
        if (taskId) expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
        expect(!!page.querySelector(`${panel} .terminal-host`)).toBe(view === before);
      }
      if (taskId) fold(page);
      await act(async () => root?.render(recovery(removed)));
      for (const selector of [line, panel]) {
        const surface = page.querySelector(selector);
        expect(labels(surface)).toEqual([`${message} ${noScreen}`]);
        // A later key has no TerminalView or own held once its screen is gone.
        expect(text(surface).split(own)).toHaveLength(later ? 1 : 2);
        expect(text(surface)).not.toMatch(/cf4 screen|Check this terminal|last screen|board link restart failed;/);
      }
      expect(page.querySelector(`${panel} .terminal-host`)).toBeNull();
      if (later) {
        expect(attached).toEqual(["pane-1", "kept"]);
        return;
      }
      const paused = { ...removed, off: "paused" as const, terminals: [], held: `${prefix}; project is paused; resume with: cf4 project resume` };
      await act(async () => root?.render(recovery(paused, true)));
      const onHold = [`${message} ${noScreen} Resume leaves this terminal on hold.`];
      expect(labels(page.querySelector(line))).toEqual(onHold);
      expect(labels(page.querySelector(`${panel} .terminal-head`))).toEqual(onHold);
      expect(text(page.querySelector(line))).not.toContain("cf4 project resume");
      expect(text(page.querySelector(panel))).not.toMatch(/cf4 project resume|Resume the thread|automatically|cf4 screen/);
      // The first task or seat gets its own hold again after Resume, even with no pane.
      const resumed = { ...removed, terminals: taskId ? [terminal("T-2", "resumed-2")] : [] };
      for (const unread of [0, 1]) {
        await act(async () => root?.render(recovery({ ...resumed, unread })));
        expect(labels(page.querySelector(line))).toEqual([`${message} ${noScreen}`]);
        expect(text(page.querySelector(`${panel} .terminal-off-why`))).toBe(own);
        expect(text(page.querySelector(line)).split(own)).toHaveLength(2);
      }
      expect(attached).toEqual(taskId ? ["kept", "pane-2", "resumed-2"] : ["kept"]);
    },
  );

  it("distinguishes the first task's missing screen from a retained sibling with the same board link state", async () => {
    const failure = "could not start the terminal; no such file";
    const ended = "harness exited during startup; last screen: cf4 screen w1 T-2";
    const retained = terminal("T-2", "pane-2", {
      running: false, status: null, held: `board link restart failed; see: cf4 screen w1 T-2; ${ended}`,
    });
    const who = member("w1", {
      off: "ended", held: `board link restart failed; ${noScreenHold}; ${failure}`, terminals: [retained],
      boardLinks: [link("restartFailed", "personInspect", "T-1"), link("restartFailed", "personInspect")],
    });
    const missing = `@w1 · T-1 · The board could not restart this terminal. ${noScreen}`;
    const kept = "@w1 · T-2 · The board could not restart this terminal. Check this terminal.";
    const firstCard = ".terminal-card[data-task='T-1']";
    const page = live(screen(who));
    const line = page.querySelector(row);
    expect(labels(line).sort()).toEqual([missing, kept]);
    expect(text(line?.querySelector(".row-head > .row-status"))).toBe("");
    expect([...line!.querySelectorAll(".row-terminal")].map(text).sort()).toEqual(["T-1No terminal to show", "T-2Terminal closed"]);
    expect(labels(page.querySelector(`${firstCard} .terminal-about`))).toEqual([missing]);
    expect(labels(page.querySelector(`${card} .terminal-about`))).toEqual([kept]);
    expect(text(page.querySelector(`${firstCard} .terminal-off-why`))).toBe(failure);
    expect(text(page.querySelector(`${card} .terminal-about .terminal-note:not([data-board-link])`))).toBe(`Held: ${ended}`);
    for (const diagnostic of [failure, ended]) expect(text(line).split(diagnostic)).toHaveLength(2);
    expect(text(page)).not.toContain("board link restart failed;");
    expect(page.querySelector(`${firstCard} .terminal-host`)).toBeNull();
    expect(page.querySelector(`${card} .terminal-host`)).not.toBeNull();
    fold(page);
    await act(async () => root?.render(screen(who, true)));
    expect(labels(page.querySelector(band))).toEqual([missing, kept]);
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(labels(page.querySelector(`${firstCard} .terminal-head`))).toEqual([missing]);
    expect(labels(page.querySelector(`${card} .terminal-head`))).toEqual([kept]);
    expect(page.querySelector(".terminal-about [data-board-link]")).toBeNull();
    expect(attached).toEqual(["pane-2"]);
  });

  it("directs a standing seat without a screen to its own Board status in both modes", async () => {
    const seat = member("chief", {
      role: "chief", tier: null, off: "ended", held: `board link lost; ${noScreenHold}`,
      boardLinks: [link("lost", "personInspect", null)],
    });
    const page = live(screen(seat));
    const words = [`@chief · Board link lost. ${noScreen}`];
    expect(labels(page.querySelector(".chief-lane"))).toEqual(words);
    expect(labels(page.querySelector(".terminal-card .terminal-about"))).toEqual(words);
    expect(text(page)).not.toMatch(/board link lost;|cf4 screen|T-\d|automatically/i);
    await act(async () => root?.render(screen(seat, true)));
    expect(labels(page.querySelector(".terminal-card .terminal-head"))).toEqual(words);
    expect(page.querySelectorAll('[data-board-link][role="status"]')).toHaveLength(1);
    expect(attached).toEqual([]);
  });

  it("board link on the Chief's seat uses no task, and an older host's hold stands on its own", async () => {
    const held = "board link lost; see: cf4 screen chief; you have unsent text in its terminal";
    const seat = { ...chief, held, boardLinks: [link("lost", "personInspect", null)] };
    const page = live(screen(seat));
    const words = ["@chief · Board link lost. Check this terminal."];
    expect(labels(page.querySelector(".chief-lane"))).toEqual(words);
    expect(labels(page.querySelector(".terminal-card"))).toEqual(words);
    expect(text(page)).not.toMatch(/cf4 screen|T-\d/);
    expect(text(page).match(/you have unsent text/g)).toHaveLength(2);
    await act(async () => root?.render(screen({ ...chief, held })));
    expect(labels(page)).toEqual([]);
    expect(text(page.querySelector(".terminal-card .terminal-note"))).toBe(`Held: ${held}`);
  });

  it("keeps the live sibling's hold when the first board link has no pane", async () => {
    const own = "you have unsent text in its terminal";
    const held = `the board typed its first message but did not enter it; check its prompt: cf4 screen w1 T-2; ${own}`;
    const who = member("w1", {
      off: "ended", held: unconfirmed, terminals: [{ ...second, held }],
      boardLinks: [link("endUnconfirmed", "personStopThenStart", "T-1"), link("promptHeld", "personInspect")],
    });
    const page = live(screen(who));
    const lines = labels(page.querySelector(row));
    expect(lines).toHaveLength(2);
    expect(lines).toContain("@w1 · T-2 · The board typed its first message but did not enter it. Check the prompt.");
    expect(text(page.querySelector(row)).split(own)).toHaveLength(2);
    expect(text(page.querySelector(card))).toContain(own);
    expect(text(page.querySelector(".terminal-card[data-task='T-1']"))).not.toContain(own);
    expect(text(page)).not.toContain("cf4 screen");
    fold(page);
    await act(async () => root?.render(screen(who, true)));
    expect(labels(page.querySelector(band)).sort()).toEqual(lines.sort());
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(attached).toEqual(["pane-2"]);
  });

  it("keeps the hold with its task when an older board link outlives the task's pane", async () => {
    const own = "could not start the terminal";
    const failed = link("restartFailed", "personInspect");
    const who = member("w1", {
      off: "ended", held: `board link restart failed; see: cf4 screen w1 T-2; ${own}`,
      boardLinks: [link("endUnconfirmed", "personStopThenStart", "T-1"), failed],
    });
    const page = live(screen(who));
    expect(text(page.querySelector(row)).split(own)).toHaveLength(2);
    expect(text(page.querySelector(`${card} .terminal-off-why`))).toBe(own);
    expect(text(page.querySelector(".terminal-card[data-task='T-1']"))).not.toContain(own);
    expect(text(page)).not.toContain("board link restart failed; see:");
    const secondCard = page.querySelector(card)!;
    expect(secondCard.querySelector("[data-board-link='restartFailed']")).not.toBeNull();
    expect(text(secondCard)).not.toContain("T-1");
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    act(() => root?.render(screen({ ...who, boardLinks: [failed] })));
    expect(text(secondCard.querySelector(".terminal-off-why"))).toBe(own);
    expect(text(page.querySelector(".row-tools .quiet-button"))).toBe("Start");
    const start = secondCard.querySelector<HTMLButtonElement>(".terminal-off button")!;
    expect(text(start)).toBe("Start");
    await act(async () => start.click());
    expect(starts).toEqual(["w1"]);
    expect(attached).toEqual([]);
  });

  it.each(stoppedHolds)("keeps a stopped sibling's own status without advice to start the whole member (%s)", (held) => {
    const failed = link("restartFailed", "personInspect");
    const reason = held === startAdvice ? "board link restart failed; see: cf4 screen w1 T-2" : `board link restart failed; ${noScreenHold}`;
    const who = member("w1", {
      off: "stopped", stopped: true, unread: 1, held: `${reason}; ${held}`,
      boardLinks: [link("endUnconfirmed", "personStopThenStart", "T-1"), failed],
    });
    const page = live(screen(who));
    const sibling = page.querySelector(card)!;
    expect(text(sibling.querySelector(".terminal-status"))).toBe("Stopped");
    expect(labels(sibling)).toEqual([`@w1 · T-2 · The board could not restart this terminal. ${noScreen}`]);
    expect(text(sibling)).not.toMatch(/T-1|Stop requested|Start it to resume|cf4 team start/);
    expect(text(page)).not.toMatch(/stopped by you|start again with:/);
    expect(text(sibling.querySelector(".terminal-off"))).toBe("No terminal to show.");
    expect(sibling.querySelector(".terminal-off button")).toBeNull();
    act(() => root?.render(screen({ ...who, boardLinks: [failed], held: `${reason}; ${startAdvice}` })));
    expect(text(sibling.querySelector(".terminal-off-what"))).toBe("Stopped.");
    expect(text(sibling.querySelector(".terminal-off-why"))).toBe("Start it to resume delivery.");
    expect(text(sibling.querySelector(".terminal-off button"))).toBe("Start");
  });

  const pending = [link("endUnconfirmed", "personStopThenStart", "T-1"), link("restarting", "none", "T-1")];
  it.each(pending)("withholds a retained sibling's header Start while T-1 is $state", async (guard) => {
    const fact = "terminal exited while T-2 is in progress";
    const held = `${fact}; restart with: cf4 team start w1`;
    const ended = { ...second, running: false, status: null, held };
    const who = member("w1", { off: "ended", paneId: ended.paneId, held, terminals: [ended] });
    // The first task has no pane. Only the second has a last screen to show.
    const reason = guard.state === "endUnconfirmed" ? unconfirmed : "board link restarting; its terminal is being started again";
    const page = live(screen(member("w1", { off: "ended", held: reason, terminals: [{ ...ended, held: fact }], boardLinks: [guard] })));
    const sibling = page.querySelector(card)!;
    const buttons = () => [...sibling.querySelectorAll<HTMLButtonElement>(".terminal-tools button")].map(text);
    expect(labels(sibling)).toEqual([]);
    expect(text(sibling.querySelector(".terminal-status"))).toBe("Terminal closed");
    expect(buttons()).toEqual(["History"]);
    const endedRow = page.querySelector(`${row} [title="Show T-2's terminal"]`)?.closest("li");
    expect(text(endedRow?.querySelector(".row-held"))).toBe(fact);
    const action = guard.state === "endUnconfirmed" ? stopThenStart : "The board is restarting this terminal.";
    expect(labels(page.querySelector(row))).toEqual([`@w1 · T-1 · ${action}`]);
    expect(labels(page.querySelector(".terminal-card[data-task='T-1']"))).toEqual([`@w1 · T-1 · ${action}`]);
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    expect(attached).toEqual(["pane-2"]);
    // Older hosts include a bare restart command even while a sibling is guarded.
    await act(async () => root?.render(screen({ ...who, boardLinks: [guard] })));
    expect(buttons()).toEqual(["History"]);
    expect(text(page.querySelector(row))).toContain(fact);
    expect(text(page.querySelector(row))).not.toContain("restart with:");
    await act(async () => root?.render(screen(who)));
    expect(buttons()).toEqual(["History", "Start"]);
    expect(text(page.querySelector(row))).toContain(held);
    expect(attached).toEqual(["pane-2"]);
  });

  it.each(pending)("keeps the same member's limit but withholds Try again while T-1 is $state", async (guard) => {
    // The board's own pause, as a host of today sends it, with no end set: shown on the row, the list and the card.
    const who = member("w1", {
      running: true, paneId: second.paneId, status: second.status, terminals: [second],
      availability: { state: "resting", kind: "model", untilMs: Date.now() + 60_000 },
    });
    const page = live(screen({ ...who, boardLinks: [guard] }));
    const sibling = page.querySelector(card)!;
    const status = () => text(page.querySelector(row + " .row-status"));
    const tools = () => [...sibling.querySelectorAll(".terminal-tools button")].map(text);
    expect(status()).toContain("Model unavailable");
    expect(text(page)).not.toMatch(/Reported|cooldown|Cooling down/i);
    expect(labels(sibling)).toEqual([]);
    expect(text(sibling.querySelector(".terminal-status"))).toContain("Model unavailable");
    expect(tools()).toContain("Stop");
    // No start of any kind while a stop is unconfirmed or a restart is under way: not on the row, not on the card.
    expect(tools().some((one) => /^Try /.test(one))).toBe(false);
    expect(page.querySelector(".row-tools .quiet-button")).toBeNull();
    await act(async () => root?.render(screen(who)));
    expect(status()).toContain("Model unavailable");
    expect(text(page.querySelector(".row-tools .quiet-button"))).toBe("Try @w1 again now");
    expect(page.querySelector(".row-tools .quiet-button")?.getAttribute("aria-label")).toBe("Try @w1 again now: ends its board pause");
    expect(tools()).toContain("Try @w1 again now");
    await act(async () => press(page, "Try @w1 again now: ends its board pause"));
    expect(starts).toEqual(["w1"]);
    expect(attached).toEqual(["pane-2"]);
  });

  it("keeps a quota block off the other task's live terminal and authorizes no ordinary Start", () => {
    const who: MemberView = {
      ...w1, terminals: [first, second],
      availability: { state: "blocked", kind: "usage", task: "T-1", key: { incident: 3, version: 1 }, sinceMs: 1 },
    };
    const page = live(screen(who));
    expect(text(page.querySelector(row + " .row-status"))).toContain("Blocked");
    expect(text(page.querySelector(card + " .terminal-status"))).toBe("Idle");
    expect(page.querySelector("button[data-retry]")).toBeNull();
  });

  it("keeps the confirmation requirement above Start on every card when another board link is held", async () => {
    const prefix = "board link restart held; its previous terminal could not be confirmed stopped; " +
      "run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms all have stopped";
    const own = "another reason; details";
    const who = member("w1", {
      off: "ended", held: `${prefix}; ${own}`,
      boardLinks: [link("endUnconfirmed", "personStopThenStart", "T-1"), link("lost", "personInspect")],
    });
    const pause = `${prefix}; project is paused; resume with: cf4 project resume`;
    const page = live(screen({ ...who, off: "paused", held: pause }, false, true));
    const guarded = ".terminal-card[data-task='T-1']";
    const messages = [`@w1 · T-1 · ${stopThenStart}`, `@w1 · T-2 · Board link lost. ${noScreen}`];
    expect(labels(page.querySelector(guarded))).toEqual([messages[0]]);
    expect(text(page.querySelector(row))).not.toContain("cf4 project resume");
    expect(text(page.querySelector(guarded))).not.toContain("cf4 project resume");
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    await act(async () => root?.render(screen(who)));
    expect(labels(page.querySelector(row))).toEqual(messages);
    for (const selector of [row, guarded]) {
      const shown = text(page.querySelector(selector));
      expect(shown.split(own)).toHaveLength(2);
      expect(shown.match(/cf4 team start w1/g)).toHaveLength(1);
      expect(shown).not.toContain("board link restart held;");
    }
    expect(text(page.querySelector(card))).not.toContain(own);
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    fold(page);
    await act(async () => root?.render(screen(who, true)));
    expect(labels(page.querySelector(band))).toEqual(messages);
    expect(labels(page.querySelector(`${guarded} .terminal-head`))).toEqual([messages[0]]);
    expect(labels(page.querySelector(`${card} .terminal-head`))).toEqual([messages[1]]);
    expect(text(page.querySelector(`${band} [data-mark='attention']`))).toBe("1 needs attention");
    expect(attached).toEqual([]);
  });

  it.each(stoppedHolds)("shows one stop request and the board link's recovery action for an unconfirmed end (%s)", (held) => {
    const who = member("w1", {
      stopped: true, off: "stopped", unread: 1, held: `${unconfirmed}; ${held}`,
      boardLinks: [{ ...link("endUnconfirmed", "personStopThenStart"), sinceMs: 0 }],
    });
    const page = live(screen(who));
    expect(text(page.querySelector(`${row} .row-unread`))).toBe("1 unread");
    expect(page.querySelectorAll('[data-board-link="endUnconfirmed"][role="status"]')).toHaveLength(1);
    // The fold label is CSS-hidden while the card is expanded.
    for (const selector of [row, `${card} .terminal-about`]) {
      const line = text(page.querySelector(selector));
      expect(line.match(/Stop requested/g)).toHaveLength(1);
      expect(labels(page.querySelector(selector))).toEqual([`@w1 · T-2 · ${stopThenStart}`]);
      expect(line.match(/cf4 team start w1/g)).toHaveLength(1);
      expect(line).not.toMatch(/stopped by you|Start it to resume|start again with|closed/i);
    }
    expect(text(page.querySelector(`${card} .terminal-off`))).toBe("No terminal to show.");
    expect(page.querySelector(".terminal-off button, .row-tools .quiet-button")).toBeNull();
    act(() => root?.render(screen(member("w1", { stopped: true, off: "stopped", unread: 1, held: startAdvice }))));
    expect(labels(page)).toEqual([]);
    expect(text(page.querySelector(`${row} .row-held`))).toBe(startAdvice);
    expect(text(page.querySelector(".row-tools .quiet-button"))).toBe("Start");
    expect(text(page.querySelector(".terminal-off-why"))).toBe("Start it to resume delivery.");
    expect(text(page.querySelector(".terminal-off button"))).toBe("Start");
    expect(attached).toEqual([]);
  });

  it("keeps the stop request in the Chief's row, which has no separate activity line", () => {
    const page = live(screen(member("chief", {
      role: "chief", tier: null, stopped: true, off: "stopped", unread: 1,
      held: `${unconfirmed.replaceAll("w1", "chief")}; stopped by you`,
      boardLinks: [link("endUnconfirmed", "personStopThenStart", null)],
    })));
    for (const selector of [".chief-lane", ".terminal-card .terminal-about"]) {
      const surface = page.querySelector(selector);
      expect(text(surface).match(/Stop requested/g)).toHaveLength(1);
      expect(labels(surface)).toEqual([`@chief · ${stopThenStart.replaceAll("w1", "chief")}`]);
    }
    expect(text(page.querySelector(".terminal-off"))).toBe("No terminal to show.");
  });

  it("changes a lost board link's action only when the host changes it", async () => {
    const page = live(screen(lost));
    const status = page.querySelector(`${row} [data-board-link][role='status']`);
    const held = "board link lost; the board starts its terminal again on the same task once, when nothing is in flight";
    const changed = {
      ...lost, boardLinks: [link("lost", "boardRestartsWhenSafe")],
      terminals: [first, { ...second, held }],
    };
    await act(async () => root?.render(screen(changed, true)));
    expect(page.querySelector(`${row} [data-board-link][role='status']`)).toBe(status);
    const words = "@w1 · T-2 · Board link lost. The board can restart this terminal once on the same task when safe.";
    expect(labels(page.querySelector(row))).toEqual([words]);
    expect(labels(page.querySelector(card))).toEqual([words]);
    expect(text(page)).not.toMatch(/Held:|Check this terminal|Stop this member|retry/i);
  });
});

describe("zero unmount / exactly 1 paneAttach per pane across workspace changes (#17, #30)", () => {
  it("keeps 2 Counsels and Chief mounted (1 attach / 0 detach each) across Show/Hide, Terminals open/close, collapses, hire/fire, and reconnect", async () => {
    const counsel1 = member("counsel1", {
      role: "counsel",
      tier: null,
      paneId: "pane-c1",
      running: true,
      status: { state: "idle" },
      terminals: [terminal(null, "pane-c1", { status: { state: "idle" } })],
    });
    const counsel2 = member("counsel2", {
      role: "counsel",
      tier: null,
      paneId: "pane-c2",
      running: true,
      status: { state: "idle" },
      terminals: [terminal(null, "pane-c2", { status: { state: "idle" } })],
    });
    let currentBoard: BoardView = board([chief, counsel1, counsel2, w1], [task(1, "working", "w1")]);
    const hostInfo = { hostId: "h1", bootId: "b1", os: "macos", arch: "aarch64", hostname: "local", homeDir: "/Users/test", pathSep: "/", capabilities: [] as string[] };
    let linkState: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.10", since: 1, host: hostInfo };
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

    const visibleCols = (page: HTMLElement) =>
      [...page.querySelectorAll<HTMLElement>(".workspace-col")]
        .filter((el) => !el.hidden)
        .map((el) => el.getAttribute("data-column"));

    const page = live(<App link={fakeLink} />);
    await flush();
    await flush();

    // Initial mount: Counsel | Chief | Board visible; Terminals hidden until a worker terminal is shown.
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board"]);
    expect(page.querySelector<HTMLElement>(".workspace-col[data-column='terminals']")?.hidden).toBe(true);
    expect(attaches["pane-c1"]).toBe(1);
    expect(attaches["pane-c2"]).toBe(1);
    expect(attaches["pane-chief"]).toBe(1);

    // 1. Reveal worker (opens Terminals column), collapse & expand Terminals, then hide worker (closes Terminals column).
    press(page, "Show @w1's terminal");
    await flush();
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board", "terminals"]);
    expect(attaches["pane-1"]).toBe(1);

    press(page, "Hide Terminals");
    await flush();
    press(page, "Show Terminals");
    await flush();

    press(page, "Hide @w1's terminals");
    await flush();
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board"]);
    expect(page.querySelector<HTMLElement>(".workspace-col[data-column='terminals']")?.hidden).toBe(true);

    // 2. Collapse & expand Projects, Chief, and Counsel (while 3 columns are open).
    press(page, "Hide Projects");
    await flush();
    expect(page.querySelector(".shell")?.getAttribute("data-projects")).toBe("hidden");
    const projectsRail = page.querySelector<HTMLButtonElement>(".sidebar .col-rail-label");
    expect(projectsRail?.textContent).toBe("Projects");
    act(() => projectsRail?.click());
    await flush();

    press(page, "Hide Chief");
    await flush();
    expect(page.querySelector(".workspace-col[data-column='chief']")?.getAttribute("data-collapsed")).toBe("true");
    press(page, "Show Chief");
    await flush();
    press(page, "Hide Counsel");
    await flush();
    press(page, "Show Counsel");
    await flush();

    // Re-reveal worker a second time -> opens 4th column again without disturbing standing panes.
    press(page, "Show @w1's terminal");
    await flush();
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board", "terminals"]);

    // 3. Hire a designer and remove it via live board updates: existing standing panes stay untouched!
    const d1 = member("d1", { role: "designer", tier: "standard", paneId: "pane-d1", running: true, terminals: [terminal("T-2", "pane-d1")] });
    currentBoard = { ...board([chief, counsel1, counsel2, w1, d1], [task(1, "working", "w1"), task(2, "working", "d1")]), change: 2 };
    act(() => {
      for (const fn of eventListeners) fn({ event: "boardChanged", project: "p", change: 2, listed: false });
    });
    await flush();

    currentBoard = { ...board([chief, counsel1, counsel2, w1], [task(1, "working", "w1")]), change: 3 };
    act(() => {
      for (const fn of eventListeners) fn({ event: "boardChanged", project: "p", change: 3, listed: false });
    });
    await flush();

    // 4. Transient reconnect (`since` increments with same hostId/bootId).
    linkState = { kind: "connected", hostVersion: "4.0.0-alpha.10", since: 2, host: hostInfo };
    act(() => {
      for (const fn of stateListeners) fn();
    });
    await flush();

    // Exact stability invariant: 1 fresh paneAttach & 0 detaches across every single standing pane!
    for (const id of ["pane-c1", "pane-c2", "pane-chief"]) {
      expect(attaches[id]).toBe(1);
      expect(detaches[id] ?? 0).toBe(0);
    }
  });
});

describe("a brief drop of the host (R1)", () => {
  it("keeps the Chief's terminal mounted and resumes it by since_seq on the same boot, clearing it once when the boot changed", async () => {
    const resets = vi.spyOn(Terminal.prototype, "reset");
    try {
      const { link, attaches, detaches, become } = linkThroughDrops();
      const page = live(<App link={link} />);
      await flush();
      await flush();
      expect(attaches).toEqual([{ pane: "pane-chief", since: null }]);
      const mounted = page.querySelector(".terminal-card[data-member='chief'] .terminal-host");
      expect(mounted).not.toBeNull();

      // The host goes for a moment, and the same host, same boot, comes back.
      become({ kind: "noHost", why: "connection lost", reason: "error" });
      await flush();
      become({ kind: "connecting" });
      await flush();
      become({ kind: "connected", hostVersion: "4.0.0-alpha.10", since: 2, host: hostInfo("b1") });
      await flush();
      await flush();
      expect(attaches).toEqual([
        { pane: "pane-chief", since: null },
        { pane: "pane-chief", since: 5 },
      ]);
      // Never unmounted: the same terminal, and only the old showing's number ended by the resume.
      expect(page.querySelector(".terminal-card[data-member='chief'] .terminal-host")).toBe(mounted);
      expect(detaches).toEqual([{ pane: "pane-chief", attach: 1 }]);
      expect(resets).not.toHaveBeenCalled();

      // The host restarted (a new boot) behind another drop: the terminal is cleared once, and shown afresh.
      become({ kind: "noHost", why: "connection lost", reason: "error" });
      await flush();
      become({ kind: "connected", hostVersion: "4.0.0-alpha.10", since: 3, host: hostInfo("b2") });
      await flush();
      await flush();
      expect(attaches.at(-1)).toEqual({ pane: "pane-chief", since: null });
      expect(attaches.filter((one) => one.since === null)).toHaveLength(2);
      expect(resets).toHaveBeenCalledTimes(1);
      expect(page.querySelector(".terminal-card[data-member='chief'] .terminal-host")).toBe(mounted);
    } finally {
      resets.mockRestore();
    }
  });
});

describe("names and words that agree", () => {
  it("shows in a terminal card's head the words its Try again's name begins with, beside Stop and on a kept pane", () => {
    const rate = member("w4", {
      paneId: "pane-4", running: true, status: { state: "error", msg: "rate limit" },
      limit: { kind: "rate", heading: "Rate limited by provider", task: "T-12" },
    });
    const cases: Array<[MemberView, string, string, string[]]> = [
      [rate, "Try @w4 again now", "Try @w4 again now: resumes T-12", ["History", "Try @w4 again now", "Stop"]],
    ];
    for (const [who, shown, name, tools] of cases) {
      const page = drawn(<TerminalCard bridge={bridge} project="p" member={who} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
      const buttons = [...page.querySelectorAll(".terminal-head .terminal-tools > button")];
      expect(buttons.map((one) => one.textContent), who.name).toEqual(tools);
      const again = buttons.filter((one) => one.getAttribute("aria-label")?.startsWith("Try "));
      expect(again.map((one) => [one.className, one.textContent, one.getAttribute("aria-label")]), who.name).toEqual([["quiet-button", shown, name]]);
      // The words shown begin its name in one piece. The name is the one thing said of it: its tip is on its words, for a pointer.
      expect(name.startsWith(shown), who.name).toBe(true);
      expect([again[0]?.getAttribute("title"), again[0]?.querySelector("[title]")?.getAttribute("title")], who.name).toEqual([null, name]);
      // The pane is shown, so the head's is its only retry.
      expect(page.querySelector(".terminal-off"), who.name).toBeNull();
      expect(page.querySelectorAll('button[aria-label^="Try "]'), who.name).toHaveLength(1);
    }
  });
});

describe("Switch handover, inline Switch now, and Off::Starting (SW-02, SW-04)", () => {
  const PI: HarnessView = { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false };
  const fable: ModelChoice = { id: "fable", provider: "anthropic", label: "Fable", efforts: [] };
  const luna: ModelChoice = { id: "luna", provider: "openai", label: "Luna", efforts: [] };
  const settled = async () => {
    await act(async () => {
      await new Promise((done) => setTimeout(done, 0));
    });
  };

  it("shows waitingOn, inline Switch now… with consequence confirmation, and surfaces RPC refusal without hiding pending switch", async () => {
    const calls: BoardCall[] = [];
    let changed = 0;
    let switchNowResponse: HostResponse = { kind: "error", code: "refused", message: "chief: its terminal did not confirm its stop" };
    const host: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "paneAttach") {
          return {
            kind: "paneAttached",
            attach: 1,
            pane: { paneId: req.pane_id, cols: 100, rows: 30, seq: 0, alive: true, exitCode: null, rootStatus: null, subStatuses: [] },
            replay_base64: "",
            replay_end_seq: 0,
            truncated: false,
            replay_chunked: false,
          };
        }
        if (req.op === "board") {
          calls.push(req.call);
          if (req.call.call === "memberSwitchNow") return switchNowResponse;
        }
        return { kind: "ok" };
      },
    };
    const waitingChief: MemberView = {
      ...chief,
      harness: "pi",
      model: "anthropic/fable",
      modelName: "anthropic/fable",
      switchingTo: "pi (openai/luna)",
      pendingSwitch: { to: "pi (openai/luna)", skipHistory: false, waitingOn: "working" },
    };
    const page = live(<TerminalCard bridge={host} project="p" member={waitingChief} since={1} lit={false} onKeys={nothing} onChanged={() => (changed += 1)} />);
    await settled();

    // Chief still NEVER has a Stop button, even while a pending switch waits.
    expect([...page.querySelectorAll(".terminal-tools button")].map(text)).toEqual(["Switch", "History"]);
    expect(text(page.querySelector(".terminal-switch-wait-text"))).toBe("Switching to pi (openai/luna) after this turn — working");

    // Inline Switch now… requires explicit consequence confirmation before sending RPC.
    press(page, "Switch now…");
    expect(calls).toEqual([]);
    const confirm = page.querySelector(".terminal-switch-confirm");
    expect(text(confirm)).toMatch(/stops the current terminal mid-turn/i);
    expect(text(confirm)).toMatch(/comes back where rules apply/i);
    expect(text(confirm)).toMatch(/half-done work will need checking/i);

    // Cancel closes the confirmation without sending any RPC.
    press(page, "Cancel");
    expect(page.querySelector(".terminal-switch-confirm")).toBeNull();
    expect(calls).toEqual([]);

    // Confirming sends ONLY memberSwitchNow (no model/harness probe) and shows RPC refusal without hiding pending switch.
    press(page, "Switch now…");
    await act(async () => press(page, "Yes, switch now"));
    await settled();
    expect(calls).toEqual([{ call: "memberSwitchNow", name: "chief" }]);
    expect(changed).toBe(0);
    expect(text(page.querySelector(".terminal-switch-wait-text"))).toBe("Switching to pi (openai/luna) after this turn — working");
    expect(text(page.querySelector(".terminal-about [role='alert'][data-tone='bad']"))).toContain("chief: its terminal did not confirm its stop");

    // Next attempt returns SwitchStart outcomes cleanly and triggers onChanged.
    const outcomes = [
      {
        start: { kind: "handoverQueued" as const },
        tone: "pending",
        role: "note",
        expected: "Switched @chief to Pi · openai/luna; handover queued, starting terminal.",
      },
      {
        start: { kind: "spawned" as const },
        tone: "ok",
        role: "note",
        expected: "Switched @chief to Pi · openai/luna; new terminal started.",
      },
      {
        start: { kind: "notStarted" as const, why: "project is paused" },
        tone: "pending",
        role: "note",
        expected: "Switched @chief to Pi · openai/luna; terminal not started (project is paused).",
      },
      {
        start: { kind: "startFailed" as const, why: "pi is not installed" },
        tone: "bad",
        role: "alert",
        expected: "Switched @chief to Pi · openai/luna, but its terminal failed to start: pi is not installed",
      },
    ];
    for (const one of outcomes) {
      const beforeChanged = changed;
      switchNowResponse = {
        kind: "board",
        reply: {
          reply: "memberSwitched",
          member: { ...chief, harness: "pi", model: "openai/luna", modelName: "openai/luna", switchingTo: null },
          start: one.start,
        },
      };
      press(page, "Switch now…");
      await act(async () => press(page, "Yes, switch now"));
      await settled();
      expect(changed, one.start.kind).toBe(beforeChanged + 1);
      const note = page.querySelector(`.terminal-about .row-note[role='${one.role}']`);
      expect(note?.getAttribute("data-tone"), one.start.kind).toBe(one.tone);
      expect(text(note?.querySelector(".row-note-text")), one.start.kind).toBe(one.expected);
    }
  });

  it("surfaces SwitchStart outcomes from SwitchDialog inside TerminalCard without claiming ready early", async () => {
    let nextStart: { kind: "deferred" } | { kind: "handoverQueued" } | { kind: "spawned" } | { kind: "notStarted"; why: string } | { kind: "startFailed"; why: string } = { kind: "handoverQueued" };
    const host: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "paneAttach") {
          return {
            kind: "paneAttached",
            attach: 1,
            pane: { paneId: req.pane_id, cols: 100, rows: 30, seq: 0, alive: true, exitCode: null, rootStatus: null, subStatuses: [] },
            replay_base64: "",
            replay_end_seq: 0,
            truncated: false,
            replay_chunked: false,
          };
        }
        if (req.op === "board") {
          if (req.call.call === "harnesses") return { kind: "board", reply: { reply: "harnesses", harnesses: [PI] } };
          if (req.call.call === "models") return { kind: "board", reply: { reply: "models", harness: "pi", listing: { models: [fable, luna], readAt: 1, freshness: { state: "fresh" }, how: "" }, read: "r.1" } };
          if (req.call.call === "memberSwitch") {
            return {
              kind: "board",
              reply: {
                reply: "memberSwitched",
                member: {
                  ...chief,
                  harness: "pi",
                  model: "anthropic/fable",
                  modelName: "anthropic/fable",
                  ...(nextStart.kind === "deferred"
                    ? { switchingTo: "pi (anthropic/fable)", pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "working" } }
                    : {}),
                },
                start: nextStart,
              },
            };
          }
        }
        return { kind: "ok" };
      },
    };
    const onFable = { ...chief, harness: "pi", model: "anthropic/fable", modelName: "anthropic/fable", atRest: true };
    const page = live(<TerminalCard bridge={host} project="p" member={onFable} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
    await settled();

    const submitDialog = async () => {
      press(page, "Switch");
      await settled();
      await act(async () => page.querySelector("form")?.requestSubmit());
      await settled();
    };

    nextStart = { kind: "handoverQueued" };
    await submitDialog();
    expect(page.querySelector(".terminal-about .row-note")?.getAttribute("data-tone")).toBe("pending");
    expect(text(page.querySelector(".terminal-about .row-note-text"))).toBe("New session for @chief on Pi · anthropic/fable; handover queued, starting terminal.");

    nextStart = { kind: "spawned" };
    await submitDialog();
    expect(page.querySelector(".terminal-about .row-note")?.getAttribute("data-tone")).toBe("ok");
    expect(text(page.querySelector(".terminal-about .row-note-text"))).toBe("Started a new session for @chief on Pi · anthropic/fable.");

    nextStart = { kind: "notStarted", why: "member is stopped" };
    await submitDialog();
    expect(page.querySelector(".terminal-about .row-note")?.getAttribute("data-tone")).toBe("pending");
    expect(text(page.querySelector(".terminal-about .row-note-text"))).toBe("New session for @chief on Pi · anthropic/fable; terminal not started (member is stopped).");

    nextStart = { kind: "startFailed", why: "claude is not installed" };
    await submitDialog();
    expect(page.querySelector(".terminal-about .row-note[role='alert']")?.getAttribute("data-tone")).toBe("bad");
    expect(text(page.querySelector(".terminal-about .row-note-text"))).toBe("New session for @chief on Pi · anthropic/fable, but its terminal failed to start: claude is not installed");

    // Deferred clears the earlier switch note via onDeferred.
    nextStart = { kind: "deferred" };
    await submitDialog();
    expect(page.querySelector(".terminal-about .row-note")).toBeNull();
  });

  it("renders Off::Starting as neutral non-green Starting… with no Start button on TerminalCard and BoardPage", () => {
    const startingChief = member("chief", { role: "chief", tier: null, running: false, paneId: null, off: "starting", held: "terminal has not started yet" });
    const startingCounsel = member("counsel", { role: "counsel", tier: null, running: false, paneId: null, off: "starting", held: "terminal has not started yet" });
    const startingDesigner = member("d1", { role: "designer", tier: "standard", running: false, paneId: null, off: "starting", held: "terminal has not started yet" });
    const startingWorker = member("w1", { role: "worker", running: false, paneId: null, off: "starting", held: "terminal has not started yet" });

    for (const one of [startingChief, startingCounsel]) {
      const card = drawn(<TerminalCard bridge={bridge} project="p" member={one} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
      expect(card.querySelector(".lamp")?.getAttribute("data-state"), one.name).toBe("unknown");
      expect(text(card.querySelector(".terminal-status")), one.name).toBe("Starting…");
      expect(text(card.querySelector(".terminal-off-what")), one.name).toBe("Starting…");
      expect(text(card.querySelector(".terminal-off-why")), one.name).toBe("terminal has not started yet");
      expect(text(card.body), one.name).not.toMatch(/\bReady\b|Terminal closed/);
      expect([...card.querySelectorAll("button")].map(text), one.name).not.toContain("Start");
      expect([...card.querySelectorAll("button")].map(text), one.name).not.toContain("Stop");
    }

    const page = drawn(
      <BoardPage
        bridge={bridge}
        board={board([startingChief, startingCounsel, startingDesigner, startingWorker], [])}
        actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }}
      />,
    );
    for (const name of ["d1", "w1"]) {
      const row = page.querySelector(`tr[data-member='${name}']`);
      expect(row?.querySelector(".lamp")?.getAttribute("data-state"), name).toBe("unknown");
      expect(text(row?.querySelector(".row-status")), name).toBe("Starting…");
      expect([...(row?.querySelectorAll("button") ?? [])].map(text), name).not.toContain("Start");
    }
    expect(page.querySelector("tr[data-role='chief'] .lamp")?.getAttribute("data-state")).toBe("unknown");
  });
});
