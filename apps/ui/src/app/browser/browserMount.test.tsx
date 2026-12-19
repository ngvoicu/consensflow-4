// @vitest-environment jsdom
// This host's shared CF4 browser in the window itself. The top bar has no button for it: a
// sign-in an agent waits for stands in For You, on whichever project of the host is looked at,
// with Show browser, Done, and Dismiss directly on the item (no intermediate dialog or Settings
// trip), plus direct headless BrowserViewerModal handover. Manual profile maintenance lives in
// Settings → Capabilities (`capabilities.test.tsx`). What the panel and the remote view do by
// themselves is told in `browserAuth.test.tsx`.

import { StrictMode, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../../bindings/BoardView";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../../bindings/BrowserLoginRequestView";
import type { HostEvent } from "../../bindings/HostEvent";
import type { HostRequest } from "../../bindings/HostRequest";
import type { HostResponse } from "../../bindings/HostResponse";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { HostHealth, Link, LinkState } from "../../host/link";
import type { MachinesApi, MachinesState } from "../../host/machines";
import { App } from "../App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom lacks these three: the window's columns and its terminals ask for the first two, a dialog for the third.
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
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
});

/** Lets the host's answers land, and what they start be asked for. */
async function settle(): Promise<void> {
  for (let turn = 0; turn < 2; turn += 1) {
    await act(async () => {
      await new Promise((done) => setTimeout(done, 10));
    });
  }
}

async function show(element: React.ReactElement): Promise<void> {
  await act(async () => {
    root?.render(element);
  });
  await settle();
}

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await show(element);
  return page;
}

async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.click();
  });
  await settle();
}

const BROWSER_OPS = [
  "hostCapabilitiesGet",
  "browserAuthStatus",
  "browserAuthOpen",
  "browserAuthResume",
  "browserAuthStop",
  "browserAuthClear",
  "browserLoginDismiss",
  "browserViewerStart",
  "browserViewerInput",
  "browserViewerStop",
] as const;
type BrowserRequest = Extract<HostRequest, { op: (typeof BROWSER_OPS)[number] }>;
const aboutBrowser = (req: HostRequest): req is BrowserRequest => (BROWSER_OPS as readonly string[]).includes(req.op);

const PANTRY: ProjectView = { slug: "pantry", name: "Pantry", dir: "/Users/demo/pantry", description: null, paused: false };
const QUILL: ProjectView = { slug: "quill", name: "Quill", dir: "/Users/demo/quill", description: null, paused: false };

/** Each project's Chief, at work in a terminal of its own. */
const chiefOf = (project: ProjectView): MemberView => {
  const paneId = `pane-chief-${project.slug}`;
  return {
    name: "chief",
    role: "chief",
    harness: "codex",
    model: "small",
    effort: null,
    modelName: null,
    args: [],
    paneId,
    running: true,
    status: { state: "idle" },
    unread: 0,
    held: null,
    stopped: false,
    startedOn: null,
    restartsAtRest: false,
    switchingTo: null,
    atRest: false,
    note: null,
    availability: { state: "available" as const },
    tier: null,
    terminals: [{ task: null, paneId, running: true, status: { state: "idle" }, held: null }],
  };
};
const boardOf = (project: ProjectView): BoardView => ({ project, members: [chiefOf(project)], tasks: [], unreadForYou: 0, change: 1 });

const BROWSER_HOST = ["browser-use", "host-capabilities"];

const HOST_NOTICE =
  "Saved logins in the CF4 browser are shared across projects on this host. During manual sign-in, ConsensFlow suspends authenticated browser automation, captures, tracing, and diagnostics on this host (isolated disposable browser sessions remain available). Other processes running under the same OS user account on this host could still observe the browser profile or display.";

/** A sign-in two agents wait for, one of them in a project that is not on this window's list. */
const SIGN_IN: BrowserLoginRequestView = {
  id: "login-1",
  hostLabel: "box",
  origin: "https://accounts.example.com",
  url: "https://accounts.example.com/signin?continue=billing&token=s3cret#step-2",
  requesters: [
    { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal." },
    { projectId: 9, projectSlug: "ledger", member: "w2", taskId: "T-9", reason: "Needs the billing dashboard." },
  ],
  createdAtMs: 1,
  expiresAtMs: 900_001,
};
const OTHER_SIGN_IN: BrowserLoginRequestView = {
  ...SIGN_IN,
  id: "login-2",
  origin: "https://mail.example.org",
  url: "https://mail.example.org/inbox?secret=xyz",
  requesters: [{ projectId: 2, projectSlug: "quill", member: "w3", taskId: "T-11", reason: "Needs mail triage." }],
  createdAtMs: 2,
};

/** Desktop host with SIGN_IN auto-opened (awaitingLogin for SIGN_IN.origin). */
const ACTIVE_DESKTOP = {
  state: "awaitingLogin",
  activeLoginOrigin: SIGN_IN.origin,
  interactiveViewerAvailable: false,
  pendingLoginRequests: [SIGN_IN],
} satisfies Partial<BrowserAuthSessionView>;

/** Headless Linux host with SIGN_IN auto-opened (awaitingLogin + interactiveViewerAvailable). */
const ACTIVE_HEADLESS = {
  state: "awaitingLogin",
  activeLoginOrigin: SIGN_IN.origin,
  interactiveViewerAvailable: true,
  pendingLoginRequests: [SIGN_IN],
} satisfies Partial<BrowserAuthSessionView>;

/** Pending request not yet opened (idle). */
const WAITING_IDLE = { state: "idle", interactiveViewerAvailable: false, pendingLoginRequests: [SIGN_IN] } satisfies Partial<BrowserAuthSessionView>;

/** A snapshot of the host's browser as it stamped it, with the sign-ins it then waited for. */
const stamped = (updatedAtMs: number, pending: BrowserLoginRequestView[] = [], extra: Partial<BrowserAuthSessionView> = {}): BrowserAuthSessionView => ({
  state: "idle",
  interactiveViewerAvailable: false,
  viewerTokenActive: false,
  updatedAtMs,
  ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}),
  ...extra,
});

