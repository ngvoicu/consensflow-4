// @vitest-environment jsdom
// A resting member on the board (`TEAM-34`): its row says it is cooling down, why, and how long
// is left, and one press tries it again. The board is drawn for real and its clock moved.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { TerminalCard } from "./TerminalCard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const MIN = 60_000;

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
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
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  switchingTo: null,
  note: null,
  terminals: [],
  off: "ready",
  ...over,
});
const resting = (name: string, over: Partial<MemberView> = {}) =>
  member(name, { cooldownReason: "quota reached; resets in about 70 h 5 min", cooldownUntilMs: NOW + 14 * MIN + 20_000, ...over });
const board = (members: MemberView[], paused = false): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused },
  members,
  tasks: [],
  unreadForYou: 0,
  change: 1,
});

let calls: BoardCall[] = [];
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request) => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    return { kind: "board", reply: { reply: "memberStarted", member: member("w1"), failed: null } };
  },
};

let root: Root | null = null;
let changed = 0;
const actions = (): BoardActions => ({ shown: [], onShowTerminal: () => undefined, onHideTerminal: () => undefined, onOpenTask: () => undefined, onOpenStack: () => undefined, onInbox: () => undefined, onChanged: () => (changed += 1) });

function drawn(shown: BoardView): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(<BoardPage bridge={bridge} board={shown} actions={actions()} />));
  return page;
}
const row = (page: HTMLElement, name: string) => page.querySelector(`tr[data-member="${name}"]`)!;
const said = (page: HTMLElement, name: string, selector: string) => [...row(page, name).querySelectorAll(selector)].map((one) => one.textContent);
const tryAgain = (page: HTMLElement, name: string) =>
  [...row(page, name).querySelectorAll<HTMLButtonElement>(".row-tools .quiet-button")].find((button) => button.textContent === "Try again");

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now: NOW });
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls = [];
  changed = 0;
  document.body.replaceChildren();
  localStorage.clear();
  vi.useRealTimers();
});

describe("a resting member on the board", () => {
  it("is cooling down in amber, with why and how long, and one press tries it again", async () => {
    const page = drawn(board([resting("w1"), member("w2")]));
    expect(said(page, "w1", ".row-status")).toEqual(["Cooling down"]);
    expect(row(page, "w1").querySelector(".row-status")?.getAttribute("data-state")).toBe("cooldown");
    expect(row(page, "w1").querySelector(".lamp")?.getAttribute("data-state")).toBe("cooldown");
    expect(said(page, "w1", ".row-held")).toEqual(["quota reached, ~14m left"]);
    // A member that is not resting is as it was.
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w2", ".row-held")).toEqual([]);
    expect(tryAgain(page, "w2")).toBeUndefined();

    await act(async () => tryAgain(page, "w1")?.click());
    expect(calls).toEqual([{ call: "memberStart", name: "w1" }]);
    expect(changed).toBe(1);
    expect(row(page, "w1").querySelector(".row-refused")).toBeNull();
  });

  it("counts down on its own, and is Ready again with no note or button once the rest is over", () => {
    const page = drawn(board([resting("w1"), resting("w2", { cooldownUntilMs: NOW + 10_000 })]));
    // Right as a rest ends, not at the next half minute; then every half minute for the other.
    act(() => void vi.advanceTimersByTime(10_000));
    expect(said(page, "w2", ".row-status")).toEqual(["Ready"]);
    expect(said(page, "w1", ".row-held")).toEqual(["quota reached, ~14m left"]);
    act(() => void vi.advanceTimersByTime(30_000));
    expect(said(page, "w1", ".row-held")).toEqual(["quota reached, ~13m left"]);
    act(() => void vi.advanceTimersByTime(14 * MIN));
    expect(said(page, "w1", ".row-status")).toEqual(["Ready"]);
    expect(row(page, "w1").querySelector(".lamp")?.getAttribute("data-state")).toBe("ready");
    expect(said(page, "w1", ".row-held")).toEqual([]);
    expect(tryAgain(page, "w1")).toBeUndefined();
    // Nothing is left ticking once no cooldown has time left, nor when none ever had.
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps no clock for a team with no cooldown", () => {
    drawn(board([member("w1")]));
    expect(vi.getTimerCount()).toBe(0);
  });

  it("says why under an error or a stopped member too, where Start is the one button", () => {
    const page = drawn(
      board([
        resting("w1", { running: true, paneId: "p1", status: { state: "error", msg: "rate limit" } }),
        resting("w2", { stopped: true, off: "stopped" }),
      ]),
    );
    expect(said(page, "w1", ".row-status")).toEqual(["Error: rate limit"]);
    expect(said(page, "w1", ".row-held")).toEqual(["quota reached, ~14m left"]);
    expect(tryAgain(page, "w1")).toBeDefined();
    expect(said(page, "w2", ".row-held")).toEqual(["quota reached, ~14m left"]);
    expect(said(page, "w2", ".row-tools .quiet-button")).toEqual(["Start"]);
  });

  it("is Ready again on its terminal card as its rest ends, with no board news and nothing left ticking", () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    const idle = resting("w1", { cooldownUntilMs: NOW + 15_000 });
    act(() => root?.render(<TerminalCard bridge={bridge} project="p" member={idle} since={1} lit={false} onKeys={() => undefined} onChanged={() => undefined} />));
    const head = () => [page.querySelector(".terminal-status")?.textContent, page.querySelector(".terminal-head .lamp")?.getAttribute("data-state")];
    expect(head()).toEqual(["Cooling down", "cooldown"]);
    // One wake, at the end of its rest: it shows no countdown, so nothing redraws it before.
    expect(vi.getTimerCount()).toBe(1);
    act(() => void vi.advanceTimersByTime(14_999));
    expect(head()).toEqual(["Cooling down", "cooldown"]);
    act(() => void vi.advanceTimersByTime(1));
    expect(head()).toEqual(["Ready", "ready"]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not offer Try again while the project is paused", () => {
    const page = drawn(board([resting("w1", { off: "paused" })], true));
    expect(said(page, "w1", ".row-status")).toEqual(["Paused"]);
    expect(said(page, "w1", ".row-held")).toEqual(["quota reached, ~14m left"]);
    expect(tryAgain(page, "w1")).toBeUndefined();
  });
});
