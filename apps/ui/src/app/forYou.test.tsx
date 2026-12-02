// @vitest-environment jsdom
// For you shows a harness's own permission prompt as its terminal's strip, answered in the
// member's terminal; the board has no approval of its own (removed, the owner, 2026-12-02).

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import { ForYou } from "./Board";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const worker = (blocked: boolean): MemberView => ({
  name: "w1",
  role: "worker",
  harness: "claude",
  model: null, effort: null, modelName: null,
  args: [],
  paneId: "p1",
  running: true,
  status: blocked ? { state: "blocked", kind: "permission", msg: "Allow writing hello.txt?" } : { state: "working", kind: null, msg: null },
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null, restartsAtRest: false, switchingTo: null,
  note: null,
  ownHands: false, roles: [], backupOf: null,
  tier: "standard",
  terminals: [],
});

const board = (blocked: boolean): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members: [worker(blocked)],
  tasks: [],
  unreadForYou: 0,
  change: 1,
});

let root: Root | null = null;
const pressed: string[] = [];
const actions = { onShowTerminal: (name: string) => pressed.push(`terminal ${name}`), onInbox: () => pressed.push("inbox") };

function drawn(view: BoardView): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(<ForYou board={view} actions={actions} />));
  return page;
}

const strips = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>(".strip")].map((strip) => strip.dataset.kind);
const press = (page: HTMLElement, words: string) => {
  const button = [...page.querySelectorAll("button")].find((one) => one.textContent === words);
  if (!button) throw new Error(`no button ${words}`);
  act(() => button.click());
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  pressed.length = 0;
  document.body.replaceChildren();
});

describe("For you: a harness's permission prompt", () => {
  it("shows a harness's prompt as its terminal's strip, and no approval of the board's", () => {
    const page = drawn(board(true));
    expect(strips(page)).toEqual(["terminal"]);
    expect(page.textContent).toContain("waits for you in its terminal: Allow writing hello.txt?");
    expect(page.textContent).not.toContain("approval");
    press(page, "Show terminal");
    expect(pressed).toEqual(["terminal w1"]);
  });

  it("shows nothing when nothing waits", () => {
    const page = drawn(board(false));
    expect(strips(page)).toEqual([]);
  });
});
