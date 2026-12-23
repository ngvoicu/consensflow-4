// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { PEEK_DWELL_MS as DWELL } from "./useRailPeek";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
const projects = ["one", "two"].map((slug) => ({ slug, name: slug, dir: `/${slug}`, description: null, paused: false }));
const link: Link = {
  state: () => connected,
  onState: () => () => undefined,
  onEvent: () => () => undefined,
  async request(req) {
    if (req.op === "board" && req.call.call === "projectList") {
      return { kind: "board", reply: { reply: "projects", projects } };
    }
    if (req.op === "board" && req.call.call === "show") {
      const project = projects.find((one) => one.slug === req.project)!;
      const board = { project, change: 1, unreadForYou: 0, defaultTeamDiffering: [], tasks: [], members: [] };
      return { kind: "board", reply: { reply: "board", board } };
    }
    return { kind: "ok" };
  },
};

const key = "cf4.layout.projects";
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const list = () => find(".sidebar .projects");
const rail = () => find(".sidebar .col-rail-label");
const arrow = () => find(".sidebar .fold-icon");
const second = () => find('.project[data-slug="two"] .project-select');

function move(from: Element | null, to: Element | null, pointerType = "mouse") {
  act(() => {
    from?.dispatchEvent(new PointerEvent("pointerout", { bubbles: true, pointerType, relatedTarget: to }));
    to?.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType, relatedTarget: from }));
    to?.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerType }));
  });
}

const stay = (ms: number) => act(() => void vi.advanceTimersByTime(ms));
/** The pointer comes to rest on `to` and stays until the list floats. */
function hover(from: Element | null, to: Element) {
  move(from, to);
  stay(DWELL);
}

function escape() {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  act(() => { document.activeElement?.dispatchEvent(event); });
  return event;
}

let root: Root;
beforeEach(async () => {
  localStorage.setItem(key, "hidden");
  root = createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root.render(<App link={link} />));
  // Only the wait on the rail is run by hand: the app's other clocks are left alone.
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
});
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("the folded Projects rail", () => {
  it("floats the list once the pointer has stayed on the rail, and not before", () => {
    move(null, rail());
    expect(list().hidden).toBe(true);
    stay(DWELL - 50);
    expect(list().hidden).toBe(true);
    // Moving along the rail neither opens it early nor starts the wait again.
    move(rail(), arrow());
    expect(list().hidden).toBe(true);
    stay(50);
    expect(list().hidden).toBe(false);
  });

  it("opens nothing for a pointer that crosses the window's edge and goes, or one dragged over the rail", () => {
    move(find(".main"), rail());
    stay(DWELL / 2);
    move(rail(), find(".main"));
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
    // Out of the window by its edge: nothing is under the pointer any more.
    move(find(".main"), rail());
    stay(DWELL / 2);
    move(rail(), null);
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
    act(() => {
      rail().dispatchEvent(new PointerEvent("pointermove", { bubbles: true, pointerType: "mouse", buttons: 1 }));
    });
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
  });

  it("expands at a press that comes before the wait is over, with no peek left waiting", () => {
    move(null, rail());
    stay(DWELL / 2);
    act(() => rail().click());
    expect(localStorage.getItem(key)).toBe("shown");
    // Folded again from the keyboard with the pointer away: nothing opens that was waited for before.
    move(arrow(), find(".main"));
    act(() => arrow().click());
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
  });

  it("keeps the fold and workspace intact from the rail into the list and back out", () => {
    const writes = vi.spyOn(Storage.prototype, "setItem");
    const columns = find(".main").style.gridTemplateColumns;
    expect(list().hidden).toBe(true);
    hover(null, rail());
    expect(list().hidden).toBe(false);
    move(rail(), second());
    expect(list().hidden).toBe(false);
    expect(find(".shell").dataset.projects).toBe("hidden");
    expect(find(".main").style.gridTemplateColumns).toBe(columns);
    move(second(), find(".main"));
    expect(list().hidden).toBe(true);
    expect(writes).not.toHaveBeenCalled();
  });

  it("switches projects and dismisses the preview without waiting for pointer leave", async () => {
    hover(null, rail());
    move(rail(), second());
    await act(async () => second().click());
    expect(find(".session-id h1").textContent).toBe("two");
    expect(list().hidden).toBe(true);
    expect(localStorage.getItem(key)).toBe("hidden");
  });

  it("can re-enter the rail directly from a project hidden by Escape in WebKit", () => {
    hover(null, rail());
    move(rail(), second());
    act(() => second().focus());
    escape();
    expect(list().hidden).toBe(true);
    expect(document.activeElement).toBe(arrow());
    hover(second(), rail());
    expect(list().hidden).toBe(false);
  });

  it("keeps the preview dismissed after Escape until the pointer leaves the rail", () => {
    hover(null, rail());
    escape();
    hover(rail(), arrow());
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
    move(arrow(), find(".main"));
    hover(find(".main"), rail());
    expect(list().hidden).toBe(false);
  });

  it("holds the list for the context menu and closes both when dismissed outside", () => {
    hover(null, rail());
    move(rail(), second());
    act(() => { second().dispatchEvent(new MouseEvent("contextmenu", { bubbles: true })); });
    move(second(), find(".project-menu"));
    expect(list().hidden).toBe(false);
    escape();
    expect(document.querySelector(".project-menu")).toBeNull();
    expect(list().hidden).toBe(true);
    expect(document.activeElement).toBe(arrow());
  });

  it("lets a menu handle Escape first, then dismisses only the preview", () => {
    hover(null, rail());
    act(() => { second().dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true })); });
    expect(find(".project-menu").getAttribute("aria-label")).toBe("two");
    escape();
    expect(document.activeElement).toBe(second());
    expect(list().hidden).toBe(false);
    const workspace = find(".board");
    const received = vi.fn();
    workspace.addEventListener("keydown", received);
    act(() => workspace.focus());
    expect(escape().defaultPrevented).toBe(true);
    expect(received).not.toHaveBeenCalled();
    expect(list().hidden).toBe(true);
    expect(document.activeElement).toBe(workspace);
    escape();
    expect(received).toHaveBeenCalledOnce();
  });

  it("leaves Escape to an open dialog", async () => {
    hover(null, rail());
    await act(async () => find(".command-bar .primary-button").click());
    expect(find("dialog").hasAttribute("open")).toBe(true);
    expect(escape().defaultPrevented).toBe(false);
    expect(list().hidden).toBe(false);
  });

  it("pins with the arrow and ignores pointerover caused by folding under a stationary pointer", () => {
    hover(null, arrow());
    expect(list().hidden).toBe(false);
    expect(arrow().getAttribute("aria-label")).toBe("Show Projects");
    act(() => arrow().click());
    expect(localStorage.getItem(key)).toBe("shown");
    move(arrow(), find(".main"));
    expect(list().hidden).toBe(false);
    move(find(".main"), arrow());
    act(() => arrow().click());
    expect(list().hidden).toBe(true);
    expect(localStorage.getItem(key)).toBe("hidden");
    act(() => { rail().dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" })); });
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
    // Nor does a hand still on the mouse open what it has just folded.
    hover(arrow(), rail());
    expect(list().hidden).toBe(true);
    move(rail(), find(".main"));
    hover(find(".main"), rail());
    expect(list().hidden).toBe(false);
  });

  it("keeps a touch on the rail a direct expansion without a hover preview", () => {
    move(null, rail(), "touch");
    stay(DWELL * 5);
    expect(list().hidden).toBe(true);
    act(() => rail().click());
    expect(localStorage.getItem(key)).toBe("shown");
    expect(list().hidden).toBe(false);
  });
});
