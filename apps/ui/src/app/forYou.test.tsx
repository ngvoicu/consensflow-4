// @vitest-environment jsdom
// For you keeps a harness's own permission prompt apart from the board's approvals: the first is
// answered in the member's terminal, the second is what one team member wrote to another and
// waits for the person. Each has its own strip and its own button, and neither opens the other.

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
  ownHands: false,
  tier: "standard",
});

const board = (blocked: boolean, approvals: number): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false, approvals: approvals > 0 },
  members: [worker(blocked)],
  tasks: [],
  unreadForYou: 0,
  approvalsForYou: approvals,
  change: 1,
});

let root: Root | null = null;
const pressed: string[] = [];
const actions = { onShowTerminal: (name: string) => pressed.push(`terminal ${name}`), onInbox: () => pressed.push("inbox"), onApprovals: () => pressed.push("approvals") };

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

describe("For you: a harness's permission prompt and the board's approvals", () => {
  it("shows a harness's prompt as its terminal's strip, and no approval", () => {
    const page = drawn(board(true, 0));
    expect(strips(page)).toEqual(["terminal"]);
    expect(page.textContent).toContain("waits for you in its terminal: Allow writing hello.txt?");
    expect(page.textContent).not.toContain("approval");
    press(page, "Show terminal");
    expect(pressed).toEqual(["terminal w1"]);
  });

  it("shows a message waiting for approval as the approvals' strip, and no terminal", () => {
    const page = drawn(board(false, 1));
    expect(strips(page)).toEqual(["approval"]);
    expect(page.textContent).toContain("One message waits for your approval");
    expect(page.textContent).not.toContain("in its terminal");
    press(page, "Review");
    expect(pressed).toEqual(["approvals"]);
  });

  it("shows both apart when both wait, each opening only its own", () => {
    const page = drawn(board(true, 2));
    expect(strips(page)).toEqual(["terminal", "approval"]);
    expect(page.querySelector(".foryou-status")?.textContent).toBe("3 waiting");
    press(page, "Review");
    press(page, "Show terminal");
    expect(pressed).toEqual(["approvals", "terminal w1"]);
  });
});
