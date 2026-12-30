// @vitest-environment jsdom
// This host's shared CF4 browser in the window itself. The top bar has no button for it: what the
// browser waits for its owner to do, and a sign-in an agent waits for, stand in For You, on
// whichever project of the host is looked at, with what to do about each directly on the item (no
// intermediate dialog or Settings trip), plus the remote view on a host with no screen. Manual
// profile maintenance lives in Settings → Capabilities (`capabilities.test.tsx`). What the panel
// and the remote view do by themselves is told in `browserAuth.test.tsx`.

import { StrictMode, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../../bindings/BoardView";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";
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
  "browserAuthStop",
  "browserAuthClear",
  "browserLoginDone",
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
    isConsensusCoordinator: false,
    inConsensus: false,
    switchingTo: null,
    atRest: false,
    note: null,
    availability: { state: "available" as const },
    tier: null,
    terminals: [{ task: null, paneId, running: true, status: { state: "idle" }, held: null }],
  };
};
const boardOf = (project: ProjectView): BoardView => ({ project, members: [chiefOf(project)], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 1 });

const HOST_NOTICE =
  "The CF4 browser and its saved logins are shared by all projects on this host. ConsensFlow gives agents only the tabs they opened themselves, never yours. This is not operating-system isolation: other programs running as your user could still read the browser's profile or see its window. ConsensFlow asks for access once each time this browser starts, and again when you choose Connect. Refuse any other request.";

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

/** Whether the host's Chrome runs in a state, where a test does not say otherwise. */
const runs = (state: BrowserAuthState) => state !== "idle" && state !== "stopped";

/** A host whose browser is connected, with SIGN_IN's page in front of its owner. */
const READY = { state: "ready", pendingLoginRequests: [SIGN_IN] } satisfies Partial<BrowserAuthSessionView>;

/** A snapshot of the host's browser as it stamped it, with the sign-ins it then waited for. */
const stamped = (updatedAtMs: number, pending: BrowserLoginRequestView[] = [], extra: Partial<BrowserAuthSessionView> = {}): BrowserAuthSessionView => ({
  state: "idle",
  browserRunning: runs(extra.state ?? "idle"),
  interactiveViewerAvailable: false,
  viewerTokenActive: false,
  updatedAtMs,
  ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}),
  ...extra,
});

/**
 * A host with two projects, each with a Chief at work, and one host-shared CF4 browser.
 * `screen` controls whether it is a desktop host (`"desktop"`, default) or headless Linux (`"headless"`).
 */
