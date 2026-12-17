// @vitest-environment jsdom
// A project's CF4 browser in the window itself: the Browser button beside Specs on the top bar,
// there only on a host that keeps CF4 browsers, and the dialog it opens over the shown project.
// What the panel and the remote view do by themselves is told in `browserAuth.test.tsx`.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../../bindings/BoardView";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { HostEvent } from "../../bindings/HostEvent";
import type { HostRequest } from "../../bindings/HostRequest";
import type { HostResponse } from "../../bindings/HostResponse";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { Link, LinkState } from "../../host/link";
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

/**
 * A host with two projects, each with a Chief at work and a CF4 browser of its own: opened, it
 * waits for the owner's sign-in and offers its remote viewer, as a host with no screen does.
 * It says it has no screen when asked (`screen` says what it answers instead), counts each
 * terminal's attaches and detaches, and goes and comes back as the test says (`become`).
 */
function windowHost(capabilities: string[] = BROWSER_HOST, screen: "headless" | "refused" | "unreachable" = "headless") {
  const hostInfo = (can: string[]) => ({ hostId: "h1", bootId: "b1", os: "linux", arch: "x86_64", hostname: "box", homeDir: "/home/demo", pathSep: "/", capabilities: can });
  const connected = (since: number, can: string[] = capabilities): LinkState => ({ kind: "connected", hostVersion: "4.0.0-alpha.35", since, host: hostInfo(can) });
  let linkState = connected(1);
  let projects = [PANTRY, QUILL];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const sent: BrowserRequest[] = [];
  const attached: Record<string, number> = {};
  const detached: Record<string, number> = {};
  const sessions = new Map<string, BrowserAuthSessionView>();
  const sessionOf = (slug: string): BrowserAuthSessionView =>
    sessions.get(slug) ?? { projectSlug: slug, state: "idle", interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 1 };
  let viewers = 0;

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
        return { kind: "browserViewer", session: { viewerId: `v-${viewers}`, projectSlug: req.project_slug, active: true, width: 1280, height: 800 } };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "browserViewerStop":
        return { kind: "browserViewerStopped" };
      case "browserAuthOpen":
        sessions.set(req.project_slug, { ...sessionOf(req.project_slug), state: "awaitingLogin", interactiveViewerAvailable: true });
        break;
      case "browserAuthClear":
        sessions.delete(req.project_slug);
        break;
      default:
        break;
    }
    return { kind: "browserAuth", session: sessionOf(req.project_slug) };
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
    /** The requests of one kind sent so far. */
    of: <Op extends BrowserRequest["op"]>(op: Op) => sent.filter((one): one is Extract<BrowserRequest, { op: Op }> => one.op === op),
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
      act(() => {
        for (const listener of eventListeners) listener({ event: "boardChanged", project: slug, change: 1, listed: true });
      });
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
const trigger = (page: ParentNode) => button(page.querySelector(".command-bar"), "Browser");
/** The dialog the Browser button opens: not the remote view, a dialog of its own inside it. */
const dialogOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-dialog")?.closest("dialog") ?? null;
const hostSaid = (page: ParentNode) => page.querySelector(".browser-auth .browser-host")?.textContent;
const urlOf = (page: ParentNode) => page.querySelector<HTMLInputElement>('input[name="browserAuthUrl"]');
const viewerOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-viewer");
const terminalOf = (page: ParentNode) => page.querySelector<HTMLElement>(".terminal-card[data-member='chief'] .terminal-host");
const projectCard = (page: ParentNode, slug: string) => page.querySelector<HTMLButtonElement>(`.project[data-slug="${slug}"] .project-select`);

