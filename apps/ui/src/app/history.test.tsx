// @vitest-environment jsdom
// A Chief's or a lead's history, read from its card (CAND-04): what you and it said in each of
// its conversations, kept by the board, with what was written on the board; a page at a time,
// the newest first, or what of it holds some words. A member that takes tasks has none.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { Dock } from "./Dock";
import { HistoryDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "pi",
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
  ownHands: false,
  roles: [],
  backupOf: null,
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
  terminals: [],
  ...over,
});
const chief = member("chief", { role: "chief", running: true, paneId: "pane-chief" });
const lead = member("lead1", { role: "lead", running: true, paneId: "pane-lead1" });
const worker = member("w1");
const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, change: 1 });

/** A host whose lead1 has two pages of history, and one page of what holds "quill". */
function host() {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      calls.push(request.call);
      if (request.call.call === "history") {
        const { page, find } = request.call;
        if (find) {
          return { kind: "board", reply: { reply: "history", text: `What lead1's history says of "${find}", page 1 of 1.\n\nThe person: call it quill.\n`, page: 1, pages: 1 } };
        }
        if ((page ?? 1) > 2) {
          return { kind: "error", code: "refused", message: "lead1's history has 2 pages" };
        }
        const which = page === 2 ? "older" : "the most recent";
        return { kind: "board", reply: { reply: "history", text: `The history of lead1, page ${page ?? 1} of 2: ${which}.\n\nlead1: page ${page ?? 1} words\n`, page: page ?? 1, pages: 2 } };
      }
      return { kind: "error", code: "refused", message: "not here" };
    },
  };
  return { bridge, calls };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const page = async (draw: () => React.ReactNode) => {
  const at = document.createElement("div");
  document.body.append(at);
  root = createRoot(at);
  await act(async () => root?.render(draw()));
  return at;
};
const button = (at: ParentNode, words: string) => {
  const found = [...at.querySelectorAll("button")].find((one) => one.textContent === words || one.getAttribute("aria-label") === words);
  if (!found) throw new Error(`no button ${words}`);
  return found;
};
const shown = (at: HTMLElement) => at.querySelector(".history-text")?.textContent ?? "";
const histories = (calls: BoardCall[]) => calls.filter((call) => call.call === "history");

describe("a coordinator's history, from its card", () => {
  it("is on the Chief's card and each lead's, and on no card of a member that takes tasks", () => {
    const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };
    const drawn = new DOMParser().parseFromString(
      renderToStaticMarkup(<Dock bridge={bridge} board={board([chief, lead, worker])} since={1} shown={["w1"]} reveal={null} folded={false} onFold={() => undefined} onHide={() => undefined} onChanged={() => undefined} />),
      "text/html",
    );
    const has = (name: string) => [...(drawn.querySelector(`.terminal-card[data-member='${name}']`)?.querySelectorAll("button") ?? [])].some((one) => one.textContent === "History");
    expect([has("chief"), has("lead1"), has("w1")]).toEqual([true, true, false]);
  });

  it("reads the newest page first, goes to the older and back, and finds words", async () => {
    const { bridge, calls } = host();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={lead} onClose={() => undefined} />);
    expect(at.querySelector("#history-title")?.textContent).toBe("History of lead1");
    expect(histories(calls)).toEqual([{ call: "history", of: "lead1", page: 1, find: null, tools: false }]);
    expect(shown(at)).toContain("page 1 of 2: the most recent");
    expect(button(at, "Newer").disabled).toBe(true);
    await act(async () => button(at, "Older").click());
    expect(histories(calls).at(-1)).toEqual({ call: "history", of: "lead1", page: 2, find: null, tools: false });
    expect(shown(at)).toContain("lead1: page 2 words");
    expect(button(at, "Older").disabled).toBe(true);
    await act(async () => button(at, "Newer").click());
    expect(shown(at)).toContain("page 1 of 2");
    const words = at.querySelector<HTMLInputElement>("[aria-label='Find in lead1\\'s history']");
    if (!words) throw new Error("no find field");
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(words, "quill");
      words.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => at.querySelector<HTMLFormElement>("form.history-find")?.requestSubmit());
    expect(histories(calls).at(-1)).toEqual({ call: "history", of: "lead1", page: 1, find: "quill", tools: false });
    expect(shown(at)).toContain("The person: call it quill.");
  });

  it("tells its tool calls when you ask for them, from the newest page", async () => {
    const { bridge, calls } = host();
    const at = await page(() => <HistoryDialog bridge={bridge} project="p" member={lead} onClose={() => undefined} />);
    await act(async () => button(at, "Older").click());
    const tools = at.querySelector<HTMLInputElement>("input[type=checkbox][aria-label='Tool calls too']");
    if (!tools) throw new Error("no tool calls box");
    expect(tools.checked).toBe(false);
    await act(async () => tools.click());
    expect(histories(calls).at(-1)).toEqual({ call: "history", of: "lead1", page: 1, find: null, tools: true });
    expect(tools.checked).toBe(true);
    await act(async () => tools.click());
    expect(histories(calls).at(-1)).toEqual({ call: "history", of: "lead1", page: 1, find: null, tools: false });
  });

  it("says why when the board does not tell it", async () => {
    const refusing: Bridge = { onEvent: () => () => undefined, request: async () => ({ kind: "error", code: "refused", message: "no home folder is known to this host" }) };
    const at = await page(() => <HistoryDialog bridge={refusing} project="p" member={chief} onClose={() => undefined} />);
    expect(at.querySelector("#history-title")?.textContent).toBe("History of the Chief");
    expect(at.querySelector("[role=alert]")?.textContent).toBe("no home folder is known to this host");
  });
});