function windowHost(
  screen: "desktop" | "headless" = "desktop",
  browser: Partial<BrowserAuthSessionView> = {},
) {
  const isHeadless = screen === "headless";
  const hostInfo = { hostId: "h1", bootId: "b1", os: isHeadless ? "linux" : "macos", arch: "x86_64", hostname: "box", homeDir: "/home/demo", pathSep: "/", capabilities: ["update-readiness", "member-mcp"] };
  const connected = (since: number, health?: HostHealth): LinkState => ({ kind: "connected", hostVersion: "4.0.0-alpha.39", since, host: hostInfo, ...(health ? { health } : {}) });
  let linkState = connected(1);
  let projects = [PANTRY, QUILL];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const sent: BrowserRequest[] = [];
  const attached: Record<string, number> = {};
  const detached: Record<string, number> = {};
  let session: BrowserAuthSessionView = {
    state: "idle",
    browserRunning: runs(browser.state ?? "idle"),
    interactiveViewerAvailable: isHeadless,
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
  /** The browser comes to another state, with or without the sign-ins it waited for: said to every listener. */
  const becomes = (change: Partial<BrowserAuthSessionView>, pending: BrowserLoginRequestView[] = session.pendingLoginRequests ?? []) => {
    const { pendingLoginRequests: _, ...rest } = session;
    const running = change.state === undefined ? rest.browserRunning : runs(change.state);
    session = {
      ...rest,
      browserRunning: running,
      viewerTokenActive: running && rest.viewerTokenActive,
      ...change,
      updatedAtMs: session.updatedAtMs + 1,
      ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}),
    };
    queueMicrotask(() => act(() => say({ event: "browserAuthChanged", session })));
  };
  /** Without the sign-in of `id`: whoever waited for it is told. */
  const without = (id: string) => (session.pendingLoginRequests ?? []).filter((one) => one.id !== id);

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
            nativeMemoryEnabled: false,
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
      // Nobody has to click Allow in this Chrome: opened or connected, it is the agents' at once.
      case "browserAuthOpen":
        becomes(
          { state: "ready" },
          (session.pendingLoginRequests ?? []).map((one) => {
            const { openError: _, ...rest } = one;
            return one.id === req.request_id ? rest : one;
          }),
        );
        break;
      case "browserAuthStop":
        becomes({ state: "stopped" });
        break;
      case "browserAuthClear":
        becomes({ state: "idle" }, []);
        break;
      case "browserLoginDone":
      case "browserLoginDismiss":
        becomes({}, without(req.request_id));
        break;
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
    unanswering: (since: number) => connected(since, { status: "unreachable", missedPongs: 3, lastSeenMs: 0 }),
    /** What was asked of the CF4 browser itself: not what the host is set to, which the window reads for Computer Use. */
    ofBrowser: () => sent.filter((one) => one.op !== "hostCapabilitiesGet"),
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
    push: async (change: Partial<BrowserAuthSessionView>, pending?: BrowserLoginRequestView[]) => {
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
const stepOf = (page: ParentNode) => page.querySelector<HTMLElement>('.foryou .strip[data-kind="browser-step"]');
const buttonsOf = (within: ParentNode | null | undefined) => [...(within?.querySelectorAll("button") ?? [])].map((one) => one.textContent);
const saidOf = (page: ParentNode) => page.querySelector(".status-text")?.textContent;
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
  it("has no Browser button", async () => {
    const page = await mount(<App link={windowHost().link} />);
    const words = barWords(page);
    expect(words).not.toContain("Browser");
    expect(words.slice(words.indexOf("Specs"), words.indexOf("Specs") + 4)).toEqual(["Specs", "Memory", "Routines", "Settings"]);
    expect(page.querySelector(".command-bar")?.textContent).not.toMatch(/browser/i);
  });
});

