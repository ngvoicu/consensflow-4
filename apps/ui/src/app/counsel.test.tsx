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

/** Every Counsel a project may have, by the names they are offered. */
const TWELVE_COUNSELS = ["counsel", "counsel2", "counsel3", "counsel4", "counsel5", "counsel6", "counsel7", "counsel8", "counsel9", "counsel10", "counsel11", "counsel12"];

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
  revision: 0,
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
            harnesses: [{ id: "claude", displayName: "Claude Code", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false, version: "2.1" }],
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
  it("gives one Counsel the whole column, with no tab and no fold of its own", async () => {
    const { bridge } = makeHost();
    const page = await mount(
      <CounselColumn
        bridge={bridge}
        project="p"
        counsels={[makeMember("counsel", "counsel")]}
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
    expect(page.querySelector(".col-title")?.textContent).toBe("Counsel");
    expect(page.querySelector('[role="tablist"], [role="tab"], [role="tabpanel"], .terminal-fold')).toBeNull();
    expect(page.querySelector('button[aria-label="Hide Counsel"]')).not.toBeNull();
    const cards = page.querySelectorAll<HTMLElement>(".terminal-card");
    expect(cards.length).toBe(1);
    const [card] = cards;
    expect(card!.style.display).toBe("");
    expect(card!.getAttribute("aria-label")).toBe("@counsel's terminal");
    expect(card!.getAttribute("data-role")).toBe("counsel");
    expect(card!.querySelector('.terminal-chip[data-tone="counsel"]')?.textContent).toBe("Counsel");
    // What stays read-only is the project, not all the Counsel may keep.
    expect(card!.querySelector('.terminal-chip[data-tone="counsel"]')?.getAttribute("title")).toBe(
      "Private advisor; project stays read-only. Drafts to Chief wait for your approval.",
    );
    expect([...card!.querySelectorAll("button")].map((b) => b.textContent)).toContain("Switch");
    // A new session is started from Switch, not from a button of its own.
    expect([...card!.querySelectorAll("button")].map((b) => b.textContent)).not.toContain("New session");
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
    expect(calls).toContainEqual({ call: "messageApprove", message_id: "m-10", reviewed: 0, body: "Please double-check auth.rs." });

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
    // A further Counsel can still be hired (1/12).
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
      "One mandatory Chief of Staff and up to 12 optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).",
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

  it("holds none to twelve Counsels: the next is offered by its own name, and none at twelve", async () => {
    const hired = TWELVE_COUNSELS;
    for (let count = 0; count <= hired.length; count += 1) {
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
      // Each is fired on its own, whichever of the twelve it is.
      for (const name of hired.slice(0, count)) {
        expect(page.querySelector<HTMLButtonElement>(`button[aria-label="Fire ${name}"]`)?.disabled).toBe(false);
      }
      const well = page.querySelector('.leader-empty[data-role="counsel"]:not([data-coordinator])');
      if (count === 12) {
        expect(well).toBeNull();
        expect([...page.querySelectorAll("button")].some((one) => one.textContent === "Hire Counsel")).toBe(false);
      } else {
        expect(well?.querySelector(".leader-empty-label")?.textContent).toBe(`Counsel (${count}/12)`);
        await act(async () => well?.querySelector<HTMLButtonElement>("button")?.click());
        expect(page.querySelector<HTMLInputElement>('input[aria-label="Name of the team member"]')?.value).toBe(hired[count]);
      }
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });
});

describe("Copy to Counsel, with twelve Counsels", () => {
  const typeInto = (field: HTMLSelectElement | HTMLTextAreaElement, value: string) =>
    act(() => {
      const proto = field instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(field, value);
      field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });

  it("sends the copy to the Counsel chosen, and to that one alone", async () => {
    for (const target of TWELVE_COUNSELS) {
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
          counsels={TWELVE_COUNSELS.map((name) => makeMember(name, "counsel"))}
          initialText="Check the release notes."
          sourceLabel="m-7"
          onSent={(_id, to) => sentTo.push(to)}
          onClose={() => undefined}
        />,
      );
      const select = page.querySelector<HTMLSelectElement>('select[aria-label="Target Counsel"]')!;
      expect([...select.options].map((option) => option.value)).toEqual(TWELVE_COUNSELS);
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
  const WITH_SESSION_ID = [
    { id: "claude", displayName: "Claude Code", sample: "0d6f4f3e-1111-4222-8333-444455556666" },
    { id: "codex", displayName: "Codex", sample: "019bca11-1234-7abc-8000-0123456789ab" },
    { id: "agy", displayName: "Antigravity", sample: "11111111-2222-4333-8444-555555555555" },
    { id: "pi", displayName: "Pi", sample: "pi.session_1-ok" },
    { id: "devin", displayName: "Devin", sample: "devin_session-42" },
    { id: "muse", displayName: "Muse Code", sample: "019bca22-aaaa-7bbb-8ccc-dddddddddddd" },
  ] as const;
  /** A session of its own begun outside ConsensFlow cannot be continued. */
  const GROK = { id: "grok", displayName: "Grok Build" } as const;

  function makeHarnessHost(onAdd?: (call: Extract<BoardCall, { call: "memberAdd" }>) => HostResponse) {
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
              harnesses: [...WITH_SESSION_ID, GROK].map((h) => ({ id: h.id, displayName: h.displayName, installed: true, supportsMcp: true, canGenerateImages: ["codex", "agy", "muse", "grok"].includes(h.id), canGenerateVideos: ["muse", "grok"].includes(h.id) })),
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

  const hostNamed = (hostId: string) => ({
    hostId,
    bootId: "boot-1",
    os: "macos",
    arch: "aarch64",
    hostname: hostId,
    homeDir: "/Users/me",
    pathSep: "/",
    capabilities: ["update-readiness", "member-mcp"],
  });

  const setField = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
    const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    act(() => {
      Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
      el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });
  };

  it("shows Session ID on Hire Counsel for every harness but Grok Build, trims payload, omits blank, and resets on harness/host switch", async () => {
    const { calls, bridge } = makeHarnessHost();
    const board: BoardView = {
      project: { slug: "p", name: "Proj", dir: "/work/p", description: null, paused: false },
      members: [makeMember("chief", "chief"), makeMember("w1", "worker")],
      tasks: [],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const hostA = hostNamed("host-a");
    const hostB = hostNamed("host-b");
    const page = await mount(
      <ProjectSettingsDialog bridge={bridge} board={board} host={hostA} onChanged={() => undefined} onClose={() => undefined} />,
    );

    // Open Hire Counsel: visible for the 6 harnesses that continue a session, no Fork toggle, resets on harness switch.
    const hireBtn = () => [...page.querySelectorAll<HTMLButtonElement>(".leader-empty button")].find((b) => b.textContent === "Hire Counsel")!;
    await act(async () => hireBtn().click());
    const harnessSelect = () => page.querySelector<HTMLSelectElement>('select[aria-label="Harness for the new team member"]')!;
    const sessionInput = () => page.querySelector<HTMLInputElement>('input[aria-label="Session ID for the new team member"]')!;
    expect(sessionInput()).not.toBeNull();
    expect(sessionInput().disabled).toBe(true);
    expect(page.querySelector(".staff-add input[type='checkbox']")).toBeNull();
    expect(page.querySelector(".staff-add")?.textContent).not.toMatch(/\bfork\b/i);
    expect(page.querySelector(".session-id-hint")?.textContent).toMatch(/pre-CF4 history/i);

    for (const h of WITH_SESSION_ID) {
      setField(harnessSelect(), h.id);
      expect(sessionInput().disabled, h.id).toBe(false);
      expect(sessionInput().value, `reset on switch to ${h.id}`).toBe("");
      setField(sessionInput(), `  ${h.sample}  `);
    }

    // Grok Build shows no field, and the ID typed for the harness before it is gone.
    setField(harnessSelect(), GROK.id);
    expect(page.querySelector(".session-id-field")).toBeNull();
    setField(harnessSelect(), "muse");
    expect(sessionInput().value).toBe("");
    setField(sessionInput(), "019bca22-aaaa-7bbb-8ccc-dddddddddddd");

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

  it("never shows Session ID on worker hire, member edits, or SwitchDialog", async () => {
    const { bridge } = makeHarnessHost();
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
        host={hostNamed("host-a")}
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
    const { calls, bridge } = makeHarnessHost(() => ({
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
