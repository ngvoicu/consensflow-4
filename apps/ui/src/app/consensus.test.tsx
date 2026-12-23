// @vitest-environment jsdom
// The Counsel column with a Consensus Coordinator: its tabs, the terminals that stay mounted
// behind them, the active round's checklist, and every round's record.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { ConsensusParticipantView } from "../bindings/ConsensusParticipantView";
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

/** The column on a host that counts each terminal's attaches and detaches, and answers `answer` to a round's call. */
async function column(first: { counsels?: MemberView[]; consensus?: ConsensusView | null | undefined } = {}, answer: HostResponse = { kind: "ok" }) {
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
        return answer;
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
    reveal = null,
  }: {
    counsels?: MemberView[];
    consensus?: ConsensusView | null | undefined;
    reveal?: { member: string; task: null; n: number } | null;
  }) => {
    await act(async () =>
      root?.render(
        <CounselColumn
          bridge={bridge}
          project="p"
          counsels={counsels}
          consensus={consensus}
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
  it("draws the plain stack while no Counsel is the Coordinator, whatever the board says of rounds", async () => {
    for (const consensus of [undefined, null, { rounds: [CLOSED] }]) {
      const { page, drawn } = await column({ counsels: REGULAR, consensus });
      expect(page.querySelector('[role="tablist"], .consensus-panel')).toBeNull();
      expect(drawn()).toEqual(["c1", "c2", "c3"]);
      expect(page.querySelectorAll(".counsel-divider").length).toBe(2);
      expect(page.querySelector<HTMLElement>(".counsel-stack")!.style.gridTemplateRows).not.toBe("");
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("is Consensus first, then each Counsel, saying who takes part and who is private", async () => {
    for (const consensus of [undefined, null, { rounds: [] }]) {
      const { page, drawn } = await column({ consensus });
      expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(["Consensus", "@c1in group", "@c2in group", "@c3private"]);
      expect(drawn()).toEqual(["coordinator"]);
      expect(page.querySelector(".consensus-panel")?.textContent).toContain("No active round.");
      expect(page.querySelector(".counsel-divider")).toBeNull();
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
    expect(drawn()).toEqual(["c1", "c2", "c3"]);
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

  it("moves between tabs by the arrow keys, Home and End", async () => {
    const { page, drawn } = await column();
    const key = (name: string) =>
      act(async () => page.querySelector('[role="tablist"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
    await key("ArrowRight");
    expect(drawn()).toEqual(["c1"]);
    expect(document.activeElement?.textContent).toBe("@c1in group");
    await key("End");
    expect(drawn()).toEqual(["c3"]);
    await key("ArrowRight");
    expect(drawn()).toEqual(["coordinator"]);
    await key("ArrowLeft");
    expect(drawn()).toEqual(["c3"]);
    await key("Home");
    expect(drawn()).toEqual(["coordinator"]);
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
              participant("c2", { status: "skipped", liveState: "skipped" }),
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

  it("follows the active round again once it is pressed, and keeps an earlier round that was picked", async () => {
    const { page, openRecord, press, show } = await column({ consensus: { rounds: [CLOSED, LIVE] } });
    await openRecord();
    const pick = (at: number) => press(page.querySelectorAll<HTMLElement>(".consensus-picker > button")[at]);
    const shown = () => page.querySelector<HTMLElement>(".consensus-record")?.dataset.round;
    const next = { rounds: [CLOSED, { ...LIVE, state: "closed" as const }, { ...LIVE, number: 3 }] };
    await pick(0);
    await pick(1);
    await show({ consensus: next });
    expect(shown()).toBe("3");
    await pick(0);
    await show({ consensus: { rounds: [...next.rounds.slice(0, 2), { ...LIVE, number: 3, state: "closed" }, { ...LIVE, number: 4 }] } });
    expect(shown()).toBe("1");
  });

  it("goes from round to round by number and state, with a closed round's synthesis", async () => {
    const { page, openRecord, press } = await column({ consensus: { rounds: [CLOSED, round({ number: 2, state: "superseded" }), { ...LIVE, number: 3 }, { ...NOTED, number: 4 }] } });
    await openRecord();
    const picks = [...page.querySelectorAll<HTMLButtonElement>(".consensus-picker > button")];
    expect(picks.map((one) => one.textContent)).toEqual(["#1 closed", "#2 superseded", "#3 active", "#4 noted"]);
    expect(picks.map((one) => one.getAttribute("aria-current"))).toEqual([null, null, "true", null]);
    await press(picks[0]);
    expect(page.querySelector<HTMLElement>(".consensus-record")?.dataset.round).toBe("1");
    expect(page.querySelector(".consensus-synthesis strong")?.textContent).toBe("Take the queue.");
    expect(page.querySelector('.consensus-record [data-part="context"]')).toBeNull();
    // The active round's checklist stays over whichever round is read.
    expect(page.querySelector(".consensus-live .consensus-number")?.textContent).toBe("#3");
    await press(picks[3]);
    expect(page.querySelector(".consensus-record")?.textContent).toContain("Noted for later. Not asked yet.");
  });
});

describe("the app", () => {
  it("gives the Counsel column the rounds of the board it shows", async () => {
    localStorage.setItem("cf4.layout.col.counsel", "shown");
    const project = { slug: "p", name: "p", dir: "/p", description: null, paused: false };
    const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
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
  });
});