describe("what the window knows of the host's CF4 browser", () => {
  it("reads it once when the host is reached, and asks nothing else about it until it is asked for", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(dialogOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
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
    expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);
  });

  it("shows no sign-in while the host is not reached, reads it again on each reach, and starts from nothing on another connection", async () => {
    const host = windowHost("desktop", READY);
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
    expect(host.ofBrowser().every((one) => one.op === "browserAuthStatus")).toBe(true);
  });

  it("takes no answer asked for on an earlier reach of the host, while the host is gone or once it is back", async () => {
    const gone: LinkState = { kind: "noHost", why: "connection lost", reason: "error" };
    const host = windowHost("desktop", READY);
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

    host.answerOnce("browserLoginDone", stamped(9_001, [], { state: "ready" }));
    const landDone = host.hold("browserLoginDone");
    await press(button(stripOf(page), "Done"));
    await host.become(gone);
    await host.become(host.connected(6));
    landDone();
    await settle();
    expect(shown()).toEqual(["login-1"]);
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);
  });

  it("takes what the host says on a new reach whatever its stamp: a snapshot is older only than one of the same reach", async () => {
    const host = windowHost("desktop", READY);
    const page = await mount(<App link={host.link} />);
    await host.late(stamped(9_000, [SIGN_IN, OTHER_SIGN_IN]));
    expect(stripsOf(page)).toHaveLength(2);
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    await host.become(host.connected(2));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);
  });

  it("shows no sign-in of a machine the window is leaving, and reads it again where the machine was not left after all", async () => {
    const host = windowHost("desktop", READY);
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
    const host = windowHost("desktop", READY);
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

    await host.late(stamped(21, [SIGN_IN], { state: "ready" }));
    await host.late(stamped(21, [SIGN_IN], { state: "ready" }));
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

/** What For You says while the browser waits for its owner, and what it offers. */
const STEPS: Array<[state: BrowserAuthState, words: string, buttons: string[]]> = [
  [
    "awaitingSetup",
    "Set up the CF4 browser on Local, once. Follow the four steps in the window with the violet frame. Change this setting only there, never in your own Chrome.",
    ["Copy address", "Show browser", "Not now"],
  ],
  [
    "awaitingAllow",
    "Let agents use the CF4 browser on Local. Chrome asks “Allow remote debugging?” in the window with the violet frame. Click Allow. It asks once each time this browser starts, and again when you choose Connect. Refuse it at any other time.",
    ["Show browser", "Not now"],
  ],
  ["disconnected", "The CF4 browser on Local is open, but agents cannot use it. Connect makes Chrome ask once more.", ["Connect", "Stop"]],
];

describe("the For You card of a browser that waits for its owner", () => {
  it.each(STEPS)("in %s stands there, and is counted, with nobody waiting for a sign-in", async (state, words, buttons) => {
    const host = windowHost("desktop", { state });
    const page = await mount(<App link={host.link} />);
    expect(stepOf(page)?.dataset.step).toBe(state);
    expect(stepOf(page)?.querySelector(".strip-title")?.textContent).toBe(words);
    expect(buttonsOf(stepOf(page))).toEqual(buttons);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("1 waiting");
    // The host's, not a project's: it stands on each of them.
    await press(projectCard(page, "quill"));
    expect(stepOf(page)?.dataset.step).toBe(state);
    expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);
  });

  it.each(STEPS)("in %s is one, first, however many sign-ins wait, and each is counted", async (state) => {
    const page = await mount(<App link={windowHost("desktop", { state, pendingLoginRequests: [SIGN_IN, OTHER_SIGN_IN] }).link} />);
    expect([...page.querySelectorAll<HTMLElement>(".foryou .strip")].map((one) => one.dataset.kind)).toEqual(["browser-step", "login-request", "login-request"]);
    expect(waitingSaid(page)).toBe("3 waiting");
  });

  it.each<BrowserAuthState>(["idle", "starting", "ready", "stopped"])("is not there in %s, where nothing is asked of the owner", async (state) => {
    const page = await mount(<App link={windowHost("desktop", { state }).link} />);
    expect(stepOf(page)).toBeNull();
    expect(waitingSaid(page)).toBe("Nothing waiting");
  });

  it("comes, changes and goes as the host tells of its browser, with nothing read again", async () => {
    const host = windowHost("desktop", { state: "starting" });
    const page = await mount(<App link={host.link} />);
    for (const [state] of STEPS) {
      await host.push({ state });
      expect(stepOf(page)?.dataset.step).toBe(state);
      expect(waitingSaid(page)).toBe("1 waiting");
    }
    await host.push({ state: "ready" });
    expect(stepOf(page)).toBeNull();
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);
  });

  it.each(STEPS)("in %s opens or connects the browser for no sign-in in particular", async (state, _words, buttons) => {
    const host = windowHost("desktop", { state });
    const page = await mount(<App link={host.link} />);
    const letGo = host.hold("browserAuthOpen");
    await press(button(stepOf(page), buttons.at(-2) ?? ""));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen" }]);
    expect(button(stepOf(page), state === "disconnected" ? "Connecting…" : "Opening…")?.disabled).toBe(true);
    expect(button(stepOf(page), buttons.at(-1) ?? "")?.disabled).toBe(true);
    letGo();
    await settle();
    expect(stepOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
    expect(saidOf(page)).toBe("CF4 browser shown on Local.");
  });

  it.each(STEPS)("in %s stops the browser at its last button, and keeps the sign-ins that wait", async (state, _words, buttons) => {
    const host = windowHost("desktop", { state, pendingLoginRequests: [SIGN_IN] });
    const page = await mount(<App link={host.link} />);
    await press(button(stepOf(page), buttons.at(-1) ?? ""));
    expect(host.of("browserAuthStop")).toEqual([{ op: "browserAuthStop" }]);
    expect(stepOf(page)).toBeNull();
    expect(stripsOf(page)).toHaveLength(1);
    expect(button(stripOf(page), "Open browser")).toBeDefined();
    expect(saidOf(page)).toBe("CF4 browser stopped on Local. The saved profile is kept.");
  });

  it("says why the host did not do it, and lets it be tried again", async () => {
    const host = windowHost("desktop", { state: "disconnected" });
    const page = await mount(<App link={host.link} />);
    host.refuseNext("browserAuthOpen", "The CF4 browser is open outside ConsensFlow. Quit that window once, then try again.", "profile-locked");
    await press(button(stepOf(page), "Connect"));
    expect(stepOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("The CF4 browser is open outside ConsensFlow. Quit that window once, then try again.");
    await press(button(stepOf(page), "Connect"));
    expect(stepOf(page)).toBeNull();
    expect(host.of("browserAuthOpen")).toHaveLength(2);
  });

  it("copies the address of the setup, and asks the host nothing for it", async () => {
    const copied: string[] = [];
    vi.stubGlobal("navigator", Object.assign(Object.create(navigator), { clipboard: { writeText: async (text: string) => void copied.push(text) } }));
    try {
      const host = windowHost("desktop", { state: "awaitingSetup" });
      const page = await mount(<App link={host.link} />);
      await press(button(stepOf(page), "Copy address"));
      expect(copied).toEqual(["chrome://inspect/#remote-debugging"]);
      expect(button(stepOf(page), "Copied")).toBeDefined();
      expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("is gone while the host is not reached", async () => {
    const host = windowHost("desktop", { state: "awaitingAllow" });
    const page = await mount(<App link={host.link} />);
    expect(stepOf(page)).not.toBeNull();
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    expect(stepOf(page)).toBeNull();
    expect(waitingSaid(page)).toBe("Nothing waiting");
  });
});

describe("the For You sign-in item", () => {
  it("displays safe origin+path (never query/fragment), deduplicated agents & reasons, host, plain-language notice, and what to do", async () => {
    const host = windowHost("desktop", { ...READY, sameUserNotice: HOST_NOTICE });
    const page = await mount(<App link={host.link} />);
    const strip = stripOf(page);
    expect(strip?.className).toBe("strip");
    expect(strip?.dataset.request).toBe("login-1");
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
    const page = await mount(<App link={windowHost("desktop", { state: "idle", pendingLoginRequests: [request] }).link} />);
    const strip = stripOf(page);
    expect(strip?.querySelector(".strip-route")?.textContent).toBe("CF4 browser on Local");
    expect(strip?.querySelector(".login-site")?.textContent).toBe("Sign in to https://accounts.example.com");
    expect(strip?.querySelector(".login-who")?.textContent).toBe("Asked by @w1 (pantry), @w3 (T-6 · pantry): Needs the supplier portal.");
    const notice = strip?.querySelector(".login-notice")?.textContent ?? "";
    expect(notice).toContain("shared by all projects on Local");
    expect(notice).toContain("only the tabs they opened themselves, never yours");
    expect(notice).toContain("This is not operating-system isolation");
  });

  it.each<[BrowserAuthState, string[]]>([
    ["idle", ["Open browser", "Dismiss"]],
    ["starting", ["Show browser", "Dismiss"]],
    ["awaitingSetup", ["Show browser", "Dismiss"]],
    ["awaitingAllow", ["Show browser", "Dismiss"]],
    ["ready", ["Show browser", "Done", "Dismiss"]],
    ["disconnected", ["Connect", "Dismiss"]],
    ["stopped", ["Open browser", "Dismiss"]],
  ])("in %s offers %j, and asks for the page of this request", async (state, buttons) => {
    const host = windowHost("desktop", { state, pendingLoginRequests: [SIGN_IN, OTHER_SIGN_IN] });
    const page = await mount(<App link={host.link} />);
    const strip = stripOf(page, "login-2");
    expect(buttonsOf(strip)).toEqual(buttons);
    expect([...(strip?.querySelectorAll("button") ?? [])].map((one) => [one.className, one.disabled])).toEqual(buttons.map((_, nth) => [nth === 0 ? "primary-button" : "quiet-button", false]));

    await press(button(strip, buttons[0] ?? ""));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", request_id: "login-2" }]);
    // Never opens BrowserAuthDialog, Settings, or remote viewer on desktop.
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
    expect(saidOf(page)).toBe("CF4 browser shown on box. Sign in there, then click Done.");
    expect(document.body.innerHTML).not.toMatch(/continue=|s3cret|step-2|secret=/);
  });

  it("says only that the browser opens where the sign-in page is not there yet", async () => {
    const host = windowHost("desktop", { state: "disconnected", pendingLoginRequests: [SIGN_IN] });
    const page = await mount(<App link={host.link} />);
    host.answerOnce("browserAuthOpen", stamped(50, [SIGN_IN], { state: "starting" }));
    await press(button(stripOf(page), "Connect"));
    expect(saidOf(page)).toBe("The CF4 browser is opening on box.");
    expect(button(stripOf(page), "Done")).toBeUndefined();
  });

  it("stands on every project of the host, and goes automatically when cleared elsewhere", async () => {
    const host = windowHost("desktop", READY);
    const page = await mount(<App link={host.link} />);
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Pantry");
    expect(stripsOf(page)).toHaveLength(1);
    await press(projectCard(page, "quill"));
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Quill");
    expect(stripOf(page)?.querySelector(".login-who")?.textContent).toContain("@w1 (T-4 · pantry), @w2 (T-9 · ledger)");
    expect(host.ofBrowser()).toEqual([{ op: "browserAuthStatus" }]);

    // Profile cleared from elsewhere: item disappears without re-reading.
    await act(async () => void (await host.link.request({ op: "browserAuthClear" })));
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);
  });

  it("single-click Done sends browserLoginDone for its own request, shows Finishing… while in flight, clears only that item, and leaves the browser open", async () => {
    const host = windowHost("desktop", { state: "ready", pendingLoginRequests: [SIGN_IN, OTHER_SIGN_IN] });
    const page = await mount(<App link={host.link} />);
    const letGo = host.hold("browserLoginDone");

    await press(button(stripOf(page, "login-1"), "Done"));
    expect(host.of("browserLoginDone")).toEqual([{ op: "browserLoginDone", request_id: "login-1" }]);
    const finishing = button(stripOf(page, "login-1"), "Finishing…");
    expect(finishing?.disabled).toBe(true);
    expect(button(stripOf(page, "login-1"), "Show browser")?.disabled).toBe(true);
    expect(button(stripOf(page, "login-1"), "Dismiss")?.disabled).toBe(true);
    // The other request is not held for it.
    expect(button(stripOf(page, "login-2"), "Done")?.disabled).toBe(false);
    // Second click while in flight is ignored.
    await act(async () => finishing?.click());
    expect(host.of("browserLoginDone")).toHaveLength(1);

    letGo();
    await settle();
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-2"]);
    expect(waitingSaid(page)).toBe("1 waiting");
    expect(button(stripOf(page), "Done")).toBeDefined();
    expect(host.of("browserAuthStop")).toEqual([]);
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(saidOf(page)).toBe("Sign-in done: the agents waiting for https://accounts.example.com are told.");
  });

  it("says why Done was refused on the item, and takes Done away once agents cannot use the browser", async () => {
    const host = windowHost("desktop", READY);
    const page = await mount(<App link={host.link} />);
    host.refuseNext("browserLoginDone", "Agents cannot use the CF4 browser yet. Connect it first, then choose Done.", "browser-not-connected");

    await press(button(stripOf(page), "Done"));
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("Agents cannot use the CF4 browser yet. Connect it first, then choose Done.");
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);

    await host.push({ state: "disconnected" });
    expect(button(stripOf(page), "Done")).toBeUndefined();
    await press(button(stripOf(page), "Connect"));
    await press(button(stripOf(page), "Done"));
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserLoginDone")).toHaveLength(2);
  });

  it("Dismiss sends browserLoginDismiss, disables actions while in flight, removes the item cleanly without opening any dialog, and reports refusals", async () => {
    const host = windowHost("desktop", READY);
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
    expect(host.of("browserLoginDismiss")).toEqual([
      { op: "browserLoginDismiss", request_id: "login-1" },
      { op: "browserLoginDismiss", request_id: "login-1" },
    ]);

    letGo();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(host.of("browserAuthStop")).toEqual([]);
    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(saidOf(page)).toBe("Dismissed sign-in request for https://accounts.example.com.");
  });

  it("surfaces request.openError on the item, and what a retry says instead of it", async () => {
    const install = "Install Google Chrome on this host to use signed-in pages.";
    const host = windowHost("desktop", { state: "idle", pendingLoginRequests: [{ ...SIGN_IN, openError: install }] });
    const page = await mount(<App link={host.link} />);
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe(install);

    const update = "Update Google Chrome on this host to version 144 or newer.";
    host.refuseNext("browserAuthOpen", update, "browser-unavailable");
    await press(button(stripOf(page), "Open browser"));
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe(update);

    await press(button(stripOf(page), "Open browser"));
    expect(host.of("browserAuthOpen")).toHaveLength(2);
    expect(stripOf(page)?.querySelector('[role="alert"]')).toBeNull();
    expect(button(stripOf(page), "Done")).toBeDefined();
  });

  it("shows another agent that joins a request on the same item", async () => {
    const host = windowHost("desktop", READY);
    const page = await mount(<App link={host.link} />);
    await host.waitsFor([
      {
        ...SIGN_IN,
        requesters: [
          ...SIGN_IN.requesters,
          { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal." },
          { projectId: 3, projectSlug: "quill", member: "w4", taskId: "T-12", reason: "Needs order history." },
        ],
      },
    ]);
    expect(stripsOf(page)).toHaveLength(1);
    expect(stripOf(page)?.querySelector(".login-who")?.textContent).toBe(
      "Asked by @w1 (T-4 · pantry), @w2 (T-9 · ledger), @w4 (T-12 · quill): Needs the supplier portal. · Needs the billing dashboard. · Needs order history.",
    );
  });
});

describe("the remote view on a host with no screen", () => {
  it("opens by itself once for a sign-in that waits (StrictMode-safe), never opens BrowserAuthDialog, and returns to For You on close with the browser still open", async () => {
    const host = windowHost("headless", READY);
    const page = await mount(
      <StrictMode>
        <App link={host.link} />
      </StrictMode>,
    );
    const terminal = terminalOf(page);
    expect(terminal).not.toBeNull();
    const attachedBefore = { ...host.attached };
    const detachedBefore = { ...host.detached };

    expect(dialogOf(page)).toBeNull();
    expect(settingsOf(page)).toBeNull();
    expect(viewerOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser, remote view");
    expect(viewerOf(page)?.querySelector(".browser-host")?.textContent).toBe("Host: Local");
    expect(host.of("browserAuthOpen")).toEqual([]);
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(host.of("browserViewerStop")).toEqual([]);

    // Closing the view closes nothing else, and it does not open by itself again.
    await escapeViewer(page);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(host.of("browserAuthStop")).toEqual([]);
    expect(stripsOf(page)).toHaveLength(1);
    expect(button(stripOf(page), "Done")?.disabled).toBe(false);

    // Even if another requester merges into the same request ID, viewer stays closed until user asks for it.
    await host.waitsFor([{ ...SIGN_IN, requesters: [...SIGN_IN.requesters, { projectId: 2, projectSlug: "quill", member: "w4", taskId: "T-12", reason: "Also needs portal." }] }]);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await press(button(stripOf(page), "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", request_id: "login-1" }]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(2);
    expect(saidOf(page)).toBe("CF4 browser shown on box. Sign in in the remote viewer, then click Done.");

    await escapeViewer(page);
    await press(button(stripOf(page), "Done"));
    expect(host.of("browserLoginDone")).toEqual([{ op: "browserLoginDone", request_id: "login-1" }]);
    expect(stripsOf(page)).toEqual([]);
    expect(viewerOf(page)).toBeNull();

    // Chief's terminal remained mounted and untouched throughout.
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual(attachedBefore);
    expect(host.detached).toEqual(detachedBefore);
  });

  it("is not interrupted by a second sign-in or a removed project, does not come back for what waited while it was open, and opens once for a request after that", async () => {
    const host = windowHost("headless", READY);
    const page = await mount(<App link={host.link} />);
    const terminal = terminalOf(page);
    expect(viewerOf(page)).not.toBeNull();

    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    await host.remove("quill");
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);
    expect(host.of("browserViewerStop")).toEqual([]);

    // Its card is what is left of the second one: closing the view is not answered with another.
    await escapeViewer(page);
    expect(viewerOf(page)).toBeNull();
    await press(button(stripOf(page, "login-1"), "Done"));
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await host.waitsFor([OTHER_SIGN_IN, { ...SIGN_IN, id: "login-3", createdAtMs: 3 }]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(2);
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });
    expect(host.detached).toEqual({});
  });

  it("does not open by itself while the browser does not run, and does once it runs", async () => {
    const host = windowHost("headless", { state: "idle", pendingLoginRequests: [{ ...SIGN_IN, openError: "Xvnc display busy; retry." }] });
    const page = await mount(<App link={host.link} />);
    expect(viewerOf(page)).toBeNull();
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("Xvnc display busy; retry.");

    await press(button(stripOf(page), "Open browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", request_id: "login-1" }]);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(dialogOf(page)).toBeNull();
  });

  it("does not open by itself for a browser that only waits for its owner, and shows it from the card", async () => {
    const host = windowHost("headless", { state: "awaitingSetup" });
    const page = await mount(<App link={host.link} />);
    expect(viewerOf(page)).toBeNull();
    host.answerOnce("browserAuthOpen", stamped(50, [], { state: "awaitingSetup", interactiveViewerAvailable: true }));
    await press(button(stepOf(page), "Show browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen" }]);
    expect(viewerOf(page)).not.toBeNull();
    // Set up, allowed and connected in that one view.
    for (const [nth, state] of (["awaitingAllow", "disconnected", "ready"] as const).entries()) {
      await host.late(stamped(51 + nth, [], { state, interactiveViewerAvailable: true }));
      expect(stepOf(page)?.dataset.step).toBe(state === "ready" ? undefined : state);
      expect(viewerOf(page)).not.toBeNull();
    }
    expect(host.of("browserViewerStart")).toHaveLength(1);
  });

  it("goes at once when the host is gone or its browser ended, and is not reopened by itself for a request it opened for", async () => {
    const host = windowHost("headless", READY);
    const page = await mount(<App link={host.link} />);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    expect(viewerOf(page)).toBeNull();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);

    await host.become(host.connected(2));
    expect(stripsOf(page)).toHaveLength(1);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await press(button(stripOf(page), "Show browser"));
    expect(viewerOf(page)).not.toBeNull();
    await host.push({ state: "stopped" }, []);
    expect(viewerOf(page)).toBeNull();
    expect(stripsOf(page)).toEqual([]);
  });
});

