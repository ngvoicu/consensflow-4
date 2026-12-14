// @vitest-environment jsdom
// Counsel (@counsel) left-column terminal seat, approval-gate strips, and Leadership hiring rules.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { CounselColumn } from "./CounselColumn";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { COUNSEL_DIVIDER } from "./layout";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const makeMember = (name: string, role: MemberRole, extra: Partial<MemberView> = {}): MemberView => ({
  name,
  role,
  ownHands: false,
  tier: role === "chief" || role === "lead" || role === "counsel" ? null : "standard",
  backupOf: null,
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
  switchingTo: null,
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
            harnesses: [{ id: "claude", displayName: "Claude Code", installed: true, canGenerateImages: false, supportsMcp: true, version: "2.1" }],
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
            message: { ...pendingMsg(req.call.message_id, "lead1", "no"), withheld: "declined" },
          },
        };
      }
      if (req.call.call === "memberRemove") {
        return {
          kind: "board",
          reply: {
            reply: "memberRemoved",
            name: req.call.name,
            backup: null,
            handed_over_tasks: 0,
            handed_over_messages: 0,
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
  it("stacks up to 2 Counsels independently, omits Own hands, and collapses individual panes cleanly", async () => {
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
    expect(counsel1Card?.querySelector(".hands-switch")).toBeNull();
    expect(counsel2Card?.querySelector(".hands-switch")).toBeNull();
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

describe("Counsel approval gate in ForYou", () => {
  it("supports inline editing before Approve & send and one-click Decline", async () => {
    const { calls, bridge } = makeHost();
    let changed = 0;
    const said: string[] = [];
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("lead1", "lead"), makeMember("counsel", "counsel")],
      tasks: [],
      unreadForYou: 0,
      change: 1,
      pendingApprovals: [
        pendingMsg("m-10", "chief", "Review auth.rs before release."),
        pendingMsg("m-11", "lead1", "Add logout test."),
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
    expect(said).toEqual(["Approved and sent m-10 to @chief.", "Declined m-11 to @lead1."]);
  });
});

describe("Counsel in ProjectSettingsDialog", () => {
  it("omits Fire Chief completely (Chief is mandatory) and supports up to 2 Counsels", async () => {
    const { calls, bridge } = makeHost();
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("counsel", "counsel")],
      tasks: [],
      unreadForYou: 0,
      change: 1,
    };
    const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    expect(page.querySelector<HTMLButtonElement>('button[aria-label="Fire chief"]')).toBeNull();
    // Second Counsel slot is still available (1/2).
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
      change: 1,
    };
    const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const helps = () => [...page.querySelectorAll(".dialog-help")].map((one) => one.textContent);
    expect(helps()).toContain(
      "One mandatory Chief of Staff and up to 2 optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).",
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
});
