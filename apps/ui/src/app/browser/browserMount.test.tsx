// @vitest-environment jsdom
// This host's shared CF4 browser in the window itself. The top bar has no button for it: a
// sign-in an agent waits for stands in For You, on whichever project of the host is looked at,
// with Open browser (the host-scoped dialog, opened on the page asked for) and Dismiss. The way
// to the browser with nothing asked for is in Settings → Capabilities (`capabilities.test.tsx`).
// What the panel and the remote view do by themselves is told in `browserAuth.test.tsx`.

import { act } from "react";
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

async function fill(input: HTMLInputElement | null | undefined, text: string): Promise<void> {
  expect(input).toBeTruthy();
  await act(async () => {
    if (input) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, text);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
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
    backupOf: null,
    tier: null,
    terminals: [{ task: null, paneId, running: true, status: { state: "idle" }, held: null }],
  };
};
const boardOf = (project: ProjectView): BoardView => ({ project, members: [chiefOf(project)], tasks: [], unreadForYou: 0, change: 1 });

const BROWSER_HOST = ["browser-use", "host-capabilities"];

/** A sign-in two agents wait for, one of them in a project that is not on this window's list. */
const SIGN_IN: BrowserLoginRequestView = {
  id: "login-1",
  hostLabel: "box",
  origin: "https://accounts.example.com",
  url: "https://accounts.example.com/signin?continue=billing&token=s3cret",
  requesters: [
    { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal." },
    { projectId: 9, projectSlug: "ledger", member: "w2", taskId: "T-9", reason: "Needs the billing dashboard." },
  ],
  createdAtMs: 1,
  expiresAtMs: 900_001,
};
/** As much of the page asked for as is shown. */
const SIGN_IN_SHOWN = "https://accounts.example.com/signin";
const OTHER_SIGN_IN: BrowserLoginRequestView = { ...SIGN_IN, id: "login-2", origin: "https://mail.example.org", url: "https://mail.example.org/" };
const WAITING = { pendingLoginRequests: [SIGN_IN] } satisfies Partial<BrowserAuthSessionView>;
/** A snapshot of the host's browser as it stamped it, with the sign-ins it then waited for. */
const stamped = (updatedAtMs: number, pending: BrowserLoginRequestView[] = []): BrowserAuthSessionView => ({
  state: "idle",
  interactiveViewerAvailable: false,
  viewerTokenActive: false,
  updatedAtMs,
  ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}),
});

/**
 * A host with two projects, each with a Chief at work, and one host-shared CF4 browser: opened, it
 * waits for the owner's sign-in and offers its remote viewer, as a host with no screen does.
 * It keeps the sign-ins agents wait for until one is resumed, dismissed or cleared, and tells
 * every change of its browser to whoever listens. It says it has no screen when asked (`screen`
 * says what it answers instead), counts each terminal's attaches and detaches, and goes and
 * comes back as the test says (`become`). It can be slow to answer (`hold`), refuse (`refuseNext`),
 * and answer with, or say, a snapshot it no longer holds (`answerOnce`, `late`).
 */
