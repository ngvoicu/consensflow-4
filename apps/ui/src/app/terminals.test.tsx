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
import { type BoardActions, BoardPage } from "./Board";
import { ChiefColumn } from "./ChiefColumn";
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
  it("renders Chief in ChiefColumn and each worker task terminal as directly interactive in TerminalsColumn", () => {
    const view = board([chief, w1, member("w2")], []);
    const page = drawn(
      <>
        <ChiefColumn bridge={bridge} project="p" chief={chief} since={1} lit={false} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onChanged={nothing} />
        <TerminalsColumn bridge={bridge} board={view} leads={[]} shown={["w1", "w2"]} workers={[w1, member("w2")]} open since={1} lit={null} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onHide={nothing} onChanged={nothing} />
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

  it("offers Switch, and no New session button of its own, on Chief and Lead cards", () => {
    const buttons = (one: MemberView) =>
      [...drawn(<TerminalCard bridge={bridge} project="p" member={one} since={1} lit={false} onKeys={nothing} onChanged={nothing} />).querySelectorAll("button")].map((b) => b.textContent);
    // A new session is started from Switch, by picking what the member runs on now.
    for (const standing of [chief, member("lead1", { role: "lead", tier: null })]) {
      expect(buttons(standing)).toContain("Switch");
      expect(buttons(standing)).not.toContain("New session");
    }
    // Workers have neither.
    expect(buttons(w1)).not.toContain("Switch");
    expect(buttons(w1)).not.toContain("New session");
  });

  it("dismisses MemberNote per paneId in sessionStorage without swallowing a new pane's note", () => {
    sessionStorage.clear();
    const withNote = member("lead1", { role: "lead", tier: null, paneId: "pane-a", running: true, note: "Started on a fresh conversation." });
    const page = live(<BoardPage bridge={bridge} board={board([chief, withNote], [])} actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }} />);
    expect(page.querySelector("tr[data-member='lead1'] .row-note")).not.toBeNull();
    press(page, "Dismiss note for @lead1");
    expect(page.querySelector("tr[data-member='lead1'] .row-note")).toBeNull();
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
    expect(page.querySelector("tr[data-member='lead1'] .row-note")).not.toBeNull();
    sessionStorage.clear();
  });
});

describe("a member's note shown in two places (R5)", () => {
  it("goes from the terminal card's head the moment it is dismissed on the board's row", () => {
    sessionStorage.clear();
    const withNote = member("lead1", { role: "lead", tier: null, paneId: "pane-a", running: true, status: { state: "idle" }, note: "Started on a fresh conversation." });
    const page = live(
      <>
        <BoardPage bridge={bridge} board={board([chief, withNote], [])} actions={{ shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing }} />
        <TerminalCard bridge={bridge} project="p" member={withNote} since={1} lit={false} onKeys={nothing} onChanged={nothing} />
      </>,
    );
    expect(page.querySelector("tr[data-member='lead1'] .row-note")).not.toBeNull();
    expect(page.querySelector(".terminal-card .row-note")).not.toBeNull();
    act(() => page.querySelector<HTMLButtonElement>("tr[data-member='lead1'] .note-dismiss")?.click());
    expect(page.querySelector("tr[data-member='lead1'] .row-note")).toBeNull();
    expect(page.querySelector(".terminal-card .row-note")).toBeNull();
    sessionStorage.clear();
  });
});

describe("a Chief or Counsel whose pane ended and is kept (R4)", () => {
  const counsel = member("counsel", { role: "counsel", tier: null });
  for (const [who, seat] of [["Chief", chief], ["Counsel", counsel]] as const) {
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
      expect(labels).toContain("Start");
      expect(labels).not.toContain("Stop");
      // The kept pane is still shown, not the off panel.
      expect(page.querySelector(".terminal-off")).toBeNull();
      await act(async () => press(page, "Start"));
      expect(calls).toContainEqual({ call: "memberStart", name: seat.name });

      act(() => root?.unmount());
      root = null;
      const running = { ...dead, running: true, status: { state: "idle" as const } };
      const again = live(<TerminalCard bridge={recording} project="p" member={running} since={1} lit={false} onKeys={nothing} onChanged={nothing} />);
      const now = [...again.querySelectorAll(".terminal-head .terminal-tools button")].map((one) => one.textContent);
      expect(now).toContain("Stop");
      expect(now).not.toContain("Start");
    });
  }
});

