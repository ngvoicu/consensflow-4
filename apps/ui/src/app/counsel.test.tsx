// @vitest-environment jsdom
// Counsel (@counsel) left-column terminal seat, approval-gate strips, and Leadership hiring rules.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { CounselColumn } from "./CounselColumn";
import { CopyToCounselDialog } from "./dialogs/CopyToCounselDialog";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { SwitchDialog } from "./dialogs/SwitchDialog";
import { COUNSEL_DIVIDER, COUNSEL_MIN_HEIGHT } from "./layout";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};
// jsdom lacks ResizeObserver and matchMedia; a Counsel's running terminal asks for both.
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

const makeMember = (name: string, role: MemberRole, extra: Partial<MemberView> = {}): MemberView => ({
  name,
  role,
  tier: role === "chief" || role === "counsel" ? null : "standard",
  availability: { state: "available" as const },
  harness: "claude",
  model: "opus",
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
  ...extra,
});

const pendingMsg = (id: string, to: string, body: string): MessageView => ({
  id,
  from: "counsel",
  fromRole: "counsel",
  to,
  kind: "note",
  taskId: null,
  body,
  replyTo: null,
  createdAtMs: 1,
  withheld: "pending",
});

function makeHost() {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      if (req.call.call === "harnesses") {
        return {
          kind: "board",
          reply: {
            reply: "harnesses",
            harnesses: [{ id: "claude", displayName: "Claude Code", installed: true, supportsMcp: true, version: "2.1" }],
          },
        };
      }
      if (req.call.call === "messageApprove") {
        const { withheld: _drop, ...sent } = pendingMsg(req.call.message_id, "chief", req.call.body ?? "ok");
        return {
          kind: "board",
          reply: {
            reply: "message",
            message: sent,
          },
        };
      }
      if (req.call.call === "messageDecline") {
        return {
          kind: "board",
          reply: {
            reply: "message",
            message: { ...pendingMsg(req.call.message_id, "chief", "no"), withheld: "declined" },
          },
        };
      }
      if (req.call.call === "memberRemove") {
        return {
          kind: "board",
          reply: {
            reply: "memberRemoved",
            name: req.call.name,
          },
        };
      }
      return { kind: "ok" };
    },
  };
  return { calls, bridge };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
  vi.restoreAllMocks();
});

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => {
    root?.render(element);
  });
  return page;
}

describe("Counsel in CounselColumn", () => {
  it("stacks two Counsels independently, and collapses individual panes cleanly", async () => {
    const { bridge } = makeHost();
    const page = await mount(
      <CounselColumn
        bridge={bridge}
        project="p"
        counsels={[makeMember("counsel", "counsel"), makeMember("counsel2", "counsel")]}
        since={1}
        lit={null}
        collapsed={false}
        autoRailed={false}
        reveal={null}
        onToggle={() => undefined}
        onFocusColumn={() => undefined}
        onLit={() => undefined}
        onChanged={() => undefined}
      />,
    );
    expect(page.querySelector(".col-title")?.textContent).toBe("Counsel (2)");
    const counsel1Card = page.querySelector('.terminal-card[data-member="counsel"]');
    const counsel2Card = page.querySelector('.terminal-card[data-member="counsel2"]');
    expect(counsel1Card?.getAttribute("data-role")).toBe("counsel");
    expect(counsel2Card?.getAttribute("data-role")).toBe("counsel");
    expect(counsel1Card?.querySelector('.terminal-chip[data-tone="counsel"]')?.textContent).toBe("Counsel");
    // What stays read-only is the project, not all the Counsel may keep.
    expect(counsel1Card?.querySelector('.terminal-chip[data-tone="counsel"]')?.getAttribute("title")).toBe(
      "Private advisor; project stays read-only. Drafts to Chief wait for your approval.",
    );
    expect([...(counsel1Card?.querySelectorAll("button") ?? [])].map((b) => b.textContent)).toContain("Switch");
    // A new session is started from Switch, not from a button of its own.
    expect([...(counsel1Card?.querySelectorAll("button") ?? [])].map((b) => b.textContent)).not.toContain("New session");

    const stack = page.querySelector<HTMLElement>(".counsel-stack");
    const frSum = () =>
      [...(stack?.style.gridTemplateRows.matchAll(/([0-9.]+)fr/g) ?? [])].reduce((sum, m) => sum + Number(m[1]), 0);
    expect(frSum()).toBeCloseTo(100, 1);

    const foldCounsel2 = counsel2Card?.querySelector<HTMLButtonElement>('button[aria-label="Collapse @counsel2"]');
    expect(foldCounsel2).not.toBeNull();
    await act(async () => {
      foldCounsel2?.click();
    });
    expect(counsel2Card?.getAttribute("data-collapsed")).toBe("true");
    expect(counsel1Card?.getAttribute("data-collapsed")).toBeNull();
    expect(stack?.style.gridTemplateRows).toBe("minmax(0px, 100fr) 6px max-content");
    expect(frSum()).toBeCloseTo(100, 1);

    const foldCounsel1 = counsel1Card?.querySelector<HTMLButtonElement>('button[aria-label="Collapse @counsel"]');
    await act(async () => {
      foldCounsel1?.click();
    });
    expect(stack?.getAttribute("data-all-collapsed")).toBe("true");
    expect(stack?.style.gridTemplateRows).toBe("max-content 6px max-content");

    await act(async () => {
      counsel1Card?.querySelector<HTMLButtonElement>('button[aria-label="Expand @counsel"]')?.click();
      counsel2Card?.querySelector<HTMLButtonElement>('button[aria-label="Expand @counsel2"]')?.click();
    });
    expect(counsel1Card?.getAttribute("data-collapsed")).toBeNull();
    expect(counsel2Card?.getAttribute("data-collapsed")).toBeNull();
    expect(stack?.getAttribute("data-all-collapsed")).toBeNull();
    expect(stack?.style.gridTemplateRows).toBe(`minmax(0px, 50fr) ${COUNSEL_DIVIDER}px minmax(0px, 50fr)`);
    expect(frSum()).toBeCloseTo(100, 1);
  });
});

