// @vitest-environment jsdom
// A paused project on the board: it says so, and one Resume brings its members back. The
// board is drawn for real here and its button pressed, against a host that answers as the
// real one does.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { NotStarted } from "../bindings/NotStarted";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const chiefMember = {
  name: "chief",
  role: "chief" as const,
  ownHands: false,
  tier: null,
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
};

const board = (paused: boolean, withChief = true): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused },
  members: withChief ? [chiefMember] : [],
  tasks: [],
  unreadForYou: 0,
  change: 1,
});

/** A host that resumes its project, and says which members it did not start. */
function host(notStarted: NotStarted[], refuses: string | null = null) {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      calls.push(request.call);
      if (request.call.call === "projectResume") {
        if (refuses) {
          return { kind: "error", code: "refused", message: refuses };
        }
        return { kind: "board", reply: { reply: "projectResumed", project: board(false).project, started: ["chief"], not_started: notStarted } };
      }
      return { kind: "ok" };
    },
  };
  return { calls, bridge };
}

let root: Root | null = null;
let changed = 0;
const actions = (): BoardActions => ({ shown: [], onShowTerminal: () => undefined, onHideTerminal: () => undefined, onOpenTask: () => undefined, onOpenStack: () => undefined, onInbox: () => undefined, onChanged: () => (changed += 1) });

function drawn(bridge: Bridge, paused: boolean, withChief = true): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(<BoardPage bridge={bridge} board={board(paused, withChief)} actions={actions()} />));
  return page;
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  changed = 0;
  document.body.replaceChildren();
});

describe("a paused project on the board", () => {
  it("says that it is paused and offers Resume; a project that is not paused has neither", () => {
    const paused = drawn(host([]).bridge, true);
    expect(paused.querySelector("section[aria-label=Paused]")?.textContent).toContain("No terminals run while paused.");
    expect(paused.querySelector<HTMLButtonElement>(".paused button")?.textContent).toBe("Resume");
    expect(paused.querySelector<HTMLButtonElement>(".paused button")?.disabled).toBe(false);
    act(() => root?.unmount());
    const open = drawn(host([]).bridge, false);
    expect(open.querySelector(".paused")).toBeNull();
  });

  it("disables Resume on a legacy paused project with no Chief", () => {
    const legacy = drawn(host([]).bridge, true, false);
    expect(legacy.querySelector("section[aria-label=Paused]")?.textContent).toContain("no Chief yet");
    expect(legacy.querySelector<HTMLButtonElement>(".paused button")?.disabled).toBe(true);
  });

  it("resumes with one press, and the board is read again", async () => {
    const { calls, bridge } = host([]);
    const page = drawn(bridge, true);
    await act(async () => page.querySelector<HTMLButtonElement>(".paused button")?.click());
    expect(calls.map((call) => call.call)).toEqual(["projectResume"]);
    expect(changed).toBe(1);
    expect(page.querySelector(".problem")).toBeNull();
  });

  it("says which member was not started, and why", async () => {
    const { bridge } = host([{ member: "w2", why: "its copy's folder is not a folder" }]);
    const page = drawn(bridge, true);
    await act(async () => page.querySelector<HTMLButtonElement>(".paused button")?.click());
    expect(page.querySelector(".paused")?.textContent).toContain("Not started: @w2 (its copy's folder is not a folder)");
  });

  it("says what the host said when it refuses", async () => {
    const { bridge } = host([], "p is not paused");
    const page = drawn(bridge, true);
    await act(async () => page.querySelector<HTMLButtonElement>(".paused button")?.click());
    expect(page.querySelector(".paused")?.textContent).toContain("p is not paused");
  });

  it("hides individual Start buttons on Lead and Worker rows while the project is paused", () => {
    const withTeam: BoardView = {
      ...board(true),
      members: [
        {
          name: "lead1",
          role: "lead",
          ownHands: false,
          tier: null,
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
          held: "the project is paused; resume it with: cf4 project resume",
          stopped: false,
          startedOn: null,
          restartsAtRest: false,
          switchingTo: null,
          note: null,
          terminals: [],
        },
        {
          name: "w1",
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
          stopped: true,
          startedOn: null,
          restartsAtRest: false,
          switchingTo: null,
          note: null,
          terminals: [],
        },
      ],
    };
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    act(() => root?.render(<BoardPage bridge={host([]).bridge} board={withTeam} actions={actions()} />));
    const startButtons = [...page.querySelectorAll(".row-tools button")].filter((b) => b.textContent === "Start");
    expect(startButtons).toEqual([]);
  });
});