describe("notes in a terminal card's head (T-173)", () => {
  const PI: HarnessView = { id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true };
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
      if (!history) act(() => page.querySelector<HTMLInputElement>("[aria-label='Read earlier history: the switch of chief']")?.click());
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
      if (!history) act(() => page.querySelector<HTMLInputElement>("[aria-label='Read earlier history: the switch of chief']")?.click());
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

describe("zero unmount / exactly 1 paneAttach per pane across workspace changes (#17, #30)", () => {
  it("keeps 2 Counsels, Chief, and hidden running Leads mounted (1 attach / 0 detach each) across Show/Hide, Terminals open/close, collapses, hire/fire, and reconnect", async () => {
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
    let currentBoard: BoardView = board([chief, counsel1, counsel2, lead1, w1], [task(1, "working", "w1")]);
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

    // Initial mount: Counsel | Chief | Board visible; Terminals mounted in DOM with hidden=true so running Lead attaches once immediately!
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board"]);
    expect(page.querySelector<HTMLElement>(".workspace-col[data-column='terminals']")?.hidden).toBe(true);
    expect(attaches["pane-c1"]).toBe(1);
    expect(attaches["pane-c2"]).toBe(1);
    expect(attaches["pane-chief"]).toBe(1);
    expect(attaches["pane-lead1"]).toBe(1);
    expect(detaches["pane-lead1"] ?? 0).toBe(0);

    // 1. Reveal Lead (opens Terminals column), then reveal worker alongside it, then hide Lead, then hide worker (closes Terminals column).
    press(page, "Show @lead1's terminal");
    await flush();
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board", "terminals"]);
    expect(page.querySelector<HTMLElement>(".terminal-card[data-member='lead1']")?.hidden).toBe(false);
    expect(page.querySelector(".terminal-card[data-member='lead1'] .hands-switch")).toBeNull();

    press(page, "Show @w1's terminal");
    await flush();
    expect(attaches["pane-1"]).toBe(1);

    // Collapse & expand Terminals column while both are open.
    press(page, "Hide Terminals");
    await flush();
    press(page, "Show Terminals");
    await flush();

    // Hide Lead via its card Hide button (stays mounted, hidden=true).
    const leadHideBtn = page.querySelector<HTMLButtonElement>(".terminal-card[data-member='lead1'] button[aria-label=\"Hide @lead1's terminal\"]");
    expect(leadHideBtn).not.toBeNull();
    act(() => leadHideBtn?.click());
    await flush();
    expect(page.querySelector<HTMLElement>(".terminal-card[data-member='lead1']")?.hidden).toBe(true);

    // Hide worker -> closes Terminals column back to hidden=true without unmounting Lead.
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

    // Re-reveal Lead a second time -> opens 4th column again (still 1 attach / 0 detach!).
    press(page, "Show @lead1's terminal");
    await flush();
    expect(visibleCols(page)).toEqual(["counsel", "chief", "board", "terminals"]);

    // 3. Hire a second lead and fire it via live board updates: existing panes stay untouched!
    const lead2 = member("lead2", { role: "lead", tier: null, paneId: "pane-lead2", running: true, terminals: [terminal(null, "pane-lead2")] });
    currentBoard = { ...board([chief, counsel1, counsel2, lead1, lead2, w1], [task(1, "working", "w1")]), change: 2 };
    act(() => {
      for (const fn of eventListeners) fn({ event: "boardChanged", project: "p", change: 2, listed: false });
    });
    await flush();
    expect(attaches["pane-lead2"]).toBe(1);

    currentBoard = { ...board([chief, counsel1, counsel2, lead1, w1], [task(1, "working", "w1")]), change: 3 };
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
    for (const id of ["pane-c1", "pane-c2", "pane-chief", "pane-lead1"]) {
      expect(attaches[id]).toBe(1);
      expect(detaches[id] ?? 0).toBe(0);
    }
  });
});

describe("a brief drop of the host (R1)", () => {
  const hostInfo = (bootId: string) => ({ hostId: "h1", bootId, os: "macos", arch: "aarch64", hostname: "local", homeDir: "/Users/test", pathSep: "/", capabilities: [] as string[] });

  function linkThroughDrops() {
    const currentBoard = board([chief], []);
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