describe("three stacked Counsels: folds, and a divider for each two open panes that follow one another", () => {
  const NAMES = ["counsel", "counsel2", "counsel3"] as const;
  /** The column's height, and a folded pane's: its head alone. */
  const STACK = 900;
  const HEAD = 34;
  /** The room two open panes share while the third is folded between or beside them. */
  const TWO_OPEN = STACK - HEAD - COUNSEL_DIVIDER - 6;

  /** Three running Counsels in the column, on a host that counts each terminal's attaches and detaches. */
  async function three() {
    const attaches: Record<string, number> = {};
    const detaches: Record<string, number> = {};
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "paneAttach") {
          attaches[req.pane_id] = (attaches[req.pane_id] ?? 0) + 1;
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
        if (req.op === "paneDetach") {
          detaches[req.pane_id] = (detaches[req.pane_id] ?? 0) + 1;
        }
        return { kind: "ok" };
      },
    };
    const page = await mount(
      <CounselColumn
        bridge={bridge}
        project="p"
        counsels={NAMES.map((name) => makeMember(name, "counsel", { paneId: `pane-${name}`, running: true, status: { state: "idle" } }))}
        since={1}
        lit={null}
        collapsed={false}
        autoRailed={false}
        reveal={null}
        onToggle={() => undefined}
        onFocusColumn={() => undefined}
        onLit={() => undefined}
        onChanged={() => undefined}
      />,
    );
    await act(async () => undefined);
    const stack = page.querySelector<HTMLElement>(".counsel-stack")!;
    const cards = NAMES.map((name) => page.querySelector<HTMLElement>(`.terminal-card[data-member="${name}"]`)!);
    const dividers = () => [...stack.querySelectorAll<HTMLElement>(".counsel-divider")];
    /** Each grid track's height as the browser would lay the stack out: fixed tracks first, the rest by their `fr`. */
    const trackHeights = () => {
      const tracks = stack.style.gridTemplateRows.replace(/minmax\(0px, ([0-9.]+)fr\)/g, "$1fr").split(" ");
      const fixed = tracks.map((track) => (track === "max-content" ? HEAD : track.endsWith("px") ? Number.parseFloat(track) : 0));
      const room = STACK - fixed.reduce((sum, px) => sum + px, 0);
      const shares = tracks.map((track) => (track.endsWith("fr") ? Number.parseFloat(track) : 0));
      const sum = shares.reduce((a, b) => a + b, 0);
      return tracks.map((_, at) => (shares[at]! > 0 ? (room * shares[at]!) / sum : fixed[at]!));
    };
    /** The three panes' heights, top to bottom. */
    const paneHeights = () => trackHeights().filter((_, at) => at % 2 === 0);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const at = cards.indexOf(this);
      const height = this === stack ? STACK : at >= 0 ? paneHeights()[at]! : 0;
      return { x: 0, y: 0, top: 0, left: 0, right: 320, bottom: height, width: 320, height, toJSON: () => ({}) };
    });
    const fold = async (name: string) => {
      const button = page.querySelector<HTMLButtonElement>(`button[aria-label="Collapse @${name}"], button[aria-label="Expand @${name}"]`)!;
      await act(async () => button.click());
    };
    /** Folds and unfolds until exactly the panes at `folded` are folded. */
    const foldOnly = async (folded: readonly number[]) => {
      for (const [at, name] of NAMES.entries()) {
        if ((cards[at]!.getAttribute("data-collapsed") === "true") !== folded.includes(at)) {
          await fold(name);
        }
      }
    };
    const drag = async (divider: HTMLElement, byPx: number) => {
      await act(async () => {
        divider.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, clientY: 400, pointerId: 1 }));
      });
      await act(async () => {
        divider.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, clientY: 400 + byPx, pointerId: 1 }));
      });
      const moving = paneHeights();
      await act(async () => {
        divider.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, clientY: 400 + byPx, pointerId: 1 }));
      });
      return moving;
    };
    const key = async (divider: HTMLElement, name: "ArrowUp" | "ArrowDown") => {
      await act(async () => {
        divider.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
      });
    };
    /** What a divider is: only space, or the splitter of the pair it names, at the upper pane's share of the two. */
    const said = () =>
      dividers().map((divider) =>
        divider.getAttribute("role") === "separator"
          ? { resizes: divider.getAttribute("aria-label"), at: Number(divider.getAttribute("aria-valuenow")), tabIndex: divider.tabIndex }
          : { resizes: null, hidden: divider.getAttribute("aria-hidden"), disabled: divider.getAttribute("data-disabled"), tabIndex: divider.tabIndex },
      );
    const keptSplits = () => (JSON.parse(localStorage.getItem("cf4.layout.counsel.split.p") ?? "{}") as Record<string, number[]>)[3];
    return { page, stack, cards, dividers, paneHeights, fold, foldOnly, drag, key, said, keptSplits, attaches, detaches };
  }
  const SPACE = { resizes: null, hidden: "true", disabled: "true", tabIndex: -1 };
  /** An open pane's track, as the page reads it back: its share of a hundred, to four places. */
  const open = (share: number) => `minmax(0px, ${Number(share.toFixed(4))}fr)`;
  const THIRD = open(100 / 3);

  it("opens in equal thirds, with a divider between each two neighbours", async () => {
    const { page, stack, said } = await three();
    expect(page.querySelector(".col-title")?.textContent).toBe("Counsel (3)");
    expect(stack.style.gridTemplateRows).toBe(`${THIRD} ${COUNSEL_DIVIDER}px ${THIRD} ${COUNSEL_DIVIDER}px ${THIRD}`);
    expect(said()).toEqual([
      { resizes: "Resize @counsel and @counsel2", at: 50, tabIndex: 0 },
      { resizes: "Resize @counsel2 and @counsel3", at: 50, tabIndex: 0 },
    ]);
  });

  it("gives every fold state its dividers: one for each two open panes that follow one another, and none else", async () => {
    const { stack, foldOnly, said } = await three();
    const top = { resizes: "Resize @counsel and @counsel2", at: 50, tabIndex: 0 };
    const bottom = { resizes: "Resize @counsel2 and @counsel3", at: 50, tabIndex: 0 };
    // The middle pane folded: the first divider is the top and bottom panes', past the folded head.
    const outer = { resizes: "Resize @counsel and @counsel3", at: 50, tabIndex: 0 };
    const ACTIVE = `${COUNSEL_DIVIDER}px`;
    const HALF = open(50);
    const WHOLE = open(100);
    const states: Array<[folded: number[], dividers: object[], rows: string]> = [
      [[], [top, bottom], `${THIRD} ${ACTIVE} ${THIRD} ${ACTIVE} ${THIRD}`],
      [[0], [SPACE, bottom], `max-content 6px ${HALF} ${ACTIVE} ${HALF}`],
      [[1], [outer, SPACE], `${HALF} ${ACTIVE} max-content 6px ${HALF}`],
      [[2], [top, SPACE], `${HALF} ${ACTIVE} ${HALF} 6px max-content`],
      [[0, 1], [SPACE, SPACE], `max-content 6px max-content 6px ${WHOLE}`],
      [[0, 2], [SPACE, SPACE], `max-content 6px ${WHOLE} 6px max-content`],
      [[1, 2], [SPACE, SPACE], `${WHOLE} 6px max-content 6px max-content`],
      [[0, 1, 2], [SPACE, SPACE], "max-content 6px max-content 6px max-content"],
    ];
    for (const [folded, dividers, rows] of states) {
      await foldOnly(folded);
      expect(said(), `folded ${folded.join("+") || "none"}`).toEqual(dividers);
      expect(stack.style.gridTemplateRows, `folded ${folded.join("+") || "none"}`).toBe(rows);
      expect(stack.getAttribute("data-all-collapsed")).toBe(folded.length === 3 ? "true" : null);
    }
  });

  it("resizes the top pane against the bottom one while the middle is folded, by drag and by the arrow keys", async () => {
    const { stack, dividers, paneHeights, fold, drag, key, said, keptSplits } = await three();
    await fold("counsel2");
    expect(paneHeights()).toEqual([TWO_OPEN / 2, HEAD, TWO_OPEN / 2]);
    const [between] = dividers();

    // By drag: the top pane takes 100px of the bottom one's; the folded head between them keeps its own.
    const moving = await drag(between!, 100);
    expect(moving[0]).toBeCloseTo(TWO_OPEN / 2 + 100, 1);
    expect(paneHeights()[0]).toBeCloseTo(TWO_OPEN / 2 + 100, 1);
    expect(paneHeights()[1]).toBe(HEAD);
    expect(paneHeights()[2]).toBeCloseTo(TWO_OPEN / 2 - 100, 1);
    expect(said()[0]).toEqual({ resizes: "Resize @counsel and @counsel3", at: Math.round(((TWO_OPEN / 2 + 100) / TWO_OPEN) * 100), tabIndex: 0 });

    // By the keyboard: a step up and two steps down, 24px each.
    await key(between!, "ArrowUp");
    expect(paneHeights()[0]).toBeCloseTo(TWO_OPEN / 2 + 76, 1);
    await key(between!, "ArrowDown");
    await key(between!, "ArrowDown");
    expect(paneHeights()[0]).toBeCloseTo(TWO_OPEN / 2 + 124, 1);
    expect(paneHeights()[2]).toBeCloseTo(TWO_OPEN / 2 - 124, 1);

    // The two trade share between them: the folded middle's third is as it was, in what is kept too.
    const kept = keptSplits()!;
    expect(kept[1]).toBeCloseTo(1 / 3, 6);
    expect(kept[0]! + kept[2]!).toBeCloseTo(2 / 3, 6);
    expect(kept[0]! / (kept[0]! + kept[2]!)).toBeCloseTo((TWO_OPEN / 2 + 124) / TWO_OPEN, 4);

    // Neither pane is dragged under the least a Counsel's terminal needs.
    await drag(between!, -2000);
    expect(paneHeights()[0]).toBeCloseTo(COUNSEL_MIN_HEIGHT, 1);
    await drag(between!, 4000);
    expect(paneHeights()[2]).toBeCloseTo(COUNSEL_MIN_HEIGHT, 1);
    expect(keptSplits()![1]).toBeCloseTo(1 / 3, 6);

    // Unfolded again, the middle has the third it had, and each divider its own neighbours.
    await fold("counsel2");
    expect(stack.style.gridTemplateRows.split(/ (?!\d+(?:\.\d+)?fr)/)[2]).toBe(THIRD);
    expect(said().map((one) => one.resizes)).toEqual(["Resize @counsel and @counsel2", "Resize @counsel2 and @counsel3"]);
  });

  it("resizes each two neighbours with all three open, leaving the third pane's share alone", async () => {
    const { dividers, paneHeights, drag, key, keptSplits } = await three();
    const each = (STACK - 2 * COUNSEL_DIVIDER) / 3;
    expect(paneHeights().map(Math.round)).toEqual([each, each, each].map(Math.round));
    await drag(dividers()[0]!, 60);
    expect(paneHeights()[0]).toBeCloseTo(each + 60, 1);
    expect(paneHeights()[1]).toBeCloseTo(each - 60, 1);
    expect(paneHeights()[2]).toBeCloseTo(each, 1);
    await key(dividers()[1]!, "ArrowDown");
    expect(paneHeights()[0]).toBeCloseTo(each + 60, 1);
    expect(paneHeights()[1]).toBeCloseTo(each - 36, 1);
    expect(paneHeights()[2]).toBeCloseTo(each - 24, 1);
    expect(keptSplits()!.reduce((a, b) => a + b, 0)).toBeCloseTo(1, 6);
  });

  it("never unmounts or restarts a Counsel's terminal: one attach each, no detach, the same panes and dividers through every fold and resize", async () => {
    const { stack, cards, dividers, foldOnly, drag, key, attaches, detaches } = await three();
    const panes = cards.map((card) => card.querySelector<HTMLElement>(".xterm")?.parentElement ?? null);
    expect(panes.every((pane) => pane !== null)).toBe(true);
    const lines = dividers();
    expect(attaches).toEqual({ "pane-counsel": 1, "pane-counsel2": 1, "pane-counsel3": 1 });
    const sameAsMounted = () => {
      expect([...stack.querySelectorAll(".terminal-card")]).toEqual(cards);
      expect(cards.map((card) => card.querySelector<HTMLElement>(".xterm")?.parentElement ?? null)).toEqual(panes);
      expect(cards.every((card) => card.isConnected)).toBe(true);
      expect(dividers()).toEqual(lines);
      expect(attaches).toEqual({ "pane-counsel": 1, "pane-counsel2": 1, "pane-counsel3": 1 });
      expect(detaches).toEqual({});
    };
    for (const folded of [[1], [], [0], [2], [0, 1], [0, 2], [1, 2], [0, 1, 2], [1], []]) {
      await foldOnly(folded);
      sameAsMounted();
      for (const divider of dividers().filter((one) => one.getAttribute("role") === "separator")) {
        await drag(divider, 40);
        await key(divider, "ArrowUp");
        sameAsMounted();
      }
    }
  });
});

