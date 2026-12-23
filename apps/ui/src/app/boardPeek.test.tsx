// @vitest-environment jsdom
// The folded Board peeked at from its rail (`T-1071`): the Board floats beside the rail for a
// pointer that stays, and the fold, the columns and what is kept of them are left as they are.
// jsdom draws nothing: where it floats and what it covers is read from what the page is told
// (`data-peek`, `--peek-width`), and its place is worked out in `layout.test.ts`.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { BOARD_LEAST, PEEK_WIDTH } from "./layout";
import { PEEK_DWELL_MS as DWELL } from "./useRailPeek";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};

const member = (name: string, role: MemberView["role"]): MemberView => ({
  name, role, harness: "codex", model: "small", effort: null, modelName: null, args: [], paneId: null, running: false, status: null,
  unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null,
  availability: { state: "available" as const }, terminals: [], tier: role === "worker" ? "standard" : null, off: "ready",
});
const task = (n: number, state: TaskView["state"]): TaskView => ({
  id: `T-${n}`, title: `task ${n}`, brief: "", state, assignee: "w1", result: null, changedAtMs: 0, routed: null,
});
/** A Chief and a worker; a task under way and one finished; a Counsel's draft waiting to be approved. */
const view: BoardView = {
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  change: 1,
  unreadForYou: 0,
  defaultTeamDiffering: [],
  members: [member("chief", "chief"), member("w1", "worker")],
  tasks: [task(1, "working"), task(2, "finished")],
  pendingApprovals: [
    { id: "m-1", from: "counsel", fromRole: "counsel", to: "chief", taskId: null, kind: "note", body: "Look at auth.rs.", replyTo: null, createdAtMs: 0, revision: 0 },
  ],
};
const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
const linkOf = (shown: BoardView): Link => ({
  state: () => connected,
  onState: () => () => undefined,
  onEvent: () => () => undefined,
  async request(req) {
    if (req.op === "board" && req.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [shown.project] } };
    if (req.op === "board" && req.call.call === "show") return { kind: "board", reply: { reply: "board", board: shown } };
    return { kind: "ok" };
  },
});

const kept = (column: string) => localStorage.getItem(`cf4.layout.col.${column}`);
const find = <T extends HTMLElement = HTMLElement>(selector: string) => document.querySelector<T>(selector)!;
const col = () => find(".board-col");
const rail = () => find(".board-col .col-rail-label");
const arrow = () => find(".board-col .fold-icon");
const floating = () => find(".board-col .col-body");
const card = () => find(".board-col .card");
const elsewhere = () => find(".chief-col");
const columns = () => find(".main").style.gridTemplateColumns;
const peek = () => col().dataset.peek;
const button = (name: string) => [...document.querySelectorAll("button")].find((one) => (one.getAttribute("aria-label") ?? one.textContent) === name)!;

function move(from: Element | null, to: Element | null, init: PointerEventInit = {}) {
  const pointer = { bubbles: true, pointerType: "mouse", ...init };
  act(() => {
    from?.dispatchEvent(new PointerEvent("pointerout", { ...pointer, relatedTarget: to }));
    to?.dispatchEvent(new PointerEvent("pointerover", { ...pointer, relatedTarget: from }));
    to?.dispatchEvent(new PointerEvent("pointermove", pointer));
  });
}
const stay = (ms: number) => act(() => void vi.advanceTimersByTime(ms));
/** The pointer comes to the rail from the Chief's column and stays until the Board floats. */
function hover() {
  move(elsewhere(), rail());
  stay(DWELL);
}
function escape() {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  act(() => void document.activeElement?.dispatchEvent(event));
  return event;
}

let root: Root;
/** The app on one project, with these columns folded as this browser kept them. */
async function app(folded: string[] = ["board"], shown: BoardView = view) {
  for (const column of folded) localStorage.setItem(`cf4.layout.col.${column}`, "hidden");
  root = createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root.render(<App link={linkOf(shown)} />));
  await act(async () => {});
  // Only the wait on the rail is run by hand: the app's other clocks are left alone.
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
}
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
  localStorage.clear();
});