function windowHost(capabilities: string[] = BROWSER_HOST, screen: "headless" | "refused" | "unreachable" = "headless", browser: Partial<BrowserAuthSessionView> = {}) {
  const hostInfo = (can: string[]) => ({ hostId: "h1", bootId: "b1", os: "linux", arch: "x86_64", hostname: "box", homeDir: "/home/demo", pathSep: "/", capabilities: can });
  const connected = (since: number, can: string[] = capabilities, health?: HostHealth): LinkState => ({ kind: "connected", hostVersion: "4.0.0-alpha.35", since, host: hostInfo(can), ...(health ? { health } : {}) });
  let linkState = connected(1);
  let projects = [PANTRY, QUILL];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const sent: BrowserRequest[] = [];
  const attached: Record<string, number> = {};
  const detached: Record<string, number> = {};
  let session: BrowserAuthSessionView = { state: "idle", interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 1, ...browser };
  let viewers = 0;
  const held = new Map<BrowserRequest["op"], Promise<void>>();
  const refusals = new Map<BrowserRequest["op"], string>();
  const scripted = new Map<BrowserRequest["op"], BrowserAuthSessionView>();
  const say = (event: HostEvent) => {
    for (const listener of eventListeners) listener(event);
  };
  /** The browser comes to another state, with or without the sign-ins it waited for: said to every listener. */
  const becomes = (change: Partial<BrowserAuthSessionView>, pending: BrowserLoginRequestView[] = session.pendingLoginRequests ?? []) => {
    const { pendingLoginRequests: _, ...rest } = session;
    session = { ...rest, ...change, updatedAtMs: session.updatedAtMs + 1, ...(pending.length > 0 ? { pendingLoginRequests: pending } : {}) };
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
    // Taken when asked, however late the answer lands.
    const snapshot = scripted.get(req.op);
    scripted.delete(req.op);
    const gate = held.get(req.op);
    if (gate) await gate;
    const why = refusals.get(req.op);
    if (why !== undefined) {
      refusals.delete(req.op);
      return { kind: "error", code: "refused", message: why };
    }
    if (snapshot !== undefined) {
      return { kind: "browserAuth", session: snapshot };
    }
    switch (req.op) {
      case "hostCapabilitiesGet":
        if (screen === "unreachable") {
          throw new Error("the host could not be reached");
        }
        return screen === "refused"
          ? { kind: "error", code: "refused", message: "capability settings are not wired on this host yet" }
          : {
              kind: "hostCapabilities",
              view: { settings: { browserUse: "consensflow", computerUse: "native", revision: 0 }, rows: [], hostPlatform: "linux/x86_64", isHeadless: true, authBrowserSupported: true },
            };
      case "browserViewerStart":
        viewers += 1;
        return { kind: "browserViewer", session: { viewerId: `v-${viewers}`, active: true, width: 1280, height: 800 } };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "browserViewerStop":
        return { kind: "browserViewerStopped" };
      case "browserAuthOpen":
        becomes({ state: "awaitingLogin", interactiveViewerAvailable: true });
        break;
      case "browserAuthResume":
        // Signed in: the agents that waited go on, and wait no more.
        becomes({ state: "authenticated", interactiveViewerAvailable: false }, []);
        break;
      case "browserAuthClear":
        // The profile goes; the browser it was kept in is the same one.
        becomes({ state: "idle", interactiveViewerAvailable: false, viewerTokenActive: false }, []);
        break;
      case "browserLoginDismiss":
        becomes({}, (session.pendingLoginRequests ?? []).filter((one) => one.id !== req.request_id));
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
    /** Connected still, and not answering: its heartbeat is lost. */
    unanswering: (since: number) => connected(since, capabilities, { status: "unreachable", missedPongs: 3, lastSeenMs: 0 }),
    /** The requests of one kind sent so far. */
    of: <Op extends BrowserRequest["op"]>(op: Op) => sent.filter((one): one is Extract<BrowserRequest, { op: Op }> => one.op === op),
    /** Holds back the host's answers to this request (sent, not applied) until the returned function is called. */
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
    refuseNext: (op: BrowserRequest["op"], why: string) => void refusals.set(op, why),
    /** The next request of this kind is answered with `snapshot`, as one taken when it was asked, on another reach or before the host changed: nothing of the host changes. */
    answerOnce: (op: BrowserRequest["op"], snapshot: BrowserAuthSessionView) => void scripted.set(op, snapshot),
    /** A word of the host's that lands as it is, whatever the host holds now: one that is late, or newer than any answer under way. */
    late: async (snapshot: BrowserAuthSessionView) => {
      act(() => say({ event: "browserAuthChanged", session: snapshot }));
      await settle();
    },
    /** The host's browser changes by itself: an agent asks for a sign-in, or one runs out. */
    waitsFor: async (pending: BrowserLoginRequestView[]) => {
      becomes({}, pending);
      await settle();
    },
    /** The link comes to another state: the host is gone, or back. */
    become: async (next: LinkState) => {
      linkState = next;
      act(() => {
        for (const listener of stateListeners) listener();
      });
      await settle();
    },
    /** A project is removed on the host, by someone else: the host says its list has changed, and no later board of it. */
    remove: async (slug: string) => {
      projects = projects.filter((one) => one.slug !== slug);
      act(() => say({ event: "boardChanged", project: slug, change: 1, listed: true }));
      await settle();
    },
  };
}

/** The machines registry, as far as the window asks it here: which connection this is. */
const machinesAt = (connectionGen: number): MachinesApi => {
  const state: MachinesState = { activeMachineId: "local", connectionGen, appVersion: "4.0.0-alpha.35", minProtocol: 24, maxProtocol: 24, machines: [] };
  const api: Pick<MachinesApi, "list" | "select"> = { list: async () => state, select: async () => state };
  return api as MachinesApi;
};

const barWords = (page: ParentNode) => [...page.querySelectorAll<HTMLButtonElement>(".command-bar button")].map((one) => one.textContent?.trim());
const button = (within: ParentNode | null | undefined, words: string) => [...(within?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((one) => one.textContent?.trim() === words);
/** The sign-ins waited for, as For You shows them. */
const stripsOf = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>('.foryou .strip[data-kind="login-request"]')];
const stripOf = (page: ParentNode) => stripsOf(page)[0] ?? null;
const waitingSaid = (page: ParentNode) => page.querySelector(".foryou-status")?.textContent;
/** The CF4 browser's own dialog: not the remote view, a dialog of its own inside it. */
const dialogOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-dialog")?.closest("dialog") ?? null;
const hostSaid = (page: ParentNode) => page.querySelector(".browser-auth .browser-host")?.textContent;
const stateSaid = (page: ParentNode) => page.querySelector(".browser-auth-state")?.textContent;
const urlOf = (page: ParentNode) => page.querySelector<HTMLInputElement>('input[name="browserAuthUrl"]');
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
  });

  it("asks a host too old for the CF4 browser nothing about it, and shows no sign-in for it", async () => {
    for (const capabilities of [[], ["host-capabilities", "native-specs"]]) {
      const host = windowHost(capabilities, "headless", WAITING);
      const page = await mount(<App link={host.link} />);
      // The project is open, and For You is as it was before there was a CF4 browser.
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
    // A second site is a second strip; the same site again is the same one, with whoever else asks.
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
    expect(waitingSaid(page)).toBe("2 waiting");
    // Run out on the host: gone here.
    await host.waitsFor([]);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
  });

  it("shows no sign-in while the host is not reached, reads it again on each reach, and starts from nothing on another connection", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} machines={machinesAt(1)} />);
    expect(stripsOf(page)).toHaveLength(1);
    // Gone, being connected to, or connected and not answering: nothing is shown that could be
    // opened or dismissed there, and it is read again when the host is back.
    const away: [LinkState, LinkState][] = [
      [{ kind: "noHost", why: "connection lost", reason: "error" }, host.connected(2)],
      [{ kind: "connecting" }, host.connected(3)],
      // Its heartbeat lost and back, with nothing missed: the same connection, and a reach of its own.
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
    // What the host says while it is not reached is not taken: what it holds is read once it is back.
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page)).toEqual([]);
    await host.become(host.connected(4));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
    // Another connection: read afresh.
    reads = host.of("browserAuthStatus").length;
    await show(<App link={host.link} machines={machinesAt(2)} />);
    expect(host.of("browserAuthStatus")).toHaveLength(reads + 1);
    expect(stripsOf(page)).toHaveLength(2);
    expect(host.sent.every((one) => one.op === "browserAuthStatus")).toBe(true);
  });

  it("takes no answer asked for on an earlier reach of the host, while the host is gone or once it is back", async () => {
    const gone: LinkState = { kind: "noHost", why: "connection lost", reason: "error" };
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    // Stamped later than anything the host says after: only the reach it was asked on tells it is old.
    const old = stamped(9_000, [SIGN_IN, OTHER_SIGN_IN]);
    const shown = () => stripsOf(page).map((one) => one.dataset.request);

    // A read answered while the host is gone.
    host.answerOnce("browserAuthStatus", old);
    let landOld = host.hold("browserAuthStatus");
    const page = await mount(<App link={host.link} />);
    await host.become(gone);
    landOld();
    await settle();
    expect(shown()).toEqual([]);
    await host.become(host.connected(2));
    expect(shown()).toEqual(["login-1"]);

    // A read answered once the host is back, after the one asked on this reach.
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

    // A Dismiss answered once the host is back: the sign-in the host still waits for stays.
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
  });

  it("takes what the host says on a new reach whatever its stamp: a snapshot is older only than one of the same reach", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await host.late(stamped(9_000, [SIGN_IN, OTHER_SIGN_IN]));
    expect(stripsOf(page)).toHaveLength(2);
    // Back with a clock behind the one it had, as a host started anew may be: what it holds now is shown.
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    await host.become(host.connected(2));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);
  });

  it("shows no sign-in of a machine the window is leaving, and reads it again where the machine was not left after all", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    // A second machine to go to, and a registry that is slow to switch, then refuses.
    let refuse = (_: Error) => undefined as void;
    const state: MachinesState = {
      activeMachineId: "local",
      connectionGen: 1,
      appVersion: "4.0.0-alpha.35",
      minProtocol: 24,
      maxProtocol: 24,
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
    // On its way to another machine: nothing of this one's is left to open or dismiss, whatever it says meanwhile.
    expect(stripsOf(page)).toEqual([]);
    await host.waitsFor([SIGN_IN, OTHER_SIGN_IN]);
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);

    // Not left after all: what the host holds now is read, and shown.
    await act(async () => refuse(new Error("the machine could not be reached")));
    await settle();
    expect(host.of("browserAuthStatus")).toHaveLength(2);
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1", "login-2"]);
  });

  it("never goes back to an older snapshot: a sign-in that is over is not shown again by an answer or an event that lands late", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    // The read is under way when the host says nothing waits any more: its answer was taken before that.
    host.answerOnce("browserAuthStatus", stamped(10, [SIGN_IN]));
    let land = host.hold("browserAuthStatus");
    const page = await mount(<App link={host.link} />);
    await host.late(stamped(20));
    land();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    // An event from before it, landing after.
    await host.late(stamped(10, [SIGN_IN]));
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");

    // What is newer is taken, and so is the same snapshot told again.
    await host.late(stamped(21, [SIGN_IN]));
    await host.late(stamped(21, [SIGN_IN]));
    expect(stripsOf(page).map((one) => one.dataset.request)).toEqual(["login-1"]);

    // A Dismiss answered with what the host held before the sign-in was resumed elsewhere.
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

describe("a sign-in an agent waits for, in For You", () => {
  it("says the site, the host, who asks and why, and is counted with what waits for you", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    const strip = stripOf(page);
    expect(strip?.className).toBe("strip");
    expect(strip?.dataset.request).toBe("login-1");
    expect(waitingSaid(page)).toBe("1 waiting");
    expect(strip?.querySelector(".strip-number")?.textContent).toBe("Login");
    // The site and the page asked for, and never the page's query: it may carry what is not to be shown.
    expect(strip?.querySelector(".login-site")?.textContent).toBe("Sign in to https://accounts.example.com/signin");
    expect(strip?.querySelector(".login-site strong")?.textContent).toBe("https://accounts.example.com");
    expect(strip?.textContent).not.toMatch(/continue=|s3cret/);
    // Who, each with its task and project, and each reason once.
    expect(strip?.querySelector(".login-who")?.textContent).toBe("Asked by @w1 (T-4 · pantry), @w2 (T-9 · ledger): Needs the supplier portal. · Needs the billing dashboard.");
    // On the host as the host names itself.
    expect(strip?.querySelector(".strip-route")?.textContent).toBe("CF4 browser on box");
    expect([...(strip?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.className])).toEqual([
      ["Open browser", "primary-button"],
      ["Dismiss", "quiet-button"],
    ]);
  });

  it("says the host as the window names it where the request names none, a requester with no task by its project, and a reason given twice once", async () => {
    const request: BrowserLoginRequestView = {
      ...SIGN_IN,
      hostLabel: "",
      url: "https://accounts.example.com/",
      requesters: [
        { projectId: 1, projectSlug: "pantry", member: "w1", reason: "Needs the supplier portal." },
        { projectId: 1, projectSlug: "pantry", member: "w3", taskId: "T-6", reason: "Needs the supplier portal." },
      ],
    };
    const page = await mount(<App link={windowHost(BROWSER_HOST, "headless", { pendingLoginRequests: [request] }).link} />);
    expect(stripOf(page)?.querySelector(".strip-route")?.textContent).toBe("CF4 browser on Local");
    // The site's front page says no more than the site.
    expect(stripOf(page)?.querySelector(".login-site")?.textContent).toBe("Sign in to https://accounts.example.com");
    expect(stripOf(page)?.querySelector(".login-who")?.textContent).toBe("Asked by @w1 (pantry), @w3 (T-6 · pantry): Needs the supplier portal.");
  });

  it("stands on every project of the host, whichever one the agents that ask are in", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Pantry");
    expect(stripsOf(page)).toHaveLength(1);
    await press(projectCard(page, "quill"));
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Quill");
    // Nobody in Quill asks: the browser is the host's, and so is the wait.
    expect(stripOf(page)?.querySelector(".login-who")?.textContent).toContain("@w1 (T-4 · pantry), @w2 (T-9 · ledger)");
    expect(waitingSaid(page)).toBe("1 waiting");
    // Looking at another project asked the host nothing more of its browser.
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
  });

  it("Open browser opens the host's CF4 browser on the page asked for, once, and the remote viewer with it where the host has no screen", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));

    const dialog = dialogOf(page);
    expect(dialog?.open).toBe(true);
    const title = dialog?.querySelector("h2");
    expect(title?.textContent).toBe("CF4 browser");
    expect(dialog?.getAttribute("aria-labelledby")).toBe(title?.id);
    // Opened on the whole page asked for, by the one press: nothing more to type or press.
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url }]);
    // Shown by its site and path alone: its query may carry what is not to be shown, in the window or in its markup.
    expect(urlOf(page)?.value).toBe(SIGN_IN_SHOWN);
    expect(document.body.innerHTML).not.toMatch(/continue=|token|s3cret/);
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    expect(page.querySelector(".status-text")?.textContent).toBe("CF4 browser opened on Local. Sign in, then resume the agent.");
    // The host has no screen, and says so: the remote viewer is there to sign in through.
    expect(host.of("hostCapabilitiesGet")).toHaveLength(1);
    expect(hostSaid(page)).toBe("Host: Local (no screen)");
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(viewerOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser, remote view");
    expect(viewerOf(page)?.querySelector(".browser-host")?.textContent).toBe("Host: Local");
    // Opened, not read: the window's one read when the host was reached is all there was.
    expect(host.of("browserAuthStatus")).toHaveLength(1);
    // The agents still wait: the strip stays until the sign-in is resumed, or refused.
    expect(stripsOf(page)).toHaveLength(1);
  });

  it("opens no remote viewer by itself where the host shows the browser on its own screen", async () => {
    const host = windowHost(["browser-use"], "headless", WAITING);
    const request = host.link.request;
    // A host at its screen: opened, the browser is on it, and there is no viewer to offer.
    host.link.request = async (req) => {
      const answer = await request(req);
      return answer.kind === "browserAuth" ? { ...answer, session: { ...answer.session, interactiveViewerAvailable: false } } : answer;
    };
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN.url }]);
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
    // It cannot say whether it has a screen, and is not asked: a screen is taken for granted.
    expect(host.of("hostCapabilitiesGet")).toEqual([]);
    expect(hostSaid(page)).toBe("Host: Local");
  });

  it("shows the browser at once where the host does not say whether it has a screen", async () => {
    for (const screen of ["refused", "unreachable"] as const) {
      const host = windowHost(BROWSER_HOST, screen, WAITING);
      const page = await mount(<App link={host.link} />);
      await press(button(stripOf(page), "Open browser"));
      expect(host.of("hostCapabilitiesGet")).toHaveLength(1);
      expect(host.of("browserAuthOpen")).toHaveLength(1);
      expect(hostSaid(page)).toBe("Host: Local");
      expect(stateSaid(page)).toBe("Awaiting sign-in");
      expect(dialogOf(page)?.querySelector('[role="alert"]')).toBeNull();
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("goes when the sign-in is resumed, as the host says, and the agents go on", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    await escapeViewer(page);
    await press(button(dialogOf(page), "Resume agent"));
    expect(host.of("browserAuthResume")).toEqual([{ op: "browserAuthResume" }]);
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    expect(stateSaid(page)).toBe("Authenticated");
  });

  it("goes when the saved profile is cleared from Settings or anywhere else: told by the host, not asked for", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    expect(stripsOf(page)).toHaveLength(1);
    // Cleared by another window on the same host.
    await act(async () => void (await host.link.request({ op: "browserAuthClear" })));
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserAuthStatus")).toHaveLength(1);
  });

  it("Dismiss tells the host there will be no sign-in, takes no second press meanwhile, and the strip goes with the host's answer", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    const letGo = host.hold("browserLoginDismiss");
    await press(button(stripOf(page), "Dismiss"));
    expect(host.of("browserLoginDismiss")).toEqual([{ op: "browserLoginDismiss", request_id: "login-1" }]);
    const waiting = button(stripOf(page), "Dismissing…");
    expect(waiting?.disabled).toBe(true);
    expect(button(stripOf(page), "Open browser")?.disabled).toBe(true);
    await act(async () => waiting?.click());
    expect(host.of("browserLoginDismiss")).toHaveLength(1);

    letGo();
    await settle();
    expect(stripsOf(page)).toEqual([]);
    expect(waitingSaid(page)).toBe("Nothing waiting");
    // Nothing was opened, and nothing read again for it.
    expect(dialogOf(page)).toBeNull();
    expect(host.sent.map((one) => one.op)).toEqual(["browserAuthStatus", "browserLoginDismiss"]);
  });

  it("says why the host did not dismiss it, and keeps it to be dismissed again", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    host.refuseNext("browserLoginDismiss", "the browser is being cleared");
    await press(button(stripOf(page), "Dismiss"));
    expect(stripOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("Not dismissed: the browser is being cleared");
    expect(button(stripOf(page), "Dismiss")?.disabled).toBe(false);
    expect(button(stripOf(page), "Open browser")?.disabled).toBe(false);
    await press(button(stripOf(page), "Dismiss"));
    expect(stripsOf(page)).toEqual([]);
    expect(host.of("browserLoginDismiss")).toHaveLength(2);
  });
});