describe("the Browser button on the window's top bar", () => {
  it("stands beside Specs on a host that keeps CF4 browsers, and opens the shown project's, signed in to through the remote viewer where the host has no screen", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    const words = barWords(page);
    expect(words.slice(words.indexOf("Specs"), words.indexOf("Specs") + 3)).toEqual(["Specs", "Browser", "Project settings"]);
    expect(trigger(page)?.disabled).toBe(false);
    // Nothing is asked about the browser before it is asked for.
    expect(host.sent).toEqual([]);
    expect(dialogOf(page)).toBeNull();

    await press(trigger(page));
    const dialog = dialogOf(page);
    expect(dialog?.open).toBe(true);
    const title = dialog?.querySelector("h2");
    expect(title?.textContent).toBe("Browser of Pantry");
    expect(dialog?.getAttribute("aria-labelledby")).toBe(title?.id);
    // One read of the project's browser, and one of what the host is: it has no screen.
    expect(host.of("browserAuthStatus")).toEqual([{ op: "browserAuthStatus", project_slug: "pantry" }]);
    expect(host.of("hostCapabilitiesGet")).toHaveLength(1);
    expect(hostSaid(page)).toBe("Host: Local (no screen)");
    expect(page.querySelector(".browser-auth-state")?.textContent).toBe("Idle");

    // Opened, it waits for the owner, who signs in through the remote viewer. The window says what was done.
    await press(button(dialog, "Open CF4 browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", project_slug: "pantry" }]);
    expect(page.querySelector(".browser-auth-signin")?.textContent).toContain("Local has no screen: open the remote viewer and sign in there.");
    expect(page.querySelector(".status-text")?.textContent).toBe("CF4 browser opened on Local. Sign in, then resume the agent.");
    await press(button(dialog, "Open remote viewer"));
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart", project_slug: "pantry" }]);
    expect(viewerOf(page)?.querySelector("h2")?.textContent).toBe("CF4 browser, remote view");
    expect(viewerOf(page)?.querySelector(".browser-host")?.textContent).toBe("Host: Local");
    // Still one read of each: nothing was asked a second time on the way.
    expect(host.of("browserAuthStatus")).toHaveLength(1);
    expect(host.of("hostCapabilitiesGet")).toHaveLength(1);
  });

  it("is not there on a host too old for the CF4 browser, which is asked nothing about it", async () => {
    for (const capabilities of [[], ["host-capabilities", "native-specs"]]) {
      const host = windowHost(capabilities);
      const page = await mount(<App link={host.link} />);
      const words = barWords(page);
      // The project is open, and the bar is as it was before there was a CF4 browser.
      expect(words.slice(words.indexOf("Specs"), words.indexOf("Specs") + 2)).toEqual(["Specs", "Project settings"]);
      expect(words).not.toContain("Browser");
      expect(terminalOf(page)).not.toBeNull();
      expect(host.sent).toEqual([]);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("shows the browser at once where the host does not say whether it has a screen: a screen is taken for granted", async () => {
    const hosts = [
      // It cannot say, and is not asked.
      { host: windowHost(["browser-use"]), asked: 0 },
      // It can, and refuses or is not reached.
      { host: windowHost(BROWSER_HOST, "refused"), asked: 1 },
      { host: windowHost(BROWSER_HOST, "unreachable"), asked: 1 },
    ];
    for (const { host, asked } of hosts) {
      const page = await mount(<App link={host.link} />);
      await press(trigger(page));
      expect(host.of("hostCapabilitiesGet")).toHaveLength(asked);
      expect(host.of("browserAuthStatus")).toEqual([{ op: "browserAuthStatus", project_slug: "pantry" }]);
      expect(hostSaid(page)).toBe("Host: Local");
      expect(page.querySelector(".browser-auth-state")?.textContent).toBe("Idle");
      expect(button(dialogOf(page), "Open CF4 browser")?.disabled).toBe(false);
      expect(page.querySelector('[role="alert"]')).toBeNull();
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("is disabled while no project is shown", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    await host.remove("pantry");
    await host.remove("quill");
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("No project");
    expect(trigger(page)?.disabled).toBe(true);
    expect(button(page.querySelector(".command-bar"), "Specs")?.disabled).toBe(true);
  });
});

describe("the CF4 browser's dialog over the window", () => {
  it("closes by Close and by Escape, stops a viewer left open exactly once, and leaves the terminals as they were", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    const terminal = terminalOf(page);
    expect(terminal).not.toBeNull();
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });

    await press(trigger(page));
    await press(button(dialogOf(page), "Open CF4 browser"));
    await press(button(dialogOf(page), "Open remote viewer"));
    expect(viewerOf(page)).not.toBeNull();

    // Escape in the remote view stops the viewer, and only that: the dialog it was opened from stays.
    const escape = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Escape" });
    await act(async () => {
      page.querySelector(".browser-viewer-surface")?.dispatchEvent(escape);
    });
    await settle();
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

    // Opened again it reads the browser again, and Escape closes it as the browser's own dialog does.
    await press(trigger(page));
    expect(host.of("browserAuthStatus").at(-1)).toEqual({ op: "browserAuthStatus", project_slug: "pantry" });
    expect(page.querySelector(".browser-auth-state")?.textContent).toBe("Awaiting sign-in");
    const dialog = dialogOf(page);
    await act(async () => {
      if (dialog?.dispatchEvent(new Event("cancel", { cancelable: true }))) {
        dialog.dispatchEvent(new Event("close"));
      }
    });
    await settle();
    expect(dialogOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toHaveLength(2);
    expect(trigger(page)?.disabled).toBe(false);

    // Through all of it the Chief's terminal is the one that was there: attached once, never detached.
    expect(terminalOf(page)).toBe(terminal);
    expect(host.attached).toEqual({ "pane-chief-pantry": 1 });
    expect(host.detached).toEqual({});
  });

  it("goes with its project, and shows another project's browser afresh", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    await press(trigger(page));
    // What is left on it for Pantry: a start page typed, and Clear asked about.
    await fill(urlOf(page), "https://accounts.example.com/login");
    await press(button(dialogOf(page), "Clear local profile"));
    expect(page.querySelector(".browser-auth-confirm")).not.toBeNull();

    // Another project chosen: what was open on the first is shut.
    await press(projectCard(page, "quill"));
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Quill");
    expect(dialogOf(page)).toBeNull();
    expect(host.of("browserAuthStatus").map((one) => one.project_slug)).toEqual(["pantry"]);

    await press(trigger(page));
    expect(dialogOf(page)?.querySelector("h2")?.textContent).toBe("Browser of Quill");
    expect(host.of("browserAuthStatus").map((one) => one.project_slug)).toEqual(["pantry", "quill"]);
    expect(urlOf(page)?.value).toBe("");
    expect(page.querySelector(".browser-auth-confirm")).toBeNull();
    // Opened for Quill, and nothing ever sent of Pantry's but its one read.
    await press(button(dialogOf(page), "Open CF4 browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", project_slug: "quill" }]);

    // Quill is removed elsewhere while its browser is shown: the dialog goes with it, and is
    // not opened by itself over the project the window goes to.
    await host.remove("quill");
    expect(page.querySelector(".command-bar h1")?.textContent).toBe("Pantry");
    expect(dialogOf(page)).toBeNull();
    expect(host.of("browserAuthStatus").map((one) => one.project_slug)).toEqual(["pantry", "quill"]);
  });

  it("starts afresh on a new connection to the host: read again, a viewer of the old one stopped, nothing typed kept", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} machines={machinesAt(1)} />);
    await press(trigger(page));
    await press(button(dialogOf(page), "Open CF4 browser"));
    await fill(urlOf(page), "https://accounts.example.com/login");
    await press(button(dialogOf(page), "Open remote viewer"));
    expect(viewerOf(page)).not.toBeNull();
    const read = { browser: host.of("browserAuthStatus").length, screen: host.of("hostCapabilitiesGet").length };
    expect(read).toEqual({ browser: 1, screen: 1 });

    // The registry now tells of a new connection to the same machine.
    await show(<App link={host.link} machines={machinesAt(2)} />);
    expect(dialogOf(page)?.open).toBe(true);
    expect(dialogOf(page)?.querySelector("h2")?.textContent).toBe("Browser of Pantry");
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(urlOf(page)?.value).toBe("");
    // Both read again over the new connection, and nothing but reads sent on the way. How many
    // reads is not said: the window draws once with the old connection's board before that
    // board is dropped, and the dialog drawn over it reads too.
    expect(host.of("browserAuthStatus").length).toBeGreaterThan(read.browser);
    expect(host.of("hostCapabilitiesGet").length).toBeGreaterThan(read.screen);
    expect(host.of("browserAuthStatus").every((one) => one.project_slug === "pantry")).toBe(true);
    expect(host.of("browserAuthOpen")).toHaveLength(1);
    expect(host.of("browserViewerStart")).toHaveLength(1);
    expect(hostSaid(page)).toBe("Host: Local (no screen)");
    expect(page.querySelector(".browser-auth-state")?.textContent).toBe("Awaiting sign-in");
  });

  it("stays as it is through a brief drop of the host, and says so when the host that comes back is too old", async () => {
    const host = windowHost();
    const page = await mount(<App link={host.link} />);
    await press(trigger(page));
    await fill(urlOf(page), "https://accounts.example.com/login");
    const panel = page.querySelector(".browser-auth");
    const asked = host.sent.length;

    // The host goes for a moment, and comes back: the button and the dialog are as they were.
    for (const next of [{ kind: "noHost", why: "connection lost", reason: "error" }, { kind: "connecting" }, host.connected(2)] satisfies LinkState[]) {
      await host.become(next);
      expect(trigger(page)).toBeTruthy();
      expect(dialogOf(page)?.open).toBe(true);
      expect(page.querySelector(".browser-auth")).toBe(panel);
      expect(hostSaid(page)).toBe("Host: Local (no screen)");
      expect(urlOf(page)?.value).toBe("https://accounts.example.com/login");
      expect(page.textContent).not.toContain("too old for the CF4 browser");
    }
    expect(host.sent).toHaveLength(asked);

    // An older host answers on the same connection: nothing more is asked of it, and the button goes.
    await host.become(host.connected(3, ["host-capabilities"]));
    expect(trigger(page)).toBeUndefined();
    expect(dialogOf(page)?.textContent).toContain("The host on Local is too old for the CF4 browser. Update it, then open this again.");
    expect(host.sent).toHaveLength(asked);
  });
});
