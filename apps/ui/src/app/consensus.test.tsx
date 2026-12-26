// @vitest-environment jsdom
// The Counsel column with a Consensus Coordinator: its tabs, the terminals that stay mounted
// behind them, the active round's checklist, and every round's record.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { ConsensusParticipantView } from "../bindings/ConsensusParticipantView";
import type { ConsensusRoundSummary } from "../bindings/ConsensusRoundSummary";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { CounselColumn } from "./CounselColumn";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.matchMedia ??= () =>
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

const counsel = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "counsel",
  tier: null,
  availability: { state: "available" },
  harness: "claude",
  model: "opus",
  effort: null,
  modelName: null,
  args: [],
  paneId: `pane-${name}`,
  running: true,
  status: { state: "idle" },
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
  ...over,
});

/** c1 and c2 take part, c3 is private, and the Coordinator comes last, as one hired after them. */
const REGULAR = [counsel("c1", { inConsensus: true }), counsel("c2", { inConsensus: true }), counsel("c3")];
const GROUP = [...REGULAR, counsel("coordinator", { isConsensusCoordinator: true })];
const ALL = GROUP.map((one) => one.name);
/** Every Counsel a project may have, all taking part. */
const FIVE = ["c1", "c2", "c3", "c4", "c5"].map((name) => counsel(name, { inConsensus: true }));

const participant = (member: string, over: Partial<ConsensusParticipantView> = {}): ConsensusParticipantView => ({
  member,
  role: "targeted",
  status: "pending",
  liveState: "working",
  seenVersion: 1,
  ...over,
});

const round = (over: Partial<ConsensusRoundView> = {}): ConsensusRoundView => ({
  number: 2,
  title: "When reminders go out",
  question: "At **08:00 local**, or one hour for all?",
  context: "Households may span zones.",
  version: 2,
  state: "active",
  followupCount: 0,
  createdAtMs: 1,
  updatedAtMs: 1,
  participants: [participant("c1"), participant("c2")],
  entries: [],
  ...over,
});

const CLOSED = round({
  number: 1,
  title: "List sync",
  question: "Queue or CRDT?",
  context: "",
  version: 1,
  state: "closed",
  openedAtMs: 2,
  closedAtMs: 3,
  synthesis: "**Take the queue.** Agreement 2 of 2.",
  participants: [participant("c1", { status: "answered", liveState: "answered" }), participant("c2", { status: "answered", liveState: "answered" })],
  entries: [
    { member: "c1", kind: "position", version: 1, body: "1. A **queue**.", createdAtMs: 2 },
    { member: "c2", kind: "position", version: 1, body: "1. A queue too.", createdAtMs: 2 },
  ],
});

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
});

type Shown = { counsels?: MemberView[]; consensus?: ConsensusView | null | undefined; project?: string; canSearch?: boolean };
type Answer = HostResponse | ((call: BoardCall) => HostResponse | Promise<HostResponse>);

/** The column on a host that counts each terminal's attaches and detaches, and answers `answer` to a round's call. */
async function column(first: Shown = {}, answer: Answer = { kind: "ok" }) {
  const attaches: string[] = [];
  const detaches: string[] = [];
  const calls: BoardCall[] = [];
  const onChanged = vi.fn();
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op === "paneAttach") {
        attaches.push(req.pane_id);
        return {
          kind: "paneAttached",
          attach: 1,
          pane: { paneId: req.pane_id, cols: 80, rows: 24, seq: 1, alive: true, exitCode: null, rootStatus: null, subStatuses: [] },
          replay_base64: "",
          replay_end_seq: 1,
          truncated: false,
          replay_chunked: false,
        };
      }
      if (req.op === "paneDetach") detaches.push(req.pane_id);
      if (req.op === "board") {
        calls.push(req.call);
        return typeof answer === "function" ? answer(req.call) : answer;
      }
      return { kind: "ok" };
    },
  };
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  const show = async ({
    counsels = GROUP,
    consensus,
    project = "p",
    canSearch,
    reveal = null,
  }: Shown & {
    reveal?: { member: string; task: null; n: number } | null;
  }) => {
    await act(async () =>
      root?.render(
        <CounselColumn
          bridge={bridge}
          project={project}
          counsels={counsels}
          consensus={consensus}
          canSearchConsensus={canSearch}
          since={1}
          lit={null}
          collapsed={false}
          autoRailed={false}
          reveal={reveal}
          onToggle={() => undefined}
          onFocusColumn={() => undefined}
          onLit={() => undefined}
          onChanged={onChanged}
        />,
      ),
    );
  };
  await show(first);
  const card = (name: string) => page.querySelector<HTMLElement>(`.terminal-card[data-member="${name}"]`);
  /** The terminals drawn now: the others are there, and not displayed. */
  const drawn = () => [...page.querySelectorAll<HTMLElement>(".terminal-card")].filter((one) => one.style.display !== "none").map((one) => one.dataset.member);
  const tab = (name: string) => page.querySelector<HTMLButtonElement>(`.counsel-tab[data-member="${name}"]`)!;
  const button = (words: string) =>
    [...page.querySelectorAll("button")].find((one) => one.textContent?.trim() === words || one.getAttribute("aria-label") === words);
  const press = async (el: HTMLElement | null | undefined) => {
    if (!el) throw new Error("nothing to press");
    await act(async () => el.click());
  };
  const row = (name: string) => page.querySelector<HTMLElement>(`.consensus-participant[data-member="${name}"]`)!;
  const openRecord = () => press(page.querySelector<HTMLElement>(".consensus-toggle"));
  return { page, show, card, drawn, tab, button, press, row, openRecord, attaches, detaches, calls, onChanged };
}