describe("the CF4 browser's dialog over the window", () => {
  it("says which browser signed-in sessions run in, as the host tells it: Chrome for Testing as a warning, the vendor's own plainly", async () => {
    const notice = "Using Chrome for Testing (trusted content only; no vendor auto-updates). Install a signed production browser (Chrome, Edge, or Brave) on this host for general real-account browsing.";
    const host = windowHost(BROWSER_HOST, "headless", { ...WAITING, persistentBrowserKind: "cftTrustedOnly", persistentBrowserLabel: "Chrome for Testing", persistentBrowserNotice: notice });
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    await escapeViewer(page);
    const said = () => dialogOf(page)?.querySelector<HTMLElement>(".browser-auth .persistent-browser");
    expect(said()?.dataset.kind).toBe("cftTrustedOnly");
    expect(said()?.dataset.tone).toBe("warn");
    expect(said()?.textContent).toBe(`Chrome for Testing: trusted content only. ${notice}`);
    // Beside the same-user notice, which stays, while the owner signs in.
    expect(dialogOf(page)?.querySelector(".browser-auth-notice")?.textContent).toContain("shared across projects on Local");
    expect(stateSaid(page)).toBe("Awaiting sign-in");

    act(() => root?.unmount());
    document.body.replaceChildren();
    const vendor = windowHost(BROWSER_HOST, "headless", { ...WAITING, persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" });
    const other = await mount(<App link={vendor.link} />);
    await press(button(stripOf(other), "Open browser"));
    const plain = dialogOf(other)?.querySelector<HTMLElement>(".browser-auth .persistent-browser");
    expect(plain?.dataset.tone).toBeUndefined();
    expect(plain?.textContent).toBe("Signed-in sessions use Google Chrome, a vendor-signed browser. It runs in ConsensFlow's isolated profile, never your personal profiles.");
  });

  it("closes by Close and by Escape, stops a viewer left open exactly once, and leaves the terminals as they were", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    const terminal = terminalOf(page);
    expect(terminal).not.toBeNull();
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });

    await press(button(stripOf(page), "Open browser"));
    expect(viewerOf(page)).not.toBeNull();

    // Escape in the remote view stops the viewer, and only that: the dialog it was opened from stays.
    await escapeViewer(page);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(dialogOf(page)?.open).toBe(true);

    // Close, with a viewer open: the dialog goes, and its viewer is stopped with it, once.
    await press(button(dialogOf(page), "Open remote viewer"));
    expect(viewerOf(page)).not.toBeNull();
    await press(button(page.querySelector(".browser-dialog-head"), "Close"));
    expect(dialogOf(page)).toBeNull();
    expect(viewerOf(page)).toBeNull();
    expect(page.querySelectorAll("dialog")).toHaveLength(0);
    expect(host.of("browserViewerStop")).toEqual([
      { op: "browserViewerStop", viewer_id: "v-1" },
      { op: "browserViewerStop", viewer_id: "v-2" },
    ]);

    // Asked for again it is opened again on the page, and Escape closes it as the browser's own dialog does.
    await press(button(stripOf(page), "Open browser"));
    expect(host.of("browserAuthOpen")).toHaveLength(2);
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    const dialog = dialogOf(page);
    await act(async () => {
      if (dialog?.dispatchEvent(new Event("cancel", { cancelable: true }))) {
        dialog.dispatchEvent(new Event("close"));
      }
    });
    await settle();
    expect(dialogOf(page)).toBeNull();
    expect(host.of("browserViewerStop").map((one) => one.viewer_id)).toEqual(["v-1", "v-2", "v-3"]);

    // Through all of it the Chief's terminal is the one that was there: attached once, never detached.
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });
    expect(host.detached).toEqual({});
  });

  it("shares one host CF4 browser across projects and stays open when a project is removed elsewhere", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    expect(host.of("browserAuthOpen")).toHaveLength(1);
    expect(stateSaid(page)).toBe("Awaiting sign-in");

    // Looking at another project closes what was open; its For You has the same wait, and opens the same browser.
    await press(projectCard(page, "quill"));
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Quill");
    expect(dialogOf(page)).toBeNull();
    await press(button(stripOf(page), "Open browser"));
    expect(dialogOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser");
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    expect(host.of("browserAuthOpen")).toEqual([
      { op: "browserAuthOpen", url: SIGN_IN.url },
      { op: "browserAuthOpen", url: SIGN_IN.url },
    ]);

    // Quill is removed elsewhere while the owner is signing in: the host-scoped dialog stays open uninterrupted.
    await host.remove("quill");
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Pantry");
    expect(dialogOf(page)?.open).toBe(true);
    expect(stateSaid(page)).toBe("Awaiting sign-in");
  });

  it("starts afresh on a new connection to the host: read and not opened again, a viewer of the old one stopped, nothing typed kept", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} machines={machinesAt(1)} />);
    await press(button(stripOf(page), "Open browser"));
    expect(viewerOf(page)).not.toBeNull();
    await fill(urlOf(page), "https://elsewhere.example.com/login");
    const read = { browser: host.of("browserAuthStatus").length, screen: host.of("hostCapabilitiesGet").length };
    expect(read).toEqual({ browser: 1, screen: 1 });

    // The registry now tells of a new connection to the same machine.
    await show(<App link={host.link} machines={machinesAt(2)} />);
    expect(dialogOf(page)?.open).toBe(true);
    expect(dialogOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser");
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    // What was typed is gone, and the page that was asked for is there to open: shown without its query.
    expect(urlOf(page)?.value).toBe(SIGN_IN_SHOWN);
    expect(document.body.innerHTML).not.toMatch(/continue=|token|s3cret/);
    // The press that opened it was for the old connection: on the new one the browser is read, and
    // nothing is opened or viewed that nobody pressed for.
    expect(host.of("browserAuthStatus").length).toBeGreaterThan(read.browser);
    expect(host.of("hostCapabilitiesGet").length).toBeGreaterThan(read.screen);
    expect(host.of("browserAuthOpen")).toHaveLength(1);
    expect(host.of("browserViewerStart")).toHaveLength(1);
    expect(hostSaid(page)).toBe("Host: Local (no screen)");
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    // Pressed for now, it is the whole page asked for that is opened.
    await press(button(dialogOf(page), "Open CF4 browser"));
    expect(host.of("browserAuthOpen").at(-1)).toEqual({ op: "browserAuthOpen", url: SIGN_IN.url });
  });

  it("stays as it is through a brief drop of the host, and says so when the host that comes back is too old", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    await escapeViewer(page);
    await fill(urlOf(page), "https://accounts.example.com/login");
    const panel = page.querySelector(".browser-auth");
    const asked = host.sent.length;

    // The host goes for a moment, and comes back: the dialog is as it was.
    for (const next of [{ kind: "noHost", why: "connection lost", reason: "error" }, { kind: "connecting" }, host.connected(2)] satisfies LinkState[]) {
      await host.become(next);
      expect(dialogOf(page)?.open).toBe(true);
      expect(page.querySelector(".browser-auth")).toBe(panel);
      expect(hostSaid(page)).toBe("Host: Local (no screen)");
      expect(urlOf(page)?.value).toBe("https://accounts.example.com/login");
      expect(page.textContent).not.toContain("too old for the CF4 browser");
    }
    // Back: the window reads what the browser waits for again, and nothing else is asked.
    expect(host.sent.slice(asked)).toEqual([{ op: "browserAuthStatus" }]);

    // An older host answers on the same connection: nothing more is asked of it, and what it waited for is not shown.
    await host.become(host.connected(3, ["host-capabilities"]));
    expect(dialogOf(page)?.textContent).toContain("The host on Local is too old for the CF4 browser. Update it, then open this again.");
    expect(stripsOf(page)).toEqual([]);
    expect(host.sent).toHaveLength(asked + 1);
  });

  it("clears stale sign-in state and unmounts the viewer on disconnect, then reflects a fresh host state on reconnect without re-auto-opening", async () => {
    const host = windowHost(BROWSER_HOST, "headless", WAITING);
    const page = await mount(<App link={host.link} />);
    await press(button(stripOf(page), "Open browser"));
    expect(stateSaid(page)).toBe("Awaiting sign-in");
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserAuthOpen")).toHaveLength(1);
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await fill(urlOf(page), "https://accounts.example.com/custom");

    // The same host drops: stale awaiting-login state, login strip, and remote viewer clear immediately while the typed URL stays.
    await host.become({ kind: "noHost", why: "connection lost", reason: "error" });
    expect(dialogOf(page)?.open).toBe(true);
    expect(stripsOf(page)).toEqual([]);
    expect(stateSaid(page)).toBeUndefined();
    expect(viewerOf(page)).toBeNull();
    expect(button(dialogOf(page), "Resume agent")).toBeUndefined();
    expect(urlOf(page)?.value).toBe("https://accounts.example.com/custom");

    // Reconnect after a host restart where the browser is now Stopped (even with an earlier updatedAtMs than before the drop).
    const stoppedAfterRestart: BrowserAuthSessionView = {
      state: "stopped",
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: 1,
    };
    host.answerOnce("browserAuthStatus", stoppedAfterRestart);
    const openCountBefore = host.of("browserAuthOpen").length;
    const viewerStartsBefore = host.of("browserViewerStart").length;
    const statusCountBefore = host.of("browserAuthStatus").length;
    await host.become(host.connected(2));

    expect(dialogOf(page)?.open).toBe(true);
    expect(stateSaid(page)).toBe("Stopped");
    expect(viewerOf(page)).toBeNull();
    expect(urlOf(page)?.value).toBe("https://accounts.example.com/custom");
    // Exactly one status read for the new reach; never auto-opens the browser or viewer again.
    expect(host.of("browserAuthStatus")).toHaveLength(statusCountBefore + 1);
    expect(host.of("browserAuthOpen")).toHaveLength(openCountBefore);
    expect(host.of("browserViewerStart")).toHaveLength(viewerStartsBefore);
  });
});