function originOf(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  try {
    const parsed = new URL(raw);
    return parsed.origin === "null" ? undefined : parsed.origin;
  } catch {
    return undefined;
  }
}

/**
 * A host with two projects, each with a Chief at work, and one host-shared CF4 browser.
 * `screen` controls whether it is a desktop host (`"desktop"`, default) or headless Linux (`"headless"`).
 */
function windowHost(
  capabilities: string[] = BROWSER_HOST,
  screen: "desktop" | "headless" = "desktop",
  browser: Partial<BrowserAuthSessionView> = {},
) {
  const isHeadless = screen === "headless";
  const hostInfo = (can: string[]) => ({ hostId: "h1", bootId: "b1", os: isHeadless ? "linux" : "macos", arch: "x86_64", hostname: "box", homeDir: "/home/demo", pathSep: "/", capabilities: can });
  const connected = (since: number, can: string[] = capabilities, health?: HostHealth): LinkState => ({ kind: "connected", hostVersion: "4.0.0-alpha.39", since, host: hostInfo(can), ...(health ? { health } : {}) });
  let linkState = connected(1);
  let projects = [PANTRY, QUILL];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const sent: BrowserRequest[] = [];
  const attached: Record<string, number> = {};
  const detached: Record<string, number> = {};
  let session: BrowserAuthSessionView = {
    state: "idle",
    interactiveViewerAvailable: false,
    viewerTokenActive: false,
    updatedAtMs: 1,
    ...browser,
  };
  let viewers = 0;
  const held = new Map<BrowserRequest["op"], Promise<void>>();
  const refusals = new Map<BrowserRequest["op"], { code: string; message: string }>();
  const scripted = new Map<BrowserRequest["op"], BrowserAuthSessionView>();
  const say = (event: HostEvent) => {
    for (const listener of eventListeners) listener(event);
  };
  type SessionPatch = Partial<Omit<BrowserAuthSessionView, "activeLoginOrigin">> & { activeLoginOrigin?: string | undefined };
  /** The browser comes to another state, with or without the sign-ins it waited for: said to every listener. */
  const becomes = (change: SessionPatch, pending: BrowserLoginRequestView[] = session.pendingLoginRequests ?? []) => {
    const { pendingLoginRequests: _, activeLoginOrigin: prevOrigin, ...rest } = session;
    const { activeLoginOrigin: changeOrigin, ...restChange } = change;
    const nextState = change.state ?? rest.state;
    const nextOrigin = "activeLoginOrigin" in change ? changeOrigin : prevOrigin;
    session = {
      ...rest,
      ...restChange,
      updatedAtMs: session.updatedAtMs + 1,
      ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}),
      ...(nextState === "awaitingLogin" && nextOrigin ? { activeLoginOrigin: nextOrigin } : {}),
    };
    queueMicrotask(() => act(() => say({ event: "browserAuthChanged", session })));
  };

  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (req.op === "paneAttach") {
      if (req.since_seq === null) {
        attached[req.pane_id] = (attached[req.pane_id] ?? 0) + 1;
      }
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
      detached[req.pane_id] = (detached[req.pane_id] ?? 0) + 1;
      return { kind: "ok" };
    }
    if (req.op === "board" && req.call.call === "projectList") {
      return { kind: "board", reply: { reply: "projects", projects: [...projects] } };
    }
    if (req.op === "board" && req.call.call === "show") {
      const project = projects.find((one) => one.slug === req.project);
      return project ? { kind: "board", reply: { reply: "board", board: boardOf(project) } } : { kind: "error", code: "refused", message: "no such project" };
    }
    if (!aboutBrowser(req)) {
      return { kind: "ok" };
    }
    sent.push(req);
    const snapshot = scripted.get(req.op);
    scripted.delete(req.op);
    const gate = held.get(req.op);
    if (gate) await gate;
    const refused = refusals.get(req.op);
    if (refused !== undefined) {
      refusals.delete(req.op);
      return { kind: "error", code: refused.code, message: refused.message };
    }
    if (snapshot !== undefined) {
      return { kind: "browserAuth", session: snapshot };
    }
    switch (req.op) {
      case "hostCapabilitiesGet":
        return {
          kind: "hostCapabilities",
          view: {
            settings: { browserUse: "consensflow", computerUse: "native", revision: 0 },
            rows: [],
            hostPlatform: isHeadless ? "linux/x86_64" : "macos/aarch64",
            isHeadless,
            authBrowserSupported: true,
          },
        };
      case "browserViewerStart":
        viewers += 1;
        session = { ...session, viewerTokenActive: true };
        return { kind: "browserViewer", session: { viewerId: `v-${viewers}`, active: true, width: 1280, height: 800 } };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "browserViewerStop":
        session = { ...session, viewerTokenActive: false };
        return { kind: "browserViewerStopped" };
      case "browserAuthOpen": {
        const requestedOrigin = originOf(req.url);
        if (req.focus_if_open && session.state === "awaitingLogin" && session.activeLoginOrigin && requestedOrigin && session.activeLoginOrigin !== requestedOrigin) {
          return {
            kind: "error",
            code: "browser-auth-busy",
            message: `Another manual sign-in is already open for ${session.activeLoginOrigin}. Finish or dismiss it first.`,
          };
        }
        const clearedPending = (session.pendingLoginRequests ?? []).map((one) => {
          if (!requestedOrigin || one.origin !== requestedOrigin || one.openError === undefined) return one;
          const { openError: _, ...rest } = one;
          return rest;
        });
        becomes(
          {
            state: "awaitingLogin",
            interactiveViewerAvailable: isHeadless,
            activeLoginOrigin: req.focus_if_open && session.state === "awaitingLogin" ? (session.activeLoginOrigin ?? requestedOrigin) : requestedOrigin,
          },
          clearedPending,
        );
        break;
      }
      case "browserAuthResume": {
        const active = session.activeLoginOrigin;
        const remaining = active ? (session.pendingLoginRequests ?? []).filter((one) => one.origin !== active) : [];
        becomes({ state: "authenticated", interactiveViewerAvailable: false, viewerTokenActive: false, activeLoginOrigin: undefined }, remaining);
        break;
      }
      case "browserAuthClear":
        becomes({ state: "idle", interactiveViewerAvailable: false, viewerTokenActive: false, activeLoginOrigin: undefined }, []);
        break;
      case "browserLoginDismiss": {
        const pending = session.pendingLoginRequests ?? [];
        const dismissed = pending.find((one) => one.id === req.request_id);
        const remaining = pending.filter((one) => one.id !== req.request_id);
        const openedForThis = dismissed !== undefined && session.state === "awaitingLogin" && session.activeLoginOrigin === dismissed.origin;
        becomes(openedForThis ? { state: "stopped", interactiveViewerAvailable: false, viewerTokenActive: false, activeLoginOrigin: undefined } : {}, remaining);
        break;
      }
      default:
        break;
    }
    return { kind: "browserAuth", session };
  };
  const link: Link = {
    state: () => linkState,
    onState: (listener) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
    onEvent: (listener) => {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    request,
  };
  return {
    link,
    sent,
    attached,
    detached,
    connected,
    unanswering: (since: number) => connected(since, capabilities, { status: "unreachable", missedPongs: 3, lastSeenMs: 0 }),
    of: <Op extends BrowserRequest["op"]>(op: Op) => sent.filter((one): one is Extract<BrowserRequest, { op: Op }> => one.op === op),
    hold: (op: BrowserRequest["op"]) => {
      let letGo = () => undefined as void;
      held.set(
        op,
        new Promise<void>((done) => {
          letGo = () => {
            held.delete(op);
            done();
          };
        }),
      );
      return () => letGo();
    },
    refuseNext: (op: BrowserRequest["op"], message: string, code = "refused") => void refusals.set(op, { code, message }),
    answerOnce: (op: BrowserRequest["op"], snapshot: BrowserAuthSessionView) => void scripted.set(op, snapshot),
    late: async (snapshot: BrowserAuthSessionView) => {
      act(() => say({ event: "browserAuthChanged", session: snapshot }));
      await settle();
    },
    /** Pushes a new host browserAuth session update (e.g. an agent called requestLogin or a request expired). */
    push: async (change: SessionPatch, pending?: BrowserLoginRequestView[]) => {
      becomes(change, pending);
      await settle();
    },
    waitsFor: async (pending: BrowserLoginRequestView[]) => {
      becomes({}, pending);
      await settle();
    },
    become: async (next: LinkState) => {
      linkState = next;
      act(() => {
        for (const listener of stateListeners) listener();
      });
      await settle();
    },
    remove: async (slug: string) => {
      projects = projects.filter((one) => one.slug !== slug);
      act(() => say({ event: "boardChanged", project: slug, change: 1, listed: true }));
      await settle();
    },
  };
}