describe("the Counsel column's tabs", () => {
  it("has one for each of two to five Counsels while none is the Coordinator, whatever the board says of rounds, and none for one", async () => {
    for (const count of [1, 2, 3, 4, 5]) {
      for (const consensus of [undefined, null, { rounds: [CLOSED, round({ participants: [participant("c2", { liveState: "blocked" })] })] }]) {
        const { page, drawn, tab } = await column({ counsels: FIVE.slice(0, count), consensus });
        const names = FIVE.slice(0, count).map((one) => one.name);
        expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(count > 1 ? names.map((name) => `@${name}`) : []);
        expect(page.querySelector(".consensus-panel, .counsel-tab-place, .counsel-tab-dot, [data-kind=\"consensus\"]")).toBeNull();
        expect(page.querySelectorAll(".terminal-card").length).toBe(count);
        expect(drawn()).toEqual(["c1"]);
        if (count > 1) {
          expect(page.querySelector('[role="tablist"]')?.getAttribute("aria-label")).toBe("Counsels");
          expect(names.map((name) => [tab(name).getAttribute("aria-selected"), tab(name).tabIndex])).toEqual(names.map((_, at) => (at === 0 ? ["true", 0] : ["false", -1])));
          // Each has a colour of its own.
          expect(new Set(names.map((name) => tab(name).style.getPropertyValue("--speaker"))).size).toBe(count);
        }
        act(() => root?.unmount());
        document.body.replaceChildren();
      }
    }
  });

  it("says without a Coordinator too that a hidden Counsel's terminal needs the person, and ties each tab to its terminal", async () => {
    const blocked = { status: { state: "blocked", kind: "permission", msg: "approve Read" } } as const;
    const { page, tab, press, card } = await column({ counsels: REGULAR.map((one) => (one.name === "c2" ? { ...one, ...blocked } : one)) });
    expect(tab("c2").title).toBe("@c2 needs you: Blocked: approve Read");
    expect(page.querySelectorAll(".counsel-tab-dot").length).toBe(1);
    await press(tab("c2"));
    expect(page.querySelector(".counsel-tab-dot")).toBeNull();
    for (const { name } of REGULAR) {
      expect(card(name)?.getAttribute("role")).toBe("tabpanel");
      expect(tab(name).getAttribute("aria-controls")).toBe(card(name)?.id);
      expect(card(name)?.getAttribute("aria-labelledby")).toBe(tab(name).id);
    }
  });

  it("keeps every terminal mounted and attached once as Counsels and a Coordinator join and leave", async () => {
    const [c1, c2] = REGULAR as [MemberView, MemberView];
    const { show, card, drawn, tab, press, attaches, detaches } = await column({ counsels: [c1] });
    const mounted = { c1: card("c1"), screen: card("c1")!.querySelector(".xterm") };
    expect(mounted.screen).not.toBeNull();
    // A second one's coming leaves the first in view, and its terminal as it is.
    await show({ counsels: [c1, c2] });
    expect(drawn()).toEqual(["c1"]);
    const second = card("c2");
    await press(tab("c2"));
    expect(drawn()).toEqual(["c2"]);
    await show({ counsels: [...GROUP.filter((one) => one.isConsensusCoordinator), c1, c2] });
    // The tab picked is kept beside the group's.
    expect(drawn()).toEqual(["c2"]);
    await press(tab("coordinator"));
    expect(drawn()).toEqual(["coordinator"]);
    // The group's tab goes with the Coordinator, and the picked one with its Counsel: the first is shown.
    await show({ counsels: [c1, c2] });
    expect(drawn()).toEqual(["c1"]);
    expect(card("c2")).toBe(second);
    await press(tab("c2"));
    await show({ counsels: [c1] });
    expect(drawn()).toEqual(["c1"]);
    expect(card("c1")).toBe(mounted.c1);
    expect(card("c1")!.querySelector(".xterm")).toBe(mounted.screen);
    expect(attaches).toEqual(["pane-c1", "pane-c2", "pane-coordinator"]);
    expect(detaches.sort()).toEqual(["pane-c2", "pane-coordinator"]);
  });

  it("opens the tab of a Counsel asked for, with the keyboard in its terminal, while none is the Coordinator", async () => {
    const { show, card, drawn, tab, press } = await column({ counsels: REGULAR });
    const nextFrame = () => act(async () => new Promise<void>((done) => requestAnimationFrame(() => done())));
    const reveal = { member: "c3", task: null, n: 1 };
    await show({ counsels: REGULAR, reveal });
    await nextFrame();
    expect(drawn()).toEqual(["c3"]);
    expect(card("c3")!.contains(document.activeElement)).toBe(true);
    await press(tab("c1"));
    await show({ counsels: REGULAR, reveal });
    await nextFrame();
    expect(drawn()).toEqual(["c1"]);
  });

  it("is Consensus first, then each Counsel, saying who takes part and who is private", async () => {
    for (const consensus of [undefined, null, { rounds: [] }]) {
      const { page, drawn } = await column({ consensus });
      expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(["Consensus", "@c1in group", "@c2in group", "@c3private"]);
      expect(drawn()).toEqual(["coordinator"]);
      expect(page.querySelector(".consensus-panel")?.textContent).toContain("No active round.");
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("keeps every terminal mounted and attached once, through tabs, reveals, and the Coordinator's coming and going", async () => {
    const { page, show, card, drawn, tab, press, attaches, detaches } = await column({ counsels: REGULAR });
    const before = REGULAR.map((one) => card(one.name));
    const screens = REGULAR.map((one) => card(one.name)!.querySelector(".xterm"));
    expect(screens.every(Boolean)).toBe(true);

    await show({});
    const coordinator = card("coordinator");
    for (const name of ["c1", "c3", "c2"]) {
      await press(tab(name));
      expect(drawn()).toEqual([name]);
      expect(tab(name).getAttribute("aria-selected")).toBe("true");
      expect(page.querySelector<HTMLElement>(".consensus-panel")!.hidden).toBe(true);
    }
    await press(tab("coordinator"));
    expect(drawn()).toEqual(["coordinator"]);

    const nextFrame = () => act(async () => new Promise<void>((done) => requestAnimationFrame(() => done())));
    await show({ reveal: { member: "c2", task: null, n: 1 } });
    await nextFrame();
    expect(drawn()).toEqual(["c2"]);
    expect(card("c2")!.contains(document.activeElement)).toBe(true);
    // The board drawn again with the same reveal does not take back a tab the person picked since.
    await press(tab("c1"));
    await show({ reveal: { member: "c2", task: null, n: 1 } });
    await nextFrame();
    expect(drawn()).toEqual(["c1"]);
    await show({ reveal: { member: "coordinator", task: null, n: 2 } });
    await nextFrame();
    expect(drawn()).toEqual(["coordinator"]);
    expect(card("coordinator")).toBe(coordinator);

    await show({ counsels: REGULAR });
    expect(drawn()).toEqual(["c1"]);
    expect(REGULAR.map((one) => card(one.name))).toEqual(before);
    expect(REGULAR.map((one) => card(one.name)!.querySelector(".xterm"))).toEqual(screens);
    expect([...attaches].sort()).toEqual(ALL.map((name) => `pane-${name}`).sort());
    // Only the Coordinator's own terminal goes, with the Coordinator.
    expect(detaches.filter((pane) => pane !== "pane-coordinator")).toEqual([]);
  });

  it("names each tab in full in its tip, with why it needs the person, and ties it to what it shows", async () => {
    const { page, tab, press, card } = await column({
      consensus: { rounds: [round({ participants: [participant("c1"), participant("c2", { liveState: "blocked", blockReason: "approve Read" })] })] },
    });
    expect([...page.querySelectorAll<HTMLElement>('[role="tab"]')].map((one) => one.title)).toEqual(["Consensus", "@c1", "@c2 needs you: Blocked: approve Read", "@c3"]);
    for (const name of ALL) {
      await press(tab(name));
      const panels = [...page.querySelectorAll<HTMLElement>('[role="tabpanel"]')];
      const shown = panels.filter((one) => !one.hidden && one.style.display !== "none");
      expect(shown.at(-1)).toBe(card(name));
      expect(tab(name).getAttribute("aria-controls")?.split(" ")).toEqual(shown.map((one) => one.id));
      expect(shown.every((one) => one.getAttribute("aria-labelledby") === tab(name).id)).toBe(true);
    }
    expect(new Set([...page.querySelectorAll("[id]")].map((one) => one.id)).size).toBe(page.querySelectorAll("[id]").length);
    expect(card("coordinator")?.querySelector('.terminal-chip[data-tone="counsel"]')?.getAttribute("title")).toMatch(/^Consensus Coordinator;/);
    expect(card("c1")?.querySelector('.terminal-chip[data-tone="counsel"]')?.getAttribute("title")).toMatch(/^Private advisor;/);
  });

  it.each([
    ["with", GROUP, ["coordinator", "c1", "c2", "c3"]],
    ["without", REGULAR, ["c1", "c2", "c3"]],
  ] as const)("moves between tabs by the arrow keys, Home and End, %s a Coordinator", async (_, counsels, order) => {
    const { page, drawn, tab } = await column({ counsels: [...counsels] });
    const key = (name: string) =>
      act(async () => page.querySelector('[role="tablist"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
    for (const [press, at] of [["ArrowRight", 1], ["End", -1], ["ArrowRight", 0], ["ArrowLeft", -1], ["Home", 0]] as const) {
      await key(press);
      const name = order.at(at)!;
      expect(drawn()).toEqual([name]);
      expect(document.activeElement).toBe(tab(name));
    }
  });

  it.each([
    ["blocked", "Blocked: approve Bash: git log", { liveState: "blocked", blockReason: "approve Bash: git log" }],
    ["unsent_draft", "Unsent draft in its terminal", { liveState: "unsent_draft" }],
    ["waiting_for_owner", "Waiting for your answer", { liveState: "waiting_for_owner", status: "waiting_for_owner" }],
  ] as const)("says on the hidden tab and in the checklist that a Counsel is %s, and opens its terminal from there", async (_, words, over) => {
    const { row, tab, drawn, press, card, attaches, detaches } = await column({
      consensus: { rounds: [round({ participants: [participant("c1", over), participant("c2")] })] },
    });
    expect(row("c1").dataset.attention).toBe("true");
    expect(row("c1").querySelector(".consensus-state")?.textContent).toBe(words);
    expect(row("c2").dataset.attention).toBeUndefined();
    expect(tab("c1").querySelector(".counsel-tab-dot")?.textContent).toBe(`needs you: ${words}`);
    expect(tab("c2").querySelector(".counsel-tab-dot")).toBeNull();

    const mounted = card("c1");
    await press(row("c1").querySelector<HTMLElement>("button.consensus-who"));
    expect(drawn()).toEqual(["c1"]);
    expect(card("c1")).toBe(mounted);
    expect(mounted!.contains(document.activeElement)).toBe(true);
    expect(attaches.length).toBe(4);
    expect(detaches).toEqual([]);
    // Looked at, it needs no dot: its terminal says it.
    expect(tab("c1").querySelector(".counsel-tab-dot")).toBeNull();
  });

  it("marks a hidden terminal blocked outside any round too: a private Counsel's, and the Coordinator's", async () => {
    const blocked = { status: { state: "blocked", kind: "permission", msg: "approve Read" } } as const;
    const { tab, press } = await column({ counsels: GROUP.map((one) => (one.name === "c3" || one.isConsensusCoordinator ? { ...one, ...blocked } : one)) });
    expect(tab("c3").querySelector(".counsel-tab-dot")?.textContent).toBe("needs you: Blocked: approve Read");
    expect(tab("coordinator").querySelector(".counsel-tab-dot")).toBeNull();
    await press(tab("c1"));
    expect(tab("coordinator").querySelector(".counsel-tab-dot")).not.toBeNull();
  });
});

describe("the active round's checklist", () => {
  it("says the round, its version, and each participant's state, with an answer to an earlier version marked stale", async () => {
    const { page, row } = await column({
      consensus: {
        rounds: [
          CLOSED,
          round({
            participants: [
              participant("c1", { status: "answered", liveState: "answered", answeredVersion: 1 }),
              participant("c2", { status: "skipped", liveState: "skipped", answeredVersion: 1 }),
              participant("c3", { role: "observer", status: "observer", liveState: "observer" }),
            ],
          }),
        ],
      },
    });
    expect(page.querySelector(".consensus-live-head")?.textContent).toContain("#2When reminders go outv21 of 2 answered · sealed");
    expect(["c1", "c2", "c3"].map((name) => row(name).querySelector(".consensus-state")?.textContent)).toEqual(["Answered", "Skipped", "Observer"]);
    expect(row("c1").querySelector(".consensus-stale")?.textContent).toBe("stale");
    expect(page.querySelectorAll(".consensus-live .consensus-stale").length).toBe(1);
    // Answered, skipped, and asked nothing: no reply is owed, so none is skipped.
    expect(page.querySelectorAll('[aria-label^="Skip "]').length).toBe(0);
  });

  it("hides stale in the checklist while a Counsel is working on the newer version", async () => {
    const { row } = await column({
      consensus: {
        rounds: [
          round({
            version: 2,
            openedAtMs: 3,
            participants: [
              participant("c1", { status: "answered", liveState: "answered", answeredVersion: 1 }),
              participant("c2", { status: "pending", liveState: "working", answeredVersion: 1 }),
            ],
          }),
        ],
      },
    });
    expect(row("c1").querySelector(".consensus-stale")?.textContent).toBe("stale");
    expect(row("c2").querySelector(".consensus-stale")).toBeNull();
  });

  it("offers Skip for every reply still owed, and sends the round and the member", async () => {
    const owed = ["working", "blocked", "unsent_draft", "idle"] as const;
    for (const liveState of owed) {
      const { button, press, calls, onChanged } = await column({ consensus: { rounds: [round({ participants: [participant("c1", { liveState })] })] } });
      await press(button("Skip @c1"));
      expect(calls).toEqual([{ call: "consensusSkip", round: 2, member: "c1" }]);
      expect(onChanged).toHaveBeenCalledTimes(1);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
    const { button, press, calls } = await column({
      consensus: { rounds: [round({ participants: [participant("c2", { status: "waiting_for_owner", liveState: "waiting_for_owner" })] })] },
    });
    await press(button("Skip @c2"));
    expect(calls).toEqual([{ call: "consensusSkip", round: 2, member: "c2" }]);
  });

  it("offers Summarize now until the round is opened, and says a refusal in place", async () => {
    const { button, press, calls, page, show } = await column({ consensus: { rounds: [round()] } }, { kind: "error", code: "refused", message: "no position yet" });
    await press(button("Summarize now"));
    expect(calls).toEqual([{ call: "consensusSummarizeNow", round: 2 }]);
    expect(page.querySelector(".consensus-panel")?.textContent).toContain("no position yet");
    await show({ consensus: { rounds: [round({ openedAtMs: 5 })] } });
    expect(button("Summarize now")).toBeUndefined();
    expect(page.querySelector(".consensus-progress")?.textContent).toContain("opened");
    // The refusal was of round 2: on the next one it is not shown.
    expect(page.querySelector(".consensus-panel")?.textContent).toContain("no position yet");
    await show({ consensus: { rounds: [round({ state: "closed" }), round({ number: 3 })] } });
    expect(page.querySelector(".consensus-panel")?.textContent).not.toContain("no position yet");
  });
});

describe("the rounds' record", () => {
  const NOTED = round({ number: 3, title: "Photo storage", question: "Device or cloud?", context: "", version: 1, state: "noted", participants: [] });
  const LIVE = round({
    entries: [
      { member: "c1", kind: "position", version: 1, body: "1. **08:00** local.", createdAtMs: 3 },
      { member: "c2", kind: "clarification", version: 2, body: "Whose zone?", createdAtMs: 4 },
    ],
  });

  it("is folded until asked for, stays as it was left, and shows the active round's exact question and context", async () => {
    const first = await column({ consensus: { rounds: [CLOSED, LIVE, NOTED] } });
    expect(first.page.querySelector(".consensus-record")).toBeNull();
    await first.openRecord();
    const record = first.page.querySelector<HTMLElement>(".consensus-record")!;
    expect(record.dataset.round).toBe("2");
    expect(record.querySelector('[data-part="question"]')?.textContent).toBe("At 08:00 local, or one hour for all?");
    expect(record.querySelector('[data-part="question"] strong')?.textContent).toBe("08:00 local");
    expect(record.querySelector('[data-part="context"]')?.textContent).toBe("Households may span zones.");
    act(() => root?.unmount());
    document.body.replaceChildren();

    const again = await column({ consensus: { rounds: [CLOSED, LIVE, NOTED] } });
    expect(again.page.querySelector(".consensus-record")).not.toBeNull();
    await again.openRecord();
    expect(again.page.querySelector(".consensus-record")).toBeNull();
  });

  it("draws each Counsel's text folded, as Markdown, in a colour of its own that its tab and row share", async () => {
    const { page, openRecord, row, tab } = await column({ consensus: { rounds: [LIVE] } });
    await openRecord();
    const entries = [...page.querySelectorAll<HTMLDetailsElement>(".consensus-entry")];
    expect(entries.map((one) => [one.dataset.member, one.dataset.kind, one.open, one.querySelector(".consensus-stale") !== null])).toEqual([
      ["c1", "position", false, true],
      ["c2", "clarification", false, false],
    ]);
    expect(entries[0]!.querySelector(".consensus-preview")?.getAttribute("aria-hidden")).toBe("true");
    expect(entries[0]!.querySelector(".thread-body strong")?.textContent).toBe("08:00");
    const colour = (el: HTMLElement) => el.style.getPropertyValue("--speaker");
    expect(colour(entries[0]!)).not.toBe(colour(entries[1]!));
    expect([colour(row("c1")), colour(tab("c1"))]).toEqual([colour(entries[0]!), colour(entries[0]!)]);
  });

  it("tells five Counsels apart by colour beside the Coordinator, on tab, row and entry, and never by a state's", async () => {
    const names = FIVE.map((one) => one.name);
    const asked = round({
      participants: names.map((name) => participant(name, { status: "answered", liveState: "answered", answeredVersion: 2 })),
      entries: names.map((member, at) => ({ member, kind: "position", version: 2, body: `Position of ${member}.`, createdAtMs: 3 + at })),
    });
    const { page, openRecord, row, tab, press, drawn } = await column({
      counsels: [...FIVE, counsel("coordinator", { isConsensusCoordinator: true })],
      consensus: { rounds: [asked] },
    });
    expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(["Consensus", ...names.map((name) => `@${name}in group`)]);
    expect(page.querySelector(".consensus-progress")?.textContent).toContain("5 of 5");
    await openRecord();
    const colour = (el: HTMLElement) => el.style.getPropertyValue("--speaker");
    const colours = names.map((name) => colour(tab(name)));
    expect(new Set(colours).size).toBe(5);
    // Amber needs the person, violet works, green answered, fuchsia is the group's, and grey has left the team.
    for (const taken of ["", "#fcd34d", "#a78bfa", "#6ee7b7", "#e879f9", "#d4d4d8"]) expect(colours).not.toContain(taken);
    expect(names.map((name) => colour(row(name)))).toEqual(colours);
    expect([...page.querySelectorAll<HTMLElement>(".consensus-entry")].map((one) => [one.dataset.member, colour(one)])).toEqual(names.map((name, at) => [name, colours[at]]));
    await press(tab("c5"));
    expect(drawn()).toEqual(["c5"]);
  });

  it("follows the active round again once it is pressed, and keeps an earlier round that was picked", async () => {
    const { page, openRecord, press, show } = await column({ consensus: { rounds: [CLOSED, LIVE] } });
    await openRecord();
    const pick = (at: number) => press(page.querySelectorAll<HTMLElement>(".consensus-picker > button")[at]);
    const shown = () => page.querySelector<HTMLElement>(".consensus-record")?.dataset.round;
    const next = { rounds: [CLOSED, { ...LIVE, state: "closed" as const }, { ...LIVE, number: 3 }] };
    await pick(1);
    await pick(0);
    await show({ consensus: next });
    expect(shown()).toBe("3");
    await pick(2);
    await show({ consensus: { rounds: [...next.rounds.slice(0, 2), { ...LIVE, number: 3, state: "closed" }, { ...LIVE, number: 4 }] } });
    expect(shown()).toBe("1");
  });

  it("goes from round to round by number and state, with a closed round's synthesis", async () => {
    const { page, openRecord, press } = await column({ consensus: { rounds: [CLOSED, round({ number: 2, state: "superseded" }), { ...LIVE, number: 3 }, { ...NOTED, number: 4 }] } });
    await openRecord();
    const picks = [...page.querySelectorAll<HTMLButtonElement>(".consensus-picker > button")];
    expect(picks.map((one) => one.textContent)).toEqual(["#3 active", "#4 noted", "#2 superseded", "#1 closed"]);
    expect(picks.map((one) => one.getAttribute("aria-current"))).toEqual(["true", null, null, null]);
    await press(picks[3]);
    expect(page.querySelector<HTMLElement>(".consensus-record")?.dataset.round).toBe("1");
    expect(page.querySelector(".consensus-synthesis strong")?.textContent).toBe("Take the queue.");
    expect(page.querySelector('.consensus-record [data-part="context"]')).toBeNull();
    // The active round's checklist stays over whichever round is read.
    expect(page.querySelector(".consensus-live .consensus-number")?.textContent).toBe("#3");
    await press(picks[1]);
    expect(page.querySelector(".consensus-record")?.textContent).toContain("Noted for later. Not asked yet.");
    // Over without a text on it, it no longer waits for one.
    await press(picks[2]);
    expect(page.querySelector(".consensus-empty")?.textContent).toBe("No replies were recorded.");
  });
});

describe("a project of many rounds", () => {
  const closed = (number: number, over: Partial<ConsensusRoundView> = {}): ConsensusRoundView => ({ ...CLOSED, number, title: `Topic ${number}`, ...over });
  /** Rounds `from` to `to`, the lowest number first, as the board brings them. */
  const run = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, at) => closed(from + at));
  const summary = (number: number, over: Partial<ConsensusRoundSummary> = {}): ConsensusRoundSummary => ({
    number,
    title: `Topic ${number}`,
    state: "closed",
    version: 1,
    targetedCount: 3,
    answeredCount: 2,
    hasSynthesis: true,
    createdAtMs: 1,
    updatedAtMs: 1,
    ...over,
  });
  /** `count` summaries from `top` down. */
  const down = (top: number, count: number) => Array.from({ length: count }, (_, at) => summary(top - at));
  const page = (rounds: ConsensusRoundSummary[], has_more = false, total_matches = rounds.length): HostResponse => ({
    kind: "board",
    reply: { reply: "consensusSearch", rounds, total_matches, has_more },
  });
  const whole = (round: ConsensusRoundView): HostResponse => ({ kind: "board", reply: { reply: "consensusRound", round, amended: false } });
  const refusal = (message: string): HostResponse => ({ kind: "error", code: "refused", message });
  /** An answer given when the test says so. */
  const later = () => {
    let give!: (answer: HostResponse) => void;
    const answer = new Promise<HostResponse>((resolve) => (give = resolve));
    return { answer, give: (one: HostResponse) => act(async () => give(one)) };
  };

  /** 1000 rounds, of which the board brought the last ten. */
  const MANY: ConsensusView = { rounds: [...run(991, 999), round({ number: 1000 })], totalRounds: 1000 };

  /** The column with its record open, and what the search is worked by. */
  async function opened(first: Shown = { consensus: MANY }, answer: Answer = page([])) {
    const host = await column(first, answer);
    await host.openRecord();
    const input = () => host.page.querySelector<HTMLInputElement>('input[type="search"]');
    const type = (words: string) =>
      act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input()!, words);
        input()!.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const key = (name: string, on: HTMLElement = input()!) =>
      act(async () => on.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
    return {
      ...host,
      input,
      type,
      key,
      search: async (words: string) => {
        await type(words);
        await key("Enter");
      },
      openSearch: () => host.press(host.button("Search older…") ?? host.button("Search")),
      found: () => [...host.page.querySelectorAll<HTMLElement>(".consensus-found [data-round]")].map((one) => Number(one.dataset.round)),
      row: (number: number) => host.page.querySelector<HTMLElement>(`.consensus-found [data-round="${number}"]`),
      pills: () => [...host.page.querySelectorAll<HTMLElement>(".consensus-picker > button")],
      record: () => host.page.querySelector<HTMLElement>(".consensus-record")?.dataset.round,
      panel: () => host.page.querySelector(".consensus-panel")?.textContent ?? "",
    };
  }

  it("counts them all, and picks among the last ten: the active one first, whatever its number, then the newest", async () => {
    const { page: drawn, pills } = await opened();
    expect(drawn.querySelector(".consensus-toggle")?.textContent).toContain("1000 rounds");
    expect(pills().map((one) => one.textContent)).toEqual(["#1000 active", ...[999, 998, 997, 996, 995, 994, 993, 992, 991].map((one) => `#${one} closed`)]);
    act(() => root?.unmount());
    document.body.replaceChildren();
    localStorage.clear();

    // A host from before the search brings every round, and no count.
    const old = await opened({ consensus: { rounds: [closed(1), round({ number: 2 }), ...run(3, 30)] }, canSearch: false });
    expect(old.page.querySelector(".consensus-toggle")?.textContent).toContain("30 rounds");
    expect(old.pills().map((one) => Number.parseInt(one.textContent!.slice(1), 10))).toEqual([2, 30, 29, 28, 27, 26, 25, 24, 23, 22]);
  });

  it("offers no search for one round, and asks nothing where the row has every round until words are typed", async () => {
    const { button, openSearch, show, calls, panel, search } = await opened({ consensus: { rounds: [closed(1)], totalRounds: 1 } });
    expect(button("Search") ?? button("Search older…")).toBeUndefined();
    await show({ consensus: { rounds: run(1, 3), totalRounds: 3 } });
    await openSearch();
    expect(calls).toEqual([]);
    expect(panel()).toContain("Every round is in the row above.");
    await search("queue");
    expect(calls).toEqual([{ call: "consensusSearch", query: "queue", limit: 20 }]);
  });

  it("browses the older rounds page by page without losing position when a new round opens", async () => {
    const { openSearch, show, calls, found, row, press, button, input } = await opened({ consensus: MANY }, (call) =>
      call.call === "consensusSearch" && call.before === undefined ? page(down(1000, 20), true, 1000) : page([summary(981), ...down(980, 3)], false, 1000),
    );
    await openSearch();
    expect(document.activeElement).toBe(input());
    expect(calls).toEqual([{ call: "consensusSearch", limit: 20 }]);
    expect(found()).toEqual(Array.from({ length: 10 }, (_, at) => 990 - at));
    expect(row(990)?.textContent).toBe("#990Topic 990closed2 of 3 answered · synthesis");
    await press(button("Load older"));
    expect(calls.at(-1)).toEqual({ call: "consensusSearch", before: 981, limit: 20 });
    expect(found()).toEqual(Array.from({ length: 13 }, (_, at) => 990 - at));
    expect(button("Load older")).toBeUndefined();
    // A new round opening does not discard pages already loaded or take focus off the row.
    row(978)?.focus();
    await show({ consensus: { rounds: [...run(992, 1000), round({ number: 1001 })], totalRounds: 1001 } });
    expect(calls.length).toBe(2);
    expect(document.activeElement).toBe(row(978));
  });

  it("hides the picker's rounds when browsing older ones, even where the active one is far older", async () => {
    const { openSearch, calls, found } = await opened({ consensus: { rounds: [round({ number: 5 }), ...run(12, 20)], totalRounds: 20 } }, page(down(20, 20)));
    await openSearch();
    expect(calls).toEqual([{ call: "consensusSearch", limit: 20 }]);
    expect(found()).toEqual([11, 10, 9, 8, 7, 6, 4, 3, 2, 1]);
  });

  it("searches once the typing rests, or at once on Enter, and says how many match", async () => {
    vi.useFakeTimers();
    try {
      const { openSearch, calls, type, search, panel, found } = await opened({ consensus: MANY }, (call) =>
        call.call === "consensusSearch" && call.query === "#42" ? page([summary(42), summary(942)]) : page([]),
      );
      await openSearch();
      calls.length = 0;
      await type("ti");
      await act(async () => vi.advanceTimersByTime(150));
      await type("time zone");
      await act(async () => vi.advanceTimersByTime(150));
      expect(calls).toEqual([]);
      await act(async () => vi.advanceTimersByTime(60));
      expect(calls).toEqual([{ call: "consensusSearch", query: "time zone", limit: 20 }]);
      expect(panel()).toContain("No round matches “time zone”.");
      await search("#42");
      expect(calls.at(-1)).toEqual({ call: "consensusSearch", query: "#42", limit: 20 });
      expect(found()).toEqual([42, 942]);
      expect(panel()).toContain("2 matches");
      await act(async () => vi.advanceTimersByTime(500));
      expect(calls.length).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("lists a round found by its number once, though a later page brings it again", async () => {
    const { openSearch, search, press, button, found, calls } = await opened({ consensus: MANY }, (call) =>
      call.call !== "consensusSearch" || call.query === undefined ? page([]) : call.before === undefined ? page([summary(42), summary(942), summary(842)], true, 5) : page([summary(420), summary(42)], false, 5),
    );
    await openSearch();
    await search("42");
    await press(button("Load older"));
    expect(calls.at(-1)).toEqual({ call: "consensusSearch", query: "42", before: 842, limit: 20 });
    expect(found()).toEqual([42, 942, 842, 420]);
  });

  it("takes only the last search's answer, whichever comes last", async () => {
    const slow = later();
    const { openSearch, search, found } = await opened({ consensus: MANY }, (call) =>
      call.call === "consensusSearch" && call.query === "slow" ? slow.answer : page([summary(7)]),
    );
    await openSearch();
    await search("slow");
    await search("fast");
    expect(found()).toEqual([7]);
    await slow.give(page([summary(8)]));
    expect(found()).toEqual([7]);
  });

  it("says why a search was refused, and asks it again on Enter; a refused page keeps those before it", async () => {
    let refuse = true;
    const { openSearch, search, key, panel, found, press, button } = await opened({ consensus: MANY }, (call) =>
      refuse ? refusal("the ledger is busy") : call.call === "consensusSearch" && call.before === undefined ? page(down(900, 20), true, 21) : page([summary(1)], false, 21),
    );
    await openSearch();
    await search("queue");
    expect(panel()).toContain("the ledger is busy");
    refuse = false;
    await key("Enter");
    expect(panel()).not.toContain("the ledger is busy");
    expect(found().length).toBe(20);
    refuse = true;
    await press(button("Load older"));
    expect(panel()).toContain("the ledger is busy");
    expect(found().length).toBe(20);
    refuse = false;
    await press(button("Load older"));
    expect(found().length).toBe(21);
  });

  it("reads an older round from the host, keeps it through the board's news, and goes back by the row", async () => {
    const { openSearch, row, press, calls, record, pills, input, show, panel } = await opened({ consensus: MANY }, (call) =>
      call.call === "consensusShow" ? whole(closed(42, { question: "Only the host had this." })) : page([summary(42)]),
    );
    await openSearch();
    row(42)!.focus();
    await press(row(42));
    expect(calls.at(-1)).toEqual({ call: "consensusShow", round: 42 });
    expect(record()).toBe("42");
    expect(panel()).toContain("Only the host had this.");
    // The drawer made room for it, and the keyboard is on its place in the row.
    expect(input()).toBeNull();
    // It is last in the row, which still starts with the active round and the newest.
    expect(pills().map((one) => Number.parseInt(one.textContent!.slice(1), 10))).toEqual([1000, 999, 998, 997, 996, 995, 994, 993, 992, 991, 42]);
    expect(document.activeElement?.textContent).toBe("#42 closed");
    expect(document.activeElement?.getAttribute("aria-current")).toBe("true");
    await show({ consensus: { rounds: [...run(992, 1000), round({ number: 1001 })], totalRounds: 1001 } });
    expect(record()).toBe("42");
    await press(pills().find((one) => one.textContent === "#1001 active"));
    expect(record()).toBe("1001");
    expect(pills().length).toBe(10);
  });

  it("shows a round the board brought without asking for it, and keeps it once newer ones took its place", async () => {
    const { openSearch, search, row, press, calls, record, show, pills } = await opened({ consensus: MANY }, page([summary(991)]));
    await openSearch();
    await search("#991");
    await press(row(991));
    expect(calls.some((one) => one.call === "consensusShow")).toBe(false);
    expect(record()).toBe("991");
    await show({ consensus: { rounds: [...run(992, 1000), round({ number: 1001 })], totalRounds: 1001 } });
    expect(record()).toBe("991");
    expect(pills().filter((one) => one.getAttribute("aria-current")).map((one) => one.textContent)).toEqual(["#991 closed"]);
  });

  /** Rounds 11 to 20 on the board, and the noted #3 read from the host: `is` sets what the host has of it since. */
  async function pickedNoted() {
    let third: HostResponse | Promise<HostResponse> = whole(round({ number: 3, state: "noted", participants: [] }));
    let fourth: HostResponse | Promise<HostResponse> = whole(closed(4));
    const host = await opened({ consensus: { rounds: run(11, 20), totalRounds: 20 } }, (call) =>
      call.call === "consensusShow" ? (call.round === 3 ? third : fourth) : page([summary(3, { state: "noted" }), summary(4)]),
    );
    await host.openSearch();
    await host.press(host.row(3));
    expect(host.panel()).toContain("Noted for later. Not asked yet.");
    host.calls.length = 0;
    return {
      ...host,
      is: (answer: HostResponse | Promise<HostResponse>) => (third = answer),
      fourthIs: (answer: Promise<HostResponse>) => (fourth = answer),
      news: () => host.show({ consensus: { rounds: run(11, 20), totalRounds: 20 } }),
    };
  }

  it("shows how a picked noted round came out, though it was started, closed and left the board's last ten", async () => {
    const { is, show, news, record, panel, calls, pills } = await pickedNoted();
    await show({ consensus: { rounds: [round({ number: 3 }), ...run(12, 20)], totalRounds: 20 } });
    expect(record()).toBe("3");
    expect(calls).toEqual([]);
    const slow = later();
    is(slow.answer);
    await news();
    expect(calls).toEqual([{ call: "consensusShow", round: 3 }]);
    // Until it is read, it is as the board last had it, never the noted copy again.
    expect(panel()).not.toContain("Noted for later.");
    await slow.give(whole(closed(3)));
    expect(record()).toBe("3");
    expect(pills().at(-1)?.textContent).toBe("#3 closed");
    expect(panel()).toContain("Take the queue.");
    expect(panel()).toContain("A queue too.");
    // Over, it is not read again.
    await news();
    expect(calls.length).toBe(1);
  });

  it("reads a picked noted round again on the board's news, and clears any failure once it is back on the board", async () => {
    const { is, show, news, panel, calls } = await pickedNoted();
    is(refusal("the host is busy"));
    await news();
    expect(panel()).toContain("Could not load #3: the host is busy");
    // If the round re-enters the board's last ten (e.g. becomes active), the stale error clears.
    await show({ consensus: { rounds: [round({ number: 3 }), ...run(12, 20)], totalRounds: 20 } });
    expect(panel()).not.toContain("Could not load #3");
    is(whole(closed(3)));
    await news();
    expect(panel()).not.toContain("Could not load #3");
    expect(panel()).toContain("Take the queue.");
    expect(calls.length).toBe(2);
  });

  it("leaves the round picked meanwhile in place when the one before it is read again", async () => {
    const { is, news, record, press, pills } = await pickedNoted();
    const slow = later();
    is(slow.answer);
    await news();
    await press(pills()[0]);
    expect(record()).toBe("20");
    await slow.give(whole(closed(3)));
    expect(record()).toBe("20");
  });

  it("goes on loading the older round asked for while the one shown is read again", async () => {
    const { fourthIs, news, record, press, openSearch, row, panel, calls } = await pickedNoted();
    const slow = later();
    fourthIs(slow.answer);
    await openSearch();
    await press(row(4));
    await news();
    expect(calls.at(-1)).toEqual({ call: "consensusShow", round: 3 });
    expect(record()).toBe("3");
    expect(panel()).toContain("Loading #4…");
    await slow.give(whole(closed(4)));
    expect(record()).toBe("4");
    expect(panel()).not.toContain("Loading #4…");
  });

  it("says that it loads, and why it could not, with the round read before still there", async () => {
    const slow = later();
    const { openSearch, row, press, record, panel, found } = await opened({ consensus: MANY }, (call) => (call.call === "consensusShow" ? slow.answer : page([summary(42)])));
    await openSearch();
    await press(row(42));
    expect(panel()).toContain("Loading #42…");
    await slow.give(refusal("no round 42"));
    expect(panel()).not.toContain("Loading #42…");
    expect(panel()).toContain("Could not load #42: no round 42");
    expect(record()).toBe("1000");
    expect(found()).toEqual([42]);
  });

  it("drops an older round that arrives after another was picked", async () => {
    const slow = later();
    const { openSearch, row, press, record, pills } = await opened({ consensus: MANY }, (call) =>
      call.call !== "consensusShow" ? page([summary(42), summary(41)]) : call.round === 42 ? slow.answer : whole(closed(41)),
    );
    await openSearch();
    await press(row(42));
    await press(row(41));
    expect(record()).toBe("41");
    await slow.give(whole(closed(42)));
    expect(record()).toBe("41");
    expect(pills().some((one) => one.textContent?.startsWith("#42"))).toBe(false);
  });

  it("keeps the keyboard in the drawer once Load older has brought the last page", async () => {
    const { openSearch, press, button, row, key, input, found } = await opened({ consensus: MANY }, (call) =>
      call.call === "consensusSearch" && call.before === undefined ? page(down(1000, 20), true) : page(down(980, 2)),
    );
    await openSearch();
    button("Load older")!.focus();
    await press(button("Load older"));
    expect(found().length).toBe(12);
    expect(document.activeElement).toBe(row(980));
    await key("Escape", document.activeElement as HTMLElement);
    expect(input()).toBeNull();
    expect(document.activeElement?.textContent).toBe("Search older…");
  });

  it("goes to the search field where the last page brought nothing new, and stays on Load older while there is more", async () => {
    const { openSearch, press, button, input } = await opened({ consensus: MANY }, (call) =>
      call.call !== "consensusSearch" || call.before === undefined ? page(down(1000, 20), true) : call.before === 981 ? page(down(980, 2), true) : page([]),
    );
    await openSearch();
    button("Load older")!.focus();
    await press(button("Load older"));
    expect(document.activeElement).toBe(button("Load older"));
    await press(button("Load older"));
    expect(document.activeElement).toBe(input());
  });

  it("closes on Escape and gives the keyboard back to its button, with nothing kept of the search", async () => {
    const { openSearch, search, key, input, page: drawn } = await opened();
    await openSearch();
    await search("queue");
    await key("Escape");
    expect(input()).toBeNull();
    expect(document.activeElement?.textContent).toBe("Search older…");
    expect(drawn.querySelector('.consensus-picker-row [aria-expanded="false"]')).toBe(document.activeElement);
    await openSearch();
    expect(input()?.value).toBe("");
  });

  it("keeps nothing of one project on another, nor an answer still on its way", async () => {
    const slow = later();
    const { openSearch, openRecord, row, press, record, show, input, pills } = await opened({ consensus: MANY }, (call) =>
      call.call !== "consensusShow" ? page([summary(42), summary(41)]) : call.round === 42 ? whole(closed(42)) : slow.answer,
    );
    await openSearch();
    await press(row(42));
    await openSearch();
    await press(row(41));
    await show({ project: "q", consensus: { rounds: run(1, 2), totalRounds: 2 } });
    await openRecord();
    expect(record()).toBe("2");
    expect(input()).toBeNull();
    await slow.give(whole(closed(41)));
    expect(record()).toBe("2");
    expect(pills().length).toBe(2);
  });

  it("looks through the rounds it has on a host that cannot search: by number, and by every word of a round's texts", async () => {
    const rounds = [
      closed(1, { title: "Photos" }),
      closed(2, { question: "Which ZONE counts?" }),
      closed(3, { context: "zone of the household" }),
      closed(4, { synthesis: "One zone each." }),
      closed(5, { entries: [{ member: "c1", kind: "position", version: 1, body: "The zone of 1 phone.", createdAtMs: 1 }] }),
      ...run(6, 40),
    ];
    const { openSearch, search, found, press, button, row, record, calls, panel } = await opened({ consensus: { rounds }, canSearch: false });
    await openSearch();
    expect(found()).toEqual(Array.from({ length: 10 }, (_, at) => 30 - at));
    await press(button("Load older"));
    expect(found().length).toBe(30);
    await search("zone");
    expect(found()).toEqual([5, 4, 3, 2]);
    await search("zone household");
    expect(found()).toEqual([3]);
    await search("#4");
    expect(found()).toEqual([4]);
    await search("nothing says this");
    expect(panel()).toContain("No round matches");
    await search("photos");
    await press(row(1));
    expect(record()).toBe("1");
    expect(calls).toEqual([]);
  });
});

describe("the app", () => {
  it.each([true, false])("gives the Counsel column the rounds of the board it shows, and has the host search them where it can (%s)", async (can) => {
    const searched: BoardCall[] = [];
    localStorage.setItem("cf4.layout.col.counsel", "shown");
    const project = { slug: "p", name: "p", dir: "/p", description: null, paused: false };
    const host = { hostId: "h", bootId: "b", os: "macos", arch: "aarch64", hostname: "box", homeDir: "/home/a", pathSep: "/", capabilities: can ? ["consensus-search"] : [] };
    const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1, host };
    const link: Link = {
      state: () => connected,
      onState: () => () => undefined,
      onEvent: () => () => undefined,
      async request(req) {
        if (req.op === "board" && req.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [project] } };
        if (req.op === "board" && req.call.call === "show") {
          const members = GROUP.map((one) => ({ ...one, paneId: null, running: false }));
          return {
            kind: "board",
            reply: { reply: "board", board: { project, change: 1, unreadForYou: 0, defaultTeamDiffering: [], members, tasks: [], consensus: { rounds: [CLOSED, round()] } } },
          };
        }
        if (req.op === "board" && req.call.call === "consensusSearch") searched.push(req.call);
        return { kind: "ok" };
      },
    };
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<App link={link} />));
    await act(async () => undefined);
    expect(page.querySelector(".counsel-col .consensus-live .consensus-title")?.textContent).toBe("When reminders go out");
    expect(page.querySelector(".counsel-col .consensus-toggle")?.textContent).toContain("2 rounds");

    const press = (el: HTMLElement | null) => act(async () => el!.click());
    await press(page.querySelector<HTMLElement>(".consensus-toggle"));
    await press(page.querySelector<HTMLElement>(".consensus-picker-row > .quiet-button"));
    const input = page.querySelector<HTMLInputElement>('input[type="search"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "sync");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
    expect(searched).toEqual(can ? [{ call: "consensusSearch", query: "sync", limit: 20 }] : []);
    expect(page.querySelectorAll(".consensus-found li").length).toBe(can ? 0 : 1);
  });
});