describe("the folded Board's rail", () => {
  it("floats the Board once the pointer has stayed on the rail, and not before", async () => {
    await app();
    expect(col().dataset.collapsed).toBe("true");
    move(elsewhere(), rail());
    expect(peek()).toBeUndefined();
    stay(DWELL - 50);
    expect(peek()).toBeUndefined();
    // Moving along the rail neither opens it early nor starts the wait again.
    move(rail(), arrow());
    expect(peek()).toBeUndefined();
    stay(50);
    expect(peek()).toBe("left");
  });

  it("opens nothing for a pointer that crosses the rail, or one dragged over it", async () => {
    await app();
    move(elsewhere(), rail());
    stay(DWELL / 2);
    move(rail(), elsewhere());
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    move(elsewhere(), rail(), { buttons: 1 });
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
  });

  it("goes from the rail into the Board and out with the fold, the columns and what is kept left as they are", async () => {
    await app();
    const writes = vi.spyOn(Storage.prototype, "setItem");
    const before = columns();
    hover();
    expect(peek()).toBe("left");
    move(rail(), card());
    stay(DWELL);
    expect(peek()).toBe("left");
    expect(col().dataset.collapsed).toBe("true");
    expect(columns()).toBe(before);
    move(card(), elsewhere());
    expect(peek()).toBeUndefined();
    expect(col().style.getPropertyValue("--peek-width")).toBe("");
    expect(columns()).toBe(before);
    expect(writes).not.toHaveBeenCalled();
    expect(kept("board")).toBe("hidden");
  });

  it("floats over the Chief to its left, and over Terminals when all to its left is folded", async () => {
    await app(["chief", "board"]);
    // With both folded the Board is the one left open: a terminal shown gives it a column to fold beside.
    await act(async () => button("Show @w1's terminal").click());
    expect(find('[data-column="terminals"]').dataset.collapsed).toBeUndefined();
    expect(col().dataset.collapsed).toBe("true");
    const before = columns();
    move(find('[data-column="terminals"]'), rail());
    stay(DWELL);
    expect(peek()).toBe("right");
    expect(columns()).toBe(before);
    move(rail(), find('[data-column="terminals"]'));
    expect(peek()).toBeUndefined();

    // The Chief opened: the Board lies between two open columns, and floats where its arrow points.
    await act(async () => find(".chief-col .col-rail-label").click());
    hover();
    expect(peek()).toBe("left");
    const width = Number.parseInt(col().style.getPropertyValue("--peek-width"), 10);
    expect(width).toBeGreaterThanOrEqual(BOARD_LEAST);
    expect(width).toBeLessThanOrEqual(PEEK_WIDTH);
  });

  it("ends at Escape, and waits for the pointer to leave the rail before it opens again", async () => {
    await app();
    hover();
    expect(escape().defaultPrevented).toBe(true);
    expect(peek()).toBeUndefined();
    move(rail(), arrow());
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    move(arrow(), elsewhere());
    hover();
    expect(peek()).toBe("left");
  });

  it("hands the keyboard to the rail's arrow at Escape, and opens again from the Board it hid under the pointer", async () => {
    await app();
    hover();
    move(rail(), card());
    act(() => card().focus());
    escape();
    expect(peek()).toBeUndefined();
    expect(document.activeElement).toBe(arrow());
    // WebKit says no leave for what was hidden under a pointer at rest: the next move is onto the rail.
    move(card(), rail());
    stay(DWELL);
    expect(peek()).toBe("left");
  });

  it("leaves Escape to an open dialog, and to the task drawer drawn over it while that has the keyboard", async () => {
    await app();
    hover();
    await act(async () => find(".command-bar .primary-button").click());
    expect(find("dialog").hasAttribute("open")).toBe(true);
    expect(escape().defaultPrevented).toBe(false);
    expect(peek()).toBe("left");
    await act(async () => button("Cancel").click());

    // A task opened from the Board takes the keyboard to its drawer; the rail is peeked at again under it.
    move(rail(), card());
    await act(async () => card().click());
    const drawer = find(".drawer");
    expect(document.activeElement).toBe(drawer);
    move(card(), elsewhere());
    hover();
    expect(peek()).toBe("left");
    expect(escape().defaultPrevented).toBe(false);
    expect(document.querySelector(".drawer")).toBeNull();
    expect(peek()).toBe("left");
    expect(escape().defaultPrevented).toBe(true);
    expect(peek()).toBeUndefined();
  });

  it("stays folded under a pointer at rest on the arrow that folded it, until the pointer has left", async () => {
    await app();
    act(() => arrow().click());
    expect(col().dataset.collapsed).toBeUndefined();
    move(elsewhere(), arrow());
    act(() => arrow().click());
    expect(col().dataset.collapsed).toBe("true");
    // Folding brings the rail under the pointer: the browser says over, and the pointer has not moved.
    act(() => void rail().dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" })));
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    // Nor does a hand still on the mouse open what it has just folded.
    move(arrow(), rail());
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    move(rail(), elsewhere());
    hover();
    expect(peek()).toBe("left");
  });

  it("opens for the pointer's first arrival on a rail folded from the keyboard", async () => {
    await app();
    act(() => arrow().click());
    move(arrow(), elsewhere());
    act(() => arrow().click());
    act(() => void rail().dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" })));
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    hover();
    expect(peek()).toBe("left");
  });

  it("is not opened by a touch: a touch on the rail expands the Board", async () => {
    await app();
    move(elsewhere(), rail(), { pointerType: "touch" });
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
    act(() => rail().click());
    expect(col().dataset.collapsed).toBeUndefined();
    expect(kept("board")).toBe("shown");
  });

  it("stays while words are typed in it with the pointer gone, and goes when the keyboard leaves them", async () => {
    await app();
    hover();
    await act(async () => button("Edit").click());
    const edit = find<HTMLTextAreaElement>(".approval-edit");
    move(rail(), edit);
    act(() => edit.focus());
    move(edit, elsewhere());
    stay(DWELL * 5);
    expect(peek()).toBe("left");
    expect(document.activeElement).toBe(edit);
    act(() => edit.blur());
    expect(peek()).toBeUndefined();
    // Nothing typed is lost with it: the Board stays as it was, out of sight.
    expect(find(".approval-edit")).toBe(edit);
  });

  it("goes with the pointer when only a button in it has the keyboard", async () => {
    await app();
    hover();
    move(rail(), card());
    act(() => card().focus());
    move(card(), elsewhere());
    expect(peek()).toBeUndefined();
  });

  it("stays behind a dialog asked for from it, and goes once that is closed and the pointer is elsewhere", async () => {
    await app();
    hover();
    const trash = button("Delete finished tasks");
    move(rail(), trash);
    await act(async () => trash.click());
    const dialog = find("dialog");
    expect(dialog.hasAttribute("open")).toBe(true);
    // The dialog is drawn inside the Board: the pointer on it has not left. Over the window's bar it has.
    move(trash, dialog);
    move(dialog, find(".command-bar"));
    expect(peek()).toBe("left");
    // Closed, it is gone from under the pointer, and no leave is said for it: the next move is seen elsewhere.
    await act(async () => button("Cancel").click());
    expect(document.querySelector("dialog")).toBeNull();
    move(null, elsewhere());
    expect(peek()).toBeUndefined();
  });

  it("is pinned open by a press on the rail's name or its arrow", async () => {
    await app();
    hover();
    act(() => rail().click());
    expect(peek()).toBeUndefined();
    expect(col().dataset.collapsed).toBeUndefined();
    expect(kept("board")).toBe("shown");
    // Folded again from the arrow and peeked at, then pinned from the arrow.
    act(() => arrow().click());
    move(arrow(), elsewhere());
    hover();
    expect(peek()).toBe("left");
    move(rail(), arrow());
    act(() => arrow().click());
    expect(peek()).toBeUndefined();
    expect(col().dataset.collapsed).toBeUndefined();
    expect(kept("board")).toBe("shown");
  });

  it("is expanded by a press that comes before the wait is over, with no peek left waiting", async () => {
    await app();
    move(elsewhere(), rail());
    stay(DWELL / 2);
    act(() => rail().click());
    expect(col().dataset.collapsed).toBeUndefined();
    // Folded from the keyboard with the pointer away: nothing opens that was waited for before.
    move(rail(), elsewhere());
    act(() => arrow().click());
    stay(DWELL * 5);
    expect(peek()).toBeUndefined();
  });

  it("hides the blocked filter from the collapsed rail head and still expands and pins the Board when members are blocked", async () => {
    const blockedBoard: BoardView = {
      ...view,
      members: [
        member("chief", "chief"),
        {
          ...member("w1", "worker"),
          availability: { state: "blocked", kind: "usage", key: { incident: 2, version: 1 }, sinceMs: 1, actions: ["tryAgain"] },
        },
      ],
    };
    await app(["board"], blockedBoard);
    expect(col().dataset.collapsed).toBe("true");
    expect(col().querySelector(".col-head .blocked-filter")).toBeNull();
    expect(arrow().getAttribute("aria-label")).toBe("Show Board");
    expect(rail().textContent?.replace(/\s+/g, " ").trim()).toContain("Board · Blocked 1");

    // Hover-peek while blocked, then click the rail label to pin open.
    hover();
    expect(peek()).toBe("left");
    expect(col().querySelector(".col-head .blocked-filter")).toBeNull();
    act(() => rail().click());
    expect(peek()).toBeUndefined();
    expect(col().dataset.collapsed).toBeUndefined();
    expect(kept("board")).toBe("shown");
    expect(col().querySelector(".col-head .blocked-filter")?.textContent?.trim()).toBe("Blocked 1");

    // Fold again, hover-peek, and pin open from the Show Board fold button.
    act(() => arrow().click());
    expect(col().dataset.collapsed).toBe("true");
    expect(col().querySelector(".col-head .blocked-filter")).toBeNull();
    move(arrow(), elsewhere());
    hover();
    expect(peek()).toBe("left");
    move(rail(), arrow());
    act(() => arrow().click());
    expect(peek()).toBeUndefined();
    expect(col().dataset.collapsed).toBeUndefined();
    expect(kept("board")).toBe("shown");
    expect(col().querySelector(".col-head .blocked-filter")?.textContent?.trim()).toBe("Blocked 1");
  });

  it("gives way to the drawer of a task opened from it, and stays folded", async () => {
    await app();
    hover();
    move(rail(), card());
    await act(async () => card().click());
    expect(find(".drawer").getAttribute("aria-label")).toBe("Task T-1");
    expect(peek()).toBeUndefined();
    expect(col().dataset.collapsed).toBe("true");
    expect(kept("board")).toBe("hidden");
  });
});

describe("the Board railed for a narrow window", () => {
  it("is peeked at with the keyboard in it, and the columns stay as they are", async () => {
    // Too narrow for the Chief and the Board side by side: the one the keyboard is not in is railed.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ width: 600, height: 600 } as DOMRect);
    await app([]);
    act(() => find(".chief-col .fold-icon").focus());
    expect(col().dataset.autorailed).toBe("true");
    const before = columns();
    hover();
    expect(peek()).toBe("left");
    move(rail(), floating());
    act(() => floating().focus());
    expect(peek()).toBe("left");
    expect(columns()).toBe(before);
    // Escape hands the keyboard to the rail's arrow as the peek ends: still no column is chosen.
    escape();
    expect(peek()).toBeUndefined();
    expect(document.activeElement).toBe(arrow());
    expect(columns()).toBe(before);
    expect(col().dataset.autorailed).toBe("true");
    expect(kept("board")).toBeNull();
    // The rail's own name, reached by the keyboard, chooses the Board as before.
    act(() => rail().focus());
    expect(col().dataset.collapsed).toBeUndefined();
  });
});