/** The machines registry, as far as the window asks it here: which connection this is. */
const machinesAt = (connectionGen: number): MachinesApi => {
  const state: MachinesState = { activeMachineId: "local", connectionGen, appVersion: "4.0.0-alpha.39", minProtocol: 26, maxProtocol: 26, machines: [] };
  const api: Pick<MachinesApi, "list" | "select"> = { list: async () => state, select: async () => state };
  return api as MachinesApi;
};

const barWords = (page: ParentNode) => [...page.querySelectorAll<HTMLButtonElement>(".command-bar button")].map((one) => one.textContent?.trim());
const button = (within: ParentNode | null | undefined, words: string) => [...(within?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((one) => one.textContent?.trim() === words);
const stripsOf = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>('.foryou .strip[data-kind="login-request"]')];
const stripOf = (page: ParentNode, id?: string) => (id ? stripsOf(page).find((one) => one.dataset.request === id) ?? null : stripsOf(page)[0] ?? null);
const waitingSaid = (page: ParentNode) => page.querySelector(".foryou-status")?.textContent;
const dialogOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-dialog")?.closest("dialog") ?? null;
const settingsOf = (page: ParentNode) => page.querySelector<HTMLElement>(".settings-panel");
const viewerOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-viewer");
const terminalOf = (page: ParentNode) => page.querySelector<HTMLElement>(".terminal-card[data-member='chief'] .terminal-host");
const projectCard = (page: ParentNode, slug: string) => page.querySelector<HTMLButtonElement>(`.project[data-slug="${slug}"] .project-select`);

/** Stops the remote view as its own Escape does. */
async function escapeViewer(page: ParentNode): Promise<void> {
  await act(async () => {
    page.querySelector(".browser-viewer-surface")?.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Escape" }));
  });
  await settle();
}

describe("the window's top bar", () => {
  it("has no Browser button, on a host that keeps a CF4 browser or on one that does not", async () => {
    for (const capabilities of [BROWSER_HOST, ["browser-use"], ["host-capabilities", "native-specs"], []]) {
      const page = await mount(<App link={windowHost(capabilities).link} />);
      const words = barWords(page);
      expect(words).not.toContain("Browser");
      expect(words.slice(words.indexOf("Project specs"), words.indexOf("Project specs") + 3)).toEqual(["Project specs", "Project memory", "Project settings"]);
      expect(page.querySelector(".command-bar")?.textContent).not.toMatch(/browser/i);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });
});

describe("what the window knows of the host's CF4 browser", () => {
  it("reads it once when the host is reached, and asks nothing else about it until it is asked for", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(dialogOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
  });

  it("asks a host too old for the CF4 browser nothing about it, and shows no sign-in for it", async () => {
    for (const capabilities of [[], ["host-capabilities", "native-specs"]]) {
      const host = windowHost(capabilities, "desktop", ACTIVE_DESKTOP);
      const page = await mount(<App link={host.link} />);
      expect(terminalOf(page)).not.toBeNull();
      expect(stripsOf(page)).toEqual([]);
      expect(host.sent).toEqual([]);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("is told by the host as its browser changes: a sign-in asked for appears, and one that ran out goes, with nothing read again", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    await host.waitsFor([SIGN_IN]);
    expect(stripsOf(page)).toHaveLength(1);
    expect(waitingSaid(page)).toBe("1 waiting");
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
    expect(waitingSaid(page)).toBe("2 waiting");
    await host.waitsFor([]);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
  });

  it("shows no sign-in while the host is not reached, reads it again on each reach, and starts from nothing on another connection", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} machines={machinesAt(1)} />);
    expect(stripsOf(page)).toHaveLength(1);
    const away: [LinkState, LinkState][] = [
      [{ kind: "noHost", why: "connection lost", reason: "error" }, host.connected(2)],
      [{ kind: "connecting" }, host.connected(3)],
      [host.unanswering(3), host.connected(3)],
    ];
    let reads = 1;
    for (const [gone, back] of away) {
      await host.become(gone);
      expect(stripsOf(page)).toEqual([]);
      expect(waitingSaid(page)).toBe("Nothing waiting");
      expect(host.of("browserAuthStatus")).toHaveLength(reads);
      await host.become(back);
      reads += 1;
      expect(host.of("browserAuthStatus")).toHaveLength(reads);
      expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);
    }
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page)).toEqual([]);
    await host.become(host.connected(4));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
    reads = host.of("browserAuthStatus").length;
    await show(<App link={host.link} machines={machinesAt(2)} />);
    expect(host.of("browserAuthStatus")).toHaveLength(reads + 1);
    expect(stripsOf(page)).toHaveLength(2);
    expect(host.sent.every((one) => one.op === "browserAuthStatus")).toBe(true);
  });

  it("takes no answer asked for on an earlier reach of the host, while the host is gone or once it is back", async () => {
    const gone: LinkState = { kind: "noHost", why: "connection lost", reason: "error" };
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const old = stamped(9_000, [SIGN_IN, OTHER_SIGN_IN]);
    const shown = () => stripsOf(page).map((one) => one.dataset.request);

    host.answerOnce("browserAuthStatus", old);
    let landOld = host.hold("browserAuthStatus");
    const page = await mount(<App link={host.link} />);
    await host.become(gone);
    landOld();
    await settle();
    expect(shown()).toEqual([]);
    await host.become(host.connected(2));
    expect(shown()).toEqual(["login-1"]);

    await host.become(gone);
    host.answerOnce("browserAuthStatus", old);
    landOld = host.hold("browserAuthStatus");
    await host.become(host.connected(3));
    await host.become(gone);
    const landFresh = host.hold("browserAuthStatus");
    await host.become(host.connected(4));
    landFresh();
    await settle();
    expect(shown()).toEqual(["login-1"]);
    landOld();
    await settle();
    expect(shown()).toEqual(["login-1"]);

    // Dismiss and Done answered once the host is back: stale replies from an earlier reach are ignored.
    host.answerOnce("browserLoginDismiss", stamped(9_000));
    const landDismiss = host.hold("browserLoginDismiss");
    await press(button(stripOf(page), "Dismiss"));
    await host.become(gone);
    expect(shown()).toEqual([]);
    await host.become(host.connected(5));
    landDismiss();
    await settle();
    expect(shown()).toEqual(["login-1"]);
    expect(button(stripOf(page), "Dismiss")?.disabled).toBe(false);

    host.answerOnce("browserAuthResume", stamped(9_001, [], { state: "authenticated" }));
    const landDone = host.hold("browserAuthResume");
    await press(button(stripOf(page), "Done"));
    await host.become(gone);
    await host.become(host.connected(6));
    landDone();
    await settle();
    expect(shown()).toEqual(["login-1"]);
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);
  });

  it("takes what the host says on a new reach whatever its stamp: a snapshot is older only than one of the same reach", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    await host.late(stamped(9_000, [SIGN_IN, OTHER_SIGN_IN]));
    expect(stripsOf(page)).toHaveLength(2);
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    await host.become(host.connected(2));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);
  });

  it("shows no sign-in of a machine the window is leaving, and reads it again where the machine was not left after all", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    let refuse = (_: Error) => undefined as void;
    const state: MachinesState = {
      activeMachineId: "local",
      connectionGen: 1,
      appVersion: "4.0.0-alpha.39",
      minProtocol: 26,
      maxProtocol: 26,
      machines: [{ id: "box", label: "Linux Box", sshTarget: "demo@box", runMode: "user" }],
    };
    const api: Pick<MachinesApi, "list" | "select"> = {
      list: async () => state,
      select: () => new Promise<MachinesState>((_, reject) => (refuse = reject)),
    };
    const page = await mount(<App link={host.link} machines={api as MachinesApi} />);
    expect(stripsOf(page)).toHaveLength(1);

    await press(page.querySelector<HTMLButtonElement>(".machine-trigger"));
    await press([...page.querySelectorAll<HTMLButtonElement>(".machine-option")].find((one) => one.textContent?.includes("Linux Box")));
    expect(stripsOf(page)).toEqual([]);
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);

    await act(async () => refuse(new Error("the machine could not be reached")));
    await settle();
    expect(host.of("browserAuthStatus")).toHaveLength(2);
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
  });

  it("never goes back to an older snapshot: a sign-in that is over is not shown again by an answer or an event that lands late", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    host.answerOnce("browserAuthStatus", stamped(10, [SIGN_IN]));
    let land = host.hold("browserAuthStatus");
    const page = await mount(<App link={host.link} />);
    await host.late(stamped(20));
    land();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    await host.late(stamped(10, [SIGN_IN]));
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");

    await host.late(stamped(21, [SIGN_IN], { state: "awaitingLogin", activeLoginOrigin: SIGN_IN.origin }));
    await host.late(stamped(21, [SIGN_IN], { state: "awaitingLogin", activeLoginOrigin: SIGN_IN.origin }));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);

    host.answerOnce("browserLoginDismiss", stamped(22, [SIGN_IN]));
    land = host.hold("browserLoginDismiss");
    await press(button(stripOf(page), "Dismiss"));
    await host.late(stamped(30));
    expect(stripsOf(page)).toEqual([]);
    land();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);
  });
});

