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
  tier: null,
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
};

const board = (paused: boolean, more: Partial<BoardView> = {}): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused },
  members: [chiefMember],
  tasks: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change: 1,
  ...more,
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
      if (request.call.call === "projectClose") {
        return { kind: "board", reply: { reply: "projectClosed", project: { ...board(true).project, closed: true }, ended: [], all_ended: true } };
      }
      return { kind: "ok" };
    },
  };
  return { calls, bridge };
}

let root: Root | null = null;
let changed = 0;
const actions = (): BoardActions => ({ shown: [], onShowTerminal: () => undefined, onHideTerminal: () => undefined, onOpenTask: () => undefined, onOpenStack: () => undefined, onInbox: () => undefined, onChanged: () => (changed += 1) });

function drawn(bridge: Bridge, paused: boolean, more: Partial<BoardView> = {}): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(<BoardPage bridge={bridge} board={board(paused, more)} actions={actions()} />));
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
    expect(paused.querySelector("section[aria-label='This thread is paused']")?.textContent).toContain("No terminals run while paused.");
    expect(paused.querySelector<HTMLButtonElement>(".paused button")?.textContent).toBe("Resume");
    expect(paused.querySelector<HTMLButtonElement>(".paused button")?.disabled).toBe(false);
    act(() => root?.unmount());
    const open = drawn(host([]).bridge, false);
    expect(open.querySelector(".paused")).toBeNull();
  });

  describe("on a host that keeps routines", () => {
    const project = board(true).project;
    const said = (page: HTMLElement) => ({
      name: page.querySelector(".paused")?.getAttribute("aria-label"),
      line: page.querySelector(".paused")?.textContent,
      buttons: [...page.querySelectorAll(".paused button")].map((one) => one.textContent),
    });

    it("says that routines still run while it is paused, and offers Close beside Resume", async () => {
      const { calls, bridge } = host([]);
      const page = drawn(bridge, true, { routinesAttention: 0 });
      expect(said(page)).toMatchObject({ name: "This thread is paused", buttons: ["Close", "Resume"] });
      expect(said(page).line).toContain("No terminals run while paused, except those a routine starts. Close stops routines too.");
      const close = page.querySelector<HTMLButtonElement>(".paused button")!;
      close.focus();
      await act(async () => close.click());
      expect(calls.map((call) => call.call)).toEqual(["projectClose"]);
      // The board shows it closed: Close is gone, and the keyboard is on the line that has Resume.
      act(() => root?.render(<BoardPage bridge={bridge} board={board(true, { routinesAttention: 0, project: { ...project, closed: true } })} actions={actions()} />));
      expect(said(page)).toMatchObject({ name: "This thread is closed", buttons: ["Resume"] });
      expect(page.querySelector(".paused")?.contains(document.activeElement)).toBe(true);
    });

    it("says that they wait while it is closed", () => {
      const page = drawn(host([]).bridge, true, { routinesAttention: 0, project: { ...project, closed: true } });
      expect(said(page)).toMatchObject({ name: "This thread is closed", buttons: ["Resume"] });
      expect(said(page).line).toContain("No terminals run while closed, and routines wait.");
    });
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

  it("hides individual Start buttons on taking-role rows while the project is paused", () => {
    const withTeam: BoardView = {
      ...board(true),
      members: [
        chiefMember,
        {
          name: "fe1",
          role: "frontend",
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
          held: "project is paused; resume with: cf4 project resume",
          stopped: false,
          startedOn: null,
          restartsAtRest: false,
          isConsensusCoordinator: false,
          inConsensus: false,
          switchingTo: null,
          atRest: false,
          note: null,
          terminals: [],
        },
        {
          name: "w1",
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
          stopped: true,
          startedOn: null,
          restartsAtRest: false,
          isConsensusCoordinator: false,
          inConsensus: false,
          switchingTo: null,
          atRest: false,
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
    expect(page.querySelector(".row-held")?.textContent).toBe("Resume this thread with cf4 project resume.");
  });
});
