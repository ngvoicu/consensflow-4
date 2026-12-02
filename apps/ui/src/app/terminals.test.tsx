// @vitest-environment jsdom
// A member that takes tasks has a terminal for each task it holds (TEAM-24): the dock shows a
// card for each, read only until the person switches it; a task's card, its drawer and its
// member's row each bring that task's terminal into view.

import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { cardAsked, cardsOf, Dock } from "./Dock";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };

const terminal = (task: string | null, over: Partial<TerminalView> = {}): TerminalView => ({
  task,
  paneId: `pane-${task ?? "own"}`,
  running: true,
  status: { state: "working", kind: null, msg: null },
  held: null,
  ...over,
});

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
  model: null, effort: null, modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, roles: [], backupOf: null,
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
  terminals: [],
  ...over,
});

/** w1 holds T-1 and T-2, each in a terminal of its own; T-2's waits for the person. */
const w1 = member("w1", {
  paneId: "pane-T-1",
  running: true,
  status: { state: "working", kind: null, msg: null },
  terminals: [terminal("T-1"), terminal("T-2", { status: { state: "blocked", kind: "permission", msg: "Allow writing b.txt?" } })],
});
const chief = member("chief", { role: "chief", harness: "claude", paneId: "pane-own", running: true, terminals: [terminal(null)] });

const task = (n: number, state: TaskState, assignee: string | null): TaskView => ({
  id: `T-${n}`, title: `task ${n}`, brief: `brief ${n}`, state, assignee, result: null, changedAtMs: 0, checked: null, routed: null,
});
const board = (members: MemberView[], tasks: TaskView[]): BoardView => ({ project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, members, tasks, unreadForYou: 0, change: 1 });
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
  const button = [...page.querySelectorAll("button")].find((one) => one.getAttribute("aria-label") === label || one.textContent === label || one.title === label);
  if (!button) throw new Error(`no button ${label}`);
  act(() => button.click());
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

describe("the dock, with a member that holds two tasks", () => {
  it("shows a card for each task's terminal, each with its own terminal, read only until switched", () => {
    const page = drawn(<Dock bridge={bridge} board={board([chief, w1, member("w2")], [])} since={1} shown={["w1", "w2"]} reveal={null} folded={false} onFold={nothing} onHide={nothing} onChanged={nothing} />);
    const cards = [...page.querySelectorAll(".terminal-card")];
    // The Chief's one terminal as it was; w1's two by their tasks; w2, with none, as it was.
    expect(cards.map((card) => text(card.querySelector(".terminal-name")))).toEqual(["Chief of Staff", "@w1 · T-1", "@w1 · T-2", "@w2"]);
    expect(cards.map((card) => card.getAttribute("data-task"))).toEqual([null, "T-1", "T-2", null]);
    for (const card of cards.slice(1, 3)) {
      expect(card.getAttribute("data-member")).toBe("w1");
      expect(card.querySelectorAll(".terminal-host")).toHaveLength(1);
      const typing = card.querySelector(".typing-switch");
      expect([text(typing), typing?.getAttribute("aria-checked")]).toEqual(["Read only", "false"]);
      expect(card.querySelector(".terminal-head .icon-button")?.getAttribute("aria-label")).toBe("Hide @w1's terminals");
    }
    // Each says what its own terminal does.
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
});

describe("a task's terminal, from the board", () => {
  const shown: Array<[string, string | null | undefined]> = [];
  const actions: BoardActions = {
    shown: [],
    onShowTerminal: (name, task) => shown.push([name, task]),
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
    // A task whose holder has no terminal of it has none.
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
    expect(text(strip?.querySelector(".strip-title"))).toBe("@w1 · T-2 waits for you in its terminal: Allow writing b.txt?");
    act(() => (strip?.querySelector("button") as HTMLButtonElement).click());
    expect(shown).toEqual([["w1", "T-2"]]);
  });

  it("is shown from its task's drawer; a task with no terminal of its own offers none", () => {
    const view = board([chief, w1, member("w2")], [task(2, "working", "w1"), task(3, "queued", "w2")]);
    const asked: Array<[string, string]> = [];
    const page = live(<TaskDrawer bridge={bridge} board={view} task={view.tasks[0] as TaskView} onShowTerminal={(name, one) => asked.push([name, one])} onClose={nothing} onChanged={nothing} />);
    press(page, "Show terminal");
    expect(asked).toEqual([["w1", "T-2"]]);
    act(() => root?.unmount());
    const none = live(<TaskDrawer bridge={bridge} board={view} task={view.tasks[1] as TaskView} onShowTerminal={nothing} onClose={nothing} onChanged={nothing} />);
    expect([...none.querySelectorAll("button")].map((one) => one.textContent)).not.toContain("Show terminal");
  });
});