describe("Counsel approval gate in ForYou", () => {
  it("supports inline editing before Approve & send and one-click Decline", async () => {
    const { calls, bridge } = makeHost();
    let changed = 0;
    const said: string[] = [];
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("counsel", "counsel")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
      pendingApprovals: [
        pendingMsg("m-10", "chief", "Review auth.rs before release."),
        pendingMsg("m-11", "chief", "Add logout test."),
      ],
    };
    const actions: BoardActions = {
      shown: [],
      onShowTerminal: () => undefined,
      onHideTerminal: () => undefined,
      onOpenTask: () => undefined,
      onOpenStack: () => undefined,
      onInbox: () => undefined,
      onChanged: () => (changed += 1),
      onSaid: (w) => said.push(w),
    };
    const page = await mount(<BoardPage bridge={bridge} board={board} actions={actions} />);
    expect(page.querySelector(".foryou-status")?.textContent).toBe("2 waiting");

    const strip10 = page.querySelector('.strip[data-message="m-10"]');
    const editBtn = [...(strip10?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((b) => b.textContent === "Edit");
    await act(async () => editBtn?.click());
    const textarea = strip10?.querySelector<HTMLTextAreaElement>("textarea.approval-edit");
    expect(textarea).not.toBeNull();
    await act(async () => {
      if (textarea) {
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
        setter?.call(textarea, "Please double-check auth.rs.");
        textarea.dispatchEvent(new Event("input", { bubbles: true }));
      }
    });
    const approveBtn = strip10?.querySelector<HTMLButtonElement>(".primary-button");
    await act(async () => approveBtn?.click());
    expect(calls).toContainEqual({ call: "messageApprove", message_id: "m-10", body: "Please double-check auth.rs." });

    const strip11 = page.querySelector('.strip[data-message="m-11"]');
    const declineBtn = strip11?.querySelector<HTMLButtonElement>(".danger-button");
    await act(async () => declineBtn?.click());
    expect(calls).toContainEqual({ call: "messageDecline", message_id: "m-11" });
    expect(changed).toBe(2);
    expect(said).toEqual(["Approved and sent m-10 to @chief.", "Declined m-11 to @chief."]);
  });
});

describe("Counsel in ProjectSettingsDialog", () => {
  it("omits Fire Chief completely (Chief is mandatory) and lets a Counsel be fired", async () => {
    const { calls, bridge } = makeHost();
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("counsel", "counsel")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    expect(page.querySelector<HTMLButtonElement>('button[aria-label="Fire chief"]')).toBeNull();
    // A further Counsel can still be hired (1/3).
    expect(page.textContent).toContain("Hire Counsel");
    const fireCounsel = page.querySelector<HTMLButtonElement>('button[aria-label="Fire counsel"]');
    expect(fireCounsel?.disabled).toBe(false);

    await act(async () => fireCounsel?.click());
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Confirm fire counsel"]')?.click());
    expect(calls).toContainEqual({ call: "memberRemove", name: "counsel" });
  });

  it("says the project stays read-only, never that the Counsel is read-only", async () => {
    const { bridge } = makeHost();
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("counsel", "counsel")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const helps = () => [...page.querySelectorAll(".dialog-help")].map((one) => one.textContent);
    expect(helps()).toContain(
      "One mandatory Chief of Staff and up to 3 optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).",
    );
    expect(page.querySelector('.leader-card[data-role="counsel"] .member-meta')?.textContent).toBe("project read-only · approval-gated drafts to Chief");

    // The form for one more Counsel says it the same way.
    const hire = [...page.querySelectorAll<HTMLButtonElement>(".leader-empty button")].find((one) => one.textContent === "Hire Counsel");
    await act(async () => hire?.click());
    expect(page.querySelector(".staff-add-title")?.textContent).toBe("Hire Counsel");
    expect(helps()).toContain(
      "Private advisor: inspects board, history, and live terminals; project stays read-only. Drafts to Chief wait for your approval.",
    );
    expect(page.textContent).not.toMatch(/read-only (advisor|counsel)/i);
  });

  it("holds none, one, two or three Counsels: the next is offered by its own name, and none at three", async () => {
    const hired = ["counsel", "counsel2", "counsel3"];
    for (const count of [0, 1, 2, 3]) {
      const { bridge } = makeHost();
      const board: BoardView = {
        project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
        members: [makeMember("chief", "chief"), ...hired.slice(0, count).map((name) => makeMember(name, "counsel"))],
        tasks: [],
        unreadForYou: 0,
        defaultTeamDiffering: [],
        change: 1,
      };
      const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
      expect([...page.querySelectorAll('.leader-card[data-role="counsel"]')].map((card) => card.getAttribute("data-member"))).toEqual(hired.slice(0, count));
      // Each is fired on its own, whichever of the three it is.
      for (const name of hired.slice(0, count)) {
        expect(page.querySelector<HTMLButtonElement>(`button[aria-label="Fire ${name}"]`)?.disabled).toBe(false);
      }
      const well = page.querySelector('.leader-empty[data-role="counsel"]:not([data-coordinator])');
      if (count === 3) {
        expect(well).toBeNull();
        expect([...page.querySelectorAll("button")].some((one) => one.textContent === "Hire Counsel")).toBe(false);
      } else {
        expect(well?.querySelector(".leader-empty-label")?.textContent).toBe(`Counsel (${count}/3)`);
        await act(async () => well?.querySelector<HTMLButtonElement>("button")?.click());
        expect(page.querySelector<HTMLInputElement>('input[aria-label="Name of the team member"]')?.value).toBe(hired[count]);
      }
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });
});

describe("Copy to Counsel, with three Counsels", () => {
  const typeInto = (field: HTMLSelectElement | HTMLTextAreaElement, value: string) =>
    act(() => {
      const proto = field instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(field, value);
      field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });

  it("sends the copy to the Counsel chosen, and to that one alone", async () => {
    for (const target of ["counsel", "counsel2", "counsel3"]) {
      const calls: BoardCall[] = [];
      const bridge: Bridge = {
        onEvent: () => () => undefined,
        request: async (req): Promise<HostResponse> => {
          if (req.op !== "board") return { kind: "ok" };
          calls.push(req.call);
          if (req.call.call !== "counselCopy") return { kind: "ok" };
          const { withheld: _drop, ...sent } = pendingMsg("m-20", req.call.to, req.call.body);
          return { kind: "board", reply: { reply: "message", message: sent } };
        },
      };
      const sentTo: string[] = [];
      const page = await mount(
        <CopyToCounselDialog
          bridge={bridge}
          project="p"
          counsels={["counsel", "counsel2", "counsel3"].map((name) => makeMember(name, "counsel"))}
          initialText="Check the release notes."
          sourceLabel="m-7"
          onSent={(_id, to) => sentTo.push(to)}
          onClose={() => undefined}
        />,
      );
      const select = page.querySelector<HTMLSelectElement>('select[aria-label="Target Counsel"]')!;
      expect([...select.options].map((option) => option.value)).toEqual(["counsel", "counsel2", "counsel3"]);
      // The first is picked until the person picks another.
      expect(select.value).toBe("counsel");
      typeInto(select, target);
      expect(page.querySelector(".counsel-copy-field-label:not(label *)")?.textContent ?? page.textContent).toContain(`@${target} will receive`);
      await act(async () => {
        page.querySelector("form")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      expect(calls).toEqual([{ call: "counselCopy", to: target, body: "Check the release notes.", source: "m-7" }]);
      expect(sentTo).toEqual([target]);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });
});

describe("optional Session ID on Hire Counsel, and hidden on workers, edits, and Switch", () => {
  const ALL_SIX = [
    { id: "claude", displayName: "Claude Code", sample: "0d6f4f3e-1111-4222-8333-444455556666" },
    { id: "codex", displayName: "Codex", sample: "019bca11-1234-7abc-8000-0123456789ab" },
    { id: "agy", displayName: "Antigravity", sample: "11111111-2222-4333-8444-555555555555" },
    { id: "pi", displayName: "Pi", sample: "pi.session_1-ok" },
    { id: "devin", displayName: "Devin", sample: "devin_session-42" },
    { id: "muse", displayName: "Muse Code", sample: "019bca22-aaaa-7bbb-8ccc-dddddddddddd" },
  ] as const;

  function makeSixHost(onAdd?: (call: Extract<BoardCall, { call: "memberAdd" }>) => HostResponse) {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "harnesses") {
          return {
            kind: "board",
            reply: {
              reply: "harnesses",
              harnesses: ALL_SIX.map((h) => ({ id: h.id, displayName: h.displayName, installed: true, supportsMcp: true })),
            },
          };
        }
        if (req.call.call === "models") {
          return {
            kind: "board",
            reply: {
              reply: "models",
              harness: req.call.harness,
              listing: {
                models: [{ id: `${req.call.harness}-default`, label: "Default", efforts: [], markedDefault: true }],
                readAt: 1,
                freshness: { state: "fresh" },
                how: "test",
              },
              read: `r.${req.call.harness}`,
            },
          };
        }
        if (req.call.call === "memberAdd") {
          if (onAdd) return onAdd(req.call);
          return {
            kind: "board",
            reply: {
              reply: "member",
              member: makeMember(req.call.name, req.call.role, {
                harness: req.call.harness,
                model: req.call.model,
                running: true,
              }),
            },
          };
        }
        return { kind: "ok" };
      },
    };
    return { calls, bridge };
  }

  const hostWith = (hostId: string, capabilities: string[]) => ({
    hostId,
    bootId: "boot-1",
    os: "macos",
    arch: "aarch64",
    hostname: hostId,
    homeDir: "/Users/me",
    pathSep: "/",
    capabilities,
  });

  const setField = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
    const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    act(() => {
      Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
      el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });
  };

  it("shows Session ID on Hire Counsel across all 6 harnesses, trims payload, omits blank, and resets on harness/host switch", async () => {
    const { calls, bridge } = makeSixHost();
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("w1", "worker")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const hostA = hostWith("host-a", ["continue-session-id"]);
    const hostB = hostWith("host-b", ["continue-session-id"]);
    const page = await mount(
      <ProjectSettingsDialog bridge={bridge} board={board} host={hostA} onChanged={() => undefined} onClose={() => undefined} />,
    );

    // Open Hire Counsel: visible across all 6 harnesses (including Muse), no Fork toggle, resets on harness switch.
    const hireBtn = () => [...page.querySelectorAll<HTMLButtonElement>(".leader-empty button")].find((b) => b.textContent === "Hire Counsel")!;
    await act(async () => hireBtn().click());
    const harnessSelect = () => page.querySelector<HTMLSelectElement>('select[aria-label="Harness for the new team member"]')!;
    const sessionInput = () => page.querySelector<HTMLInputElement>('input[aria-label="Session ID for the new team member"]')!;
    expect(sessionInput()).not.toBeNull();
    expect(sessionInput().disabled).toBe(true);
    expect(page.querySelector(".staff-add input[type='checkbox']")).toBeNull();
    expect(page.querySelector(".staff-add")?.textContent).not.toMatch(/\bfork\b/i);
    expect(page.querySelector(".session-id-hint")?.textContent).toMatch(/pre-CF4 history/i);

    for (const h of ALL_SIX) {
      setField(harnessSelect(), h.id);
      expect(sessionInput().disabled, h.id).toBe(false);
      expect(sessionInput().value, `reset on switch to ${h.id}`).toBe("");
      setField(sessionInput(), `  ${h.sample}  `);
    }

    // Host switch resets the in-progress Session ID.
    await act(async () =>
      root?.render(
        <ProjectSettingsDialog bridge={bridge} board={board} host={hostB} onChanged={() => undefined} onClose={() => undefined} />,
      ),
    );
    expect(sessionInput().value).toBe("");

    // Submit with padded Muse UUID -> emits trimmed session_id.
    setField(sessionInput(), "  019bca22-aaaa-7bbb-8ccc-dddddddddddd  ");
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".staff-add button[type='submit']")?.click();
    });
    const firstHire = calls.find((c) => c.call === "memberAdd");
    expect(firstHire).toMatchObject({
      call: "memberAdd",
      name: "counsel",
      role: "counsel",
      harness: "muse",
      session_id: "019bca22-aaaa-7bbb-8ccc-dddddddddddd",
    });

    // Hire again leaving Session ID whitespace-only -> omits session_id completely.
    await act(async () => hireBtn().click());
    setField(harnessSelect(), "devin");
    setField(sessionInput(), "   ");
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".staff-add button[type='submit']")?.click();
    });
    const secondHire = calls.filter((c) => c.call === "memberAdd")[1];
    expect(secondHire?.call).toBe("memberAdd");
    expect(secondHire && "session_id" in secondHire).toBe(false);
  });

  it("never shows Session ID on worker hire, member edits, SwitchDialog, or older hosts", async () => {
    const { bridge } = makeSixHost();
    const chief = makeMember("chief", "chief");
    const counsel = makeMember("counsel", "counsel");
    const worker = makeMember("w1", "worker");
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
      members: [chief, counsel, worker],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const page = await mount(
      <ProjectSettingsDialog
        bridge={bridge}
        board={board}
        host={hostWith("host-a", ["continue-session-id"])}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );

    // Edit Chief -> no Session ID.
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Edit chief"]')?.click());
    expect(page.querySelector('input[aria-label^="Session ID"]')).toBeNull();

    // Edit Counsel -> no Session ID.
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Edit counsel"]')?.click());
    expect(page.querySelector('input[aria-label^="Session ID"]')).toBeNull();

    // Edit Worker -> no Session ID.
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Edit w1"]')?.click());
    expect(page.querySelector('input[aria-label^="Session ID"]')).toBeNull();

    // Hire Worker -> no Session ID.
    await act(async () => page.querySelector<HTMLButtonElement>('button[aria-label="Hire complex worker"]')?.click());
    expect(page.querySelector('input[aria-label^="Session ID"]')).toBeNull();

    // Older host without continue-session-id -> hidden even on Hire Counsel.
    await act(async () =>
      root?.render(
        <ProjectSettingsDialog
          bridge={bridge}
          board={board}
          host={hostWith("host-old", [])}
          onChanged={() => undefined}
          onClose={() => undefined}
        />,
      ),
    );
    const hireCounsel = [...page.querySelectorAll<HTMLButtonElement>(".leader-empty button")].find((b) => b.textContent === "Hire Counsel")!;
    await act(async () => hireCounsel.click());
    expect(page.querySelector('input[aria-label^="Session ID"]')).toBeNull();

    // SwitchDialog -> never shows Session ID (for Chief or Counsel).
    for (const standing of [chief, counsel]) {
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
      const switchPage = await mount(
        <SwitchDialog bridge={bridge} project="p" member={standing} onSaid={() => undefined} onClose={() => undefined} />,
      );
      expect(switchPage.querySelector('input[aria-label^="Session ID"]')).toBeNull();
    }
  });

  it("blocks invalid syntax on submit and displays host refusal in place without clearing Hire Counsel", async () => {
    const { calls, bridge } = makeSixHost(() => ({
      kind: "error",
      code: "refused",
      message: "Pi session 'missing-pi-session' was not found for /work/p",
    }));
    let changed = 0;
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
      members: [makeMember("chief", "chief")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const page = await mount(
      <ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => (changed += 1)} onClose={() => undefined} />,
    );
    const hireBtn = [...page.querySelectorAll<HTMLButtonElement>(".leader-empty button")].find((b) => b.textContent === "Hire Counsel")!;
    await act(async () => hireBtn.click());
    setField(page.querySelector<HTMLSelectElement>('select[aria-label="Harness for the new team member"]')!, "pi");
    const sessionInput = page.querySelector<HTMLInputElement>('input[aria-label="Session ID for the new team member"]')!;

    // Invalid Pi path syntax blocked client-side before sending.
    setField(sessionInput, "../escape");
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".staff-add button[type='submit']")?.click();
    });
    expect(calls.some((c) => c.call === "memberAdd")).toBe(false);
    expect(sessionInput.getAttribute("aria-invalid")).toBe("true");
    expect(page.querySelector(".session-id-error")?.textContent).toMatch(/file path/i);

    // Valid syntax sent to host; host refusal stays visible in place without clearing form or calling onChanged.
    setField(sessionInput, "missing-pi-session");
    expect(sessionInput.getAttribute("aria-invalid")).toBe("false");
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".staff-add button[type='submit']")?.click();
    });
    expect(calls.filter((c) => c.call === "memberAdd")).toHaveLength(1);
    expect(changed).toBe(0);
    expect(page.querySelector(".staff-add .dialog-refusal")?.textContent).toBe(
      "Pi session 'missing-pi-session' was not found for /work/p",
    );
    expect(page.querySelector<HTMLInputElement>('input[aria-label="Name of the team member"]')?.value).toBe("counsel");
    expect(sessionInput.value).toBe("missing-pi-session");
  });
});