describe("simplified For You sign-in item (Show browser / Done / Dismiss)", () => {
  it("displays safe origin+path (never query/fragment), deduplicated agents & reasons, host, plain-language notice, and Show browser / Done / Dismiss", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", { ...ACTIVE_DESKTOP, sameUserNotice: HOST_NOTICE });
    const page = await mount(<App link={host.link} />);
    const strip = stripOf(page);
    expect(strip?.className).toBe("strip");
    expect(strip?.dataset.request).toBe("login-1");
    expect(strip?.dataset.active).toBe("true");
    expect(waitingSaid(page)).toBe("1 waiting");
    expect(strip?.querySelector(".strip-number")?.textContent).toBe("Login");
    // Origin + safe path only — never query or fragment anywhere in the DOM.
    expect(strip?.querySelector(".login-site")?.textContent).toBe("Sign in to https://accounts.example.com/signin");
    expect(strip?.querySelector(".login-site strong")?.textContent).toBe("https://accounts.example.com");
    expect(document.body.innerHTML).not.toMatch(/continue=|s3cret|step-2/);
    expect(strip?.querySelector(".login-who")?.textContent).toBe("Asked by @w1 (T-4 · pantry), @w2 (T-9 · ledger): Needs the supplier portal. · Needs the billing dashboard.");
    expect(strip?.querySelector(".strip-route")?.textContent).toBe("CF4 browser on box");
    // Host-provided sameUserNotice shown right on the For You item.
    expect(strip?.querySelector(".login-notice")?.textContent).toBe(HOST_NOTICE);
    // Active origin: Done is primary and enabled; Show browser and Dismiss are quiet.
    expect([...(strip?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.className, one.disabled])).toEqual([
      ["Show browser", "quiet-button", false],
      ["Done", "primary-button", false],
      ["Dismiss", "quiet-button", false],
    ]);
  });

  it("falls back to window host label, deduplicates duplicate requesters & reasons, and renders a plain-language notice when host sends none", async () => {
    const request: BrowserLoginRequestView = {
      ...SIGN_IN,
      hostLabel: "",
      url: "https://accounts.example.com/",
      requesters: [
        { projectId: 1, projectSlug: "pantry", member: "w1", reason: "Needs the supplier portal." },
        { projectId: 1, projectSlug: "pantry", member: "w1", reason: "Needs the supplier portal." },
        { projectId: 1, projectSlug: "pantry", member: "w3", taskId: "T-6", reason: "Needs the supplier portal." },
      ],
    };
    const page = await mount(<App link={windowHost(BROWSER_HOST, "desktop", { state: "idle", pendingLoginRequests: [request] }).link} />);
    const strip = stripOf(page);
    expect(strip?.querySelector(".strip-route")?.textContent).toBe("CF4 browser on Local");
    expect(strip?.querySelector(".login-site")?.textContent).toBe("Sign in to https://accounts.example.com");
    expect(strip?.querySelector(".login-who")?.textContent).toBe("Asked by @w1 (pantry), @w3 (T-6 · pantry): Needs the supplier portal.");
    const notice = strip?.querySelector(".login-notice")?.textContent ?? "";
    expect(notice).toContain("shared across projects on Local");
    expect(notice).toContain("pause while you sign in");
    expect(notice).toContain("processes running as your user");
    // Idle (not open yet): Show browser is primary, Done is disabled.
    expect([...(strip?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.className, one.disabled])).toEqual([
      ["Show browser", "primary-button", false],
      ["Done", "quiet-button", true],
      ["Dismiss", "quiet-button", false],
    ]);
  });

  it("stands on every project of the host, and goes automatically when cleared elsewhere", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Pantry");
    expect(stripsOf(page)).toHaveLength(1);
    await press(projectCard(page, "quill"));
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Quill");
    expect(stripOf(page)?.querySelector(".login-who")?.textContent).toContain("@w1 (T-4 · pantry), @w2 (T-9 · ledger)");
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);

    // Profile cleared from elsewhere: item disappears without re-reading.
    await act(async () => void (await host.link.request({ op: "browserAuthClear" })));
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);
  });

  it("Show browser on desktop sends browserAuthOpen { url, focus_if_open: true } directly without any intermediate dialog or Settings trip", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Show browser"));

    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url, focus_if_open: true }]);
    // Never opens BrowserAuthDialog, Settings, or remote viewer on desktop.
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
    expect(page.querySelector(".status-text")?.textContent).toBe("CF4 browser shown on box. Sign in there, then click Done.");
    expect(document.body.innerHTML).not.toMatch(/continue=|s3cret|step-2/);
  });

  it("single-click Done sends browserAuthResume, shows Finishing… while in flight, clears the item, and confirms without manual close or dialog", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    const letGo = host.hold("browserAuthResume");

    await press(button(stripOf(page), "Done"));
    expect(host.of("browserAuthResume")).toEqual([{ op: "browserAuthResume" }]);
    const finishing = button(stripOf(page), "Finishing…");
    expect(finishing?.disabled).toBe(true);
    expect(button(stripOf(page), "Show browser")?.disabled).toBe(true);
    expect(button(stripOf(page), "Dismiss")?.disabled).toBe(true);
    // Second click while in flight is ignored.
    await act(async () => finishing?.click());
    expect(host.of("browserAuthResume")).toHaveLength(1);

    letGo();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(page.querySelector(".status-text")?.textContent).toBe("Sign-in complete: agents resumed with the saved CF4 browser session.");
  });

  it("surfaces browserAuthResume errors cleanly on the For You item and keeps Done retryable", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    host.refuseNext("browserAuthResume", "the manual browser did not exit cleanly");

    await press(button(stripOf(page), "Done"));
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("the manual browser did not exit cleanly");
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);

    await press(button(stripOf(page), "Done"));
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthResume")).toHaveLength(2);
  });

  it("Dismiss sends browserLoginDismiss, disables actions while in flight, removes the item cleanly without opening any dialog, and reports refusals", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);
    host.refuseNext("browserLoginDismiss", "the browser is being cleared");
    await press(button(stripOf(page), "Dismiss"));
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("Not dismissed: the browser is being cleared");
    expect(button(stripOf(page), "Dismiss")?.disabled).toBe(false);
    expect(button(stripOf(page), "Show browser")?.disabled).toBe(false);

    const letGo = host.hold("browserLoginDismiss");
    await press(button(stripOf(page), "Dismiss"));
    const waiting = button(stripOf(page), "Dismissing…");
    expect(waiting?.disabled).toBe(true);
    expect(button(stripOf(page), "Show browser")?.disabled).toBe(true);
    expect(button(stripOf(page), "Done")?.disabled).toBe(true);
    await act(async () => waiting?.click());
    expect(host.of("browserLoginDismiss")).toHaveLength(2);

    letGo();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(page.querySelector(".status-text")?.textContent).toBe("Dismissed sign-in request for https://accounts.example.com.");
  });

  it("surfaces request.openError cleanly on the For You item, disables Done until open, and retries via Show browser", async () => {
    const failedRequest: BrowserLoginRequestView = {
      ...SIGN_IN,
      openError: "Host browser not provisioned yet. Run browser setup first.",
    };
    const host = windowHost(BROWSER_HOST, "desktop", { state: "idle", pendingLoginRequests: [failedRequest] });
    const page = await mount(<App link={host.link} />);
    const strip = stripOf(page);
    expect(strip?.querySelector('[role="alert"]')?.textContent).toBe("Host browser not provisioned yet. Run browser setup first.");
    expect(button(strip, "Show browser")?.className).toBe("primary-button");
    expect(button(strip, "Done")?.disabled).toBe(true);
    expect(button(strip, "Done")?.className).toBe("quiet-button");

    // Failed retry surfaces the newer action error instead of the older openError.
    host.refuseNext("browserAuthOpen", "No browser binary found on box.");
    await press(button(strip, "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url, focus_if_open: true }]);
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("No browser binary found on box.");
    expect(button(stripOf(page), "Done")?.disabled).toBe(true);

    // Successful retry clears openError, activates this origin, and promotes Done to primary.
    await press(button(stripOf(page), "Show browser"));
    expect(host.of("browserAuthOpen")).toHaveLength(2);
    expect(stripOf(page)?.querySelector('[role="alert"]')).toBeNull();
    expect(stripOf(page)?.dataset.active).toBe("true");
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);
    expect(button(stripOf(page), "Done")?.className).toBe("primary-button");
    expect(button(stripOf(page), "Show browser")?.className).toBe("quiet-button");
  });

  it("handles duplicate request merges and multi-origin non-interruption (origin B Done disabled until origin A finishes)", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    const page = await mount(<App link={host.link} />);

    // Second requester merges into origin A (same request ID) AND a second origin B arrives queued.
    const mergedA: BrowserLoginRequestView = {
      ...SIGN_IN,
      requesters: [
        ...SIGN_IN.requesters,
        { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal." },
        { projectId: 3, projectSlug: "quill", member: "w4", taskId: "T-12", reason: "Needs order history." },
      ],
    };
    await host.push({ state: "awaitingLogin", activeLoginOrigin: SIGN_IN.origin }, [mergedA, OTHER_SIGN_IN]);
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);

    const stripA = stripOf(page, "login-1");
    const stripB = stripOf(page, "login-2");
    expect(stripA?.querySelector(".login-who")?.textContent).toBe(
      "Asked by @w1 (T-4 · pantry), @w2 (T-9 · ledger), @w4 (T-12 · quill): Needs the supplier portal. · Needs the billing dashboard. · Needs order history.",
    );
    expect(button(stripA, "Done")?.disabled).toBe(false);
    expect(button(stripA, "Done")?.className).toBe("primary-button");

    // Origin B is queued: Done is disabled, Show browser is primary, and clicking Show browser does not interrupt origin A.
    expect(stripB?.querySelector(".login-queued")?.textContent).toContain("https://accounts.example.com");
    expect(button(stripB, "Done")?.disabled).toBe(true);
    expect(button(stripB, "Show browser")?.className).toBe("primary-button");
    await press(button(stripB, "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: OTHER_SIGN_IN.url, focus_if_open: true }]);
    expect(stripOf(page, "login-2")?.querySelector('[role="alert"]')?.textContent).toContain("Another manual sign-in is already open for https://accounts.example.com");
    expect(stripOf(page, "login-1")?.dataset.active).toBe("true");

    // Finish origin A: origin A disappears; once origin B becomes active, origin B's Done becomes enabled and primary.
    await press(button(stripOf(page, "login-1"), "Done"));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-2"]);
    expect(button(stripOf(page, "login-2"), "Done")?.disabled).toBe(true);

    await press(button(stripOf(page, "login-2"), "Show browser"));
    expect(stripOf(page, "login-2")?.dataset.active).toBe("true");
    expect(stripOf(page, "login-2")?.querySelector('[role="alert"]')).toBeNull();
    expect(button(stripOf(page, "login-2"), "Done")?.disabled).toBe(false);
    expect(button(stripOf(page, "login-2"), "Done")?.className).toBe("primary-button");
  });
});