describe("Settings manual CF4 browser maintenance", () => {
  it("keeps discreet Settings -> Capabilities -> Open CF4 browser and Clear saved profile intact", async () => {
    const host = windowHost("desktop", { state: "idle", pendingLoginRequests: [SIGN_IN] });
    const page = await mount(<App link={host.link} />);
    await press(page.querySelector<HTMLButtonElement>('button[aria-label="App settings"], .command-bar button[title="App settings"]'));
    const capTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((one) => one.textContent?.trim() === "Capabilities");
    await press(capTab);
    await press(button(page, "Open CF4 browser"));

    const browser = dialogOf(page);
    expect(browser?.open).toBe(true);
    expect(browser?.querySelector("h2")?.textContent).toBe("CF4 browser");
    expect(button(browser, "Open browser")).toBeDefined();
    expect(button(browser, "Clear saved profile")).toBeDefined();
  });

  it("says in the window that a stopped browser has not ended yet: its card is gone by then", async () => {
    const host = windowHost("desktop", { state: "awaitingAllow" });
    const cleanupMsg = "browser stop cleanup pending: helper still exiting";
    const release = host.hold("browserAuthStop");
    host.refuseNext("browserAuthStop", cleanupMsg, "browser-cleanup-pending");

    const page = await mount(<App link={host.link} />);
    await press(button(stepOf(page), "Not now"));
    await host.push({ state: "stopped", browserRunning: true });
    expect(stepOf(page)).toBeNull();
    release();
    await settle();
    const banner = () => page.querySelector<HTMLElement>(".browser-auth-banner");
    expect(banner()?.getAttribute("role")).toBe("alert");
    expect(banner()?.textContent).toContain(cleanupMsg);

    // Gone by itself once the browser has ended.
    await host.push({ browserRunning: false });
    expect(banner()).toBeNull();
  });

  it("lets that warning be dismissed", async () => {
    const host = windowHost("desktop", { state: "disconnected" });
    host.refuseNext("browserAuthStop", "browser stop cleanup pending: helper still exiting", "browser-cleanup-pending");
    const page = await mount(<App link={host.link} />);
    await press(button(stepOf(page), "Stop"));
    const banner = page.querySelector<HTMLElement>(".browser-auth-banner");
    expect(banner).not.toBeNull();
    // Said once: not on the card as well.
    expect(stepOf(page)?.querySelector('[role="alert"]')).toBeNull();
    await press(button(banner, "Dismiss"));
    expect(page.querySelector(".browser-auth-banner")).toBeNull();
  });
});