describe("headless Linux direct BrowserViewerModal handover from App", () => {
  it("auto-opens BrowserViewerModal once on headless arrival (StrictMode-safe), never opens BrowserAuthDialog, and returns to For You on close without cancelling sign-in", async () => {
    const host = windowHost(BROWSER_HOST, "headless", ACTIVE_HEADLESS);
    const page = await mount(
      <StrictMode>
        <App link={host.link} />
      </StrictMode>,
    );
    const terminal = terminalOf(page);
    expect(terminal).not.toBeNull();
    const attachedBefore = { ...host.attached };
    const detachedBefore = { ...host.detached };

    // Auto-opened directly in BrowserViewerModal without calling browserAuthOpen or opening BrowserAuthDialog!
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(viewerOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser, remote view");
    expect(viewerOf(page)?.querySelector(".browser-host")?.textContent).toBe("Host: Local");
    expect(host.of("browserAuthOpen")).toEqual([]);
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(host.of("browserViewerStop")).toEqual([]);

    // Closing viewer returns to For You without cancelling the active sign-in and does NOT re-auto-open.
    await escapeViewer(page);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(stripsOf(page)).toHaveLength(1);
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);

    // Even if another requester merges into the same request ID, viewer stays closed until user asks for it.
    await host.push({ state: "awaitingLogin", activeLoginOrigin: SIGN_IN.origin, interactiveViewerAvailable: true }, [
      { ...SIGN_IN, requesters: [...SIGN_IN.requesters, { projectId: 2, projectSlug: "quill", member: "w4", taskId: "T-12", reason: "Also needs portal." }] },
    ]);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    // Clicking Show browser on headless calls browserAuthOpen { url, focus_if_open: true } (focuses/reopens inside Xvnc without interrupting in-progress sign-in) and opens BrowserViewerModal directly.
    await press(button(stripOf(page), "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url, focus_if_open: true }]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(2);

    // Close viewer and click Done in one click.
    await escapeViewer(page);
    await press(button(stripOf(page), "Done"));
    expect(host.of("browserAuthResume")).toEqual([{ op: "browserAuthResume" }]);
    expect(stripsOf(page)).toEqual([]);
    expect(viewerOf(page)).toBeNull();

    // Chief's terminal remained mounted and untouched throughout the entire sign-in handover.
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual(attachedBefore);
    expect(host.detached).toEqual(detachedBefore);
  });

  it("never interrupts an already-open headless viewer when a second origin arrives or a project is removed, and auto-opens once for a new request ID after the first finishes", async () => {
    const host = windowHost(BROWSER_HOST, "headless", ACTIVE_HEADLESS);
    const page = await mount(<App link={host.link} />);
    const terminal = terminalOf(page);
    expect(terminal).not.toBeNull();
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    // A second origin arrives while viewer is open for origin A: viewer is NOT interrupted or restarted.
    await host.push({ state: "awaitingLogin", activeLoginOrigin: SIGN_IN.origin, interactiveViewerAvailable: true }, [SIGN_IN, OTHER_SIGN_IN]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);
    expect(host.of("browserViewerStop")).toEqual([]);

    // Removing another project never interrupts the host-scoped viewer.
    await host.remove("quill");
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStop")).toEqual([]);

    // Close viewer, finish origin A, then host activates origin B (a new request ID) -> auto-opens once for origin B!
    await escapeViewer(page);
    await press(button(stripOf(page, "login-1"), "Done"));
    expect(viewerOf(page)).toBeNull();

    await host.push({ state: "awaitingLogin", activeLoginOrigin: OTHER_SIGN_IN.origin, interactiveViewerAvailable: true }, [OTHER_SIGN_IN]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(2);
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });
    expect(host.detached).toEqual({});
  });

  it("on headless Linux when not yet open (e.g. openError), Show browser calls browserAuthOpen { url, focus_if_open: true } first and opens BrowserViewerModal on success", async () => {
    const failed: BrowserLoginRequestView = { ...SIGN_IN, openError: "Xvnc display busy; retry." };
    const host = windowHost(BROWSER_HOST, "headless", { state: "idle", interactiveViewerAvailable: false, pendingLoginRequests: [failed] });
    const page = await mount(<App link={host.link} />);
    expect(viewerOf(page)).toBeNull();
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("Xvnc display busy; retry.");

    await press(button(stripOf(page), "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url, focus_if_open: true }]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(dialogOf(page)).toBeNull();
  });

  it("unmounts BrowserViewerModal immediately when disconnected or when host ends awaitingLogin elsewhere", async () => {
    const host = windowHost(BROWSER_HOST, "headless", ACTIVE_HEADLESS);
    const page = await mount(<App link={host.link} />);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    // Host drops: viewer unmounts and stops cleanly, pending strips clear.
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    expect(viewerOf(page)).toBeNull();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);

    // Reconnects with the same request already viewed before: does NOT unexpectedly re-auto-open.
    await host.become(host.connected(2));
    expect(stripsOf(page)).toHaveLength(1);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    // Re-open manually via Show browser, then host transitions to stopped elsewhere -> viewer unmounts immediately.
    await press(button(stripOf(page), "Show browser"));
    expect(viewerOf(page)).not.toBeNull();
    await host.push({ state: "stopped", interactiveViewerAvailable: false, activeLoginOrigin: undefined }, []);
    expect(viewerOf(page)).toBeNull();
    expect(stripsOf(page)).toEqual([]);
  });
});

describe("Settings manual CF4 browser maintenance", () => {
  it("keeps discreet Settings -> Capabilities -> Open CF4 browser and Clear saved profile intact", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", WAITING_IDLE);
    const page = await mount(<App link={host.link} />);
    await press(page.querySelector<HTMLButtonElement>('button[aria-label="Settings"], .command-bar button[title="Settings"]') ?? button(page.querySelector(".command-bar"), "Settings"));
    const capTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((one) => one.textContent?.trim() === "Capabilities");
    await press(capTab);
    await press(button(page, "Open CF4 browser"));

    const browser = dialogOf(page);
    expect(browser?.open).toBe(true);
    expect(browser?.querySelector("h2")?.textContent).toBe("CF4 browser");
    expect(button(browser, "Open CF4 browser")).toBeDefined();
    expect(button(browser, "Clear saved profile")).toBeDefined();
  });

  it("keeps Done disabled and skips headless auto-viewer for queued login items when a blank Settings browser is open, while preserving explicit Settings Resume", async () => {
    const host = windowHost(BROWSER_HOST, "headless", {
      state: "awaitingLogin",
      interactiveViewerAvailable: true,
      pendingLoginRequests: [SIGN_IN, OTHER_SIGN_IN],
    });
    const page = await mount(<App link={host.link} />);

    // Blank Settings session (`activeLoginOrigin` omitted) must NOT auto-open BrowserViewerModal
    // for a queued For You item, and must disable `Done` on BOTH queued origins!
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
    expect(stripsOf(page)).toHaveLength(2);
    for (const id of ["login-1", "login-2"]) {
      const strip = stripOf(page, id);
      expect(button(strip, "Done")?.disabled).toBe(true);
      expect(strip?.querySelector(".login-queued")?.textContent).toContain("manual CF4 browser session is open from Settings");
    }

    // Explicit Settings -> Capabilities -> Open CF4 browser -> Resume agent STILL works cleanly!
    await press(page.querySelector<HTMLButtonElement>('button[aria-label="Settings"], .command-bar button[title="Settings"]') ?? button(page.querySelector(".command-bar"), "Settings"));
    const capTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((one) => one.textContent?.trim() === "Capabilities");
    await press(capTab);
    await press(button(page, "Open CF4 browser"));
    const browser = dialogOf(page);
    expect(browser?.open).toBe(true);
    await press(button(browser, "Resume agent"));
    expect(host.of("browserAuthResume")).toEqual([{ op: "browserAuthResume" }]);
  });

  it("keeps cleanup-pending Dismiss warnings visible in the persistent App banner even when browserAuthChanged unmounts the strip first", async () => {
    const host = windowHost(BROWSER_HOST, "desktop", ACTIVE_DESKTOP);
    let releaseDismiss: ((resp: HostResponse) => void) | null = null;
    const baseRequest = host.link.request.bind(host.link);
    host.link.request = async (req) => {
      if (req.op === "browserLoginDismiss") {
        // Host publishes strip removal BEFORE returning `browser-cleanup-pending` error.
        await host.push({ state: "stopped", activeLoginOrigin: undefined }, []);
        return new Promise<HostResponse>((resolve) => {
          releaseDismiss = resolve;
        });
      }
      return baseRequest(req);
    };

    const page = await mount(<App link={host.link} />);
    expect(stripsOf(page)).toHaveLength(1);

    const dismissPromise = press(button(stripOf(page), "Dismiss"));
    // Strip already unmounted by `browserAuthChanged` before RPC resolves!
    await settle();
    expect(stripsOf(page)).toEqual([]);

    const cleanupMsg = "Sign-in request dismissed, but stopping the CF4 browser is still pending: helper still exiting";
    await act(async () => {
      releaseDismiss?.({ kind: "error", code: "browser-cleanup-pending", message: cleanupMsg });
    });
    await dismissPromise;

    const banner = page.querySelector<HTMLElement>(".browser-auth-banner");
    expect(banner?.getAttribute("role")).toBe("alert");
    expect(banner?.textContent).toContain(cleanupMsg);
    expect(banner?.textContent).not.toContain("Not dismissed");

    // Owner can explicitly dismiss the persistent warning banner cleanly.
    await press(button(banner, "Dismiss"));
    expect(page.querySelector(".browser-auth-banner")).toBeNull();
  });
});
