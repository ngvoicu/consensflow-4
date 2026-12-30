// @vitest-environment jsdom
// This host's shared CF4 browser, on the owner's side (BCU-08, m-5229): the panel that says what
// the browser waits for its owner to do, opens, connects and stops it and clears its host profile,
// and the remote view of it on a host with no screen, whose frames are drawn and whose pointer and
// keys are sent back. The panel also says which browser signed-in sessions run in (m-5361, G1):
// the vendor's own plainly, and what to install, update or clear where there is none.

import { StrictMode, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";
import type { BrowserViewerInputEvent } from "../../bindings/BrowserViewerInputEvent";
import type { HostEvent } from "../../bindings/HostEvent";
import type { HostRequest } from "../../bindings/HostRequest";
import type { HostResponse } from "../../bindings/HostResponse";
import type { Bridge } from "../../host/bridge";
import { BrowserAuthDialog, BrowserAuthPanel, BrowserViewerModal, displaySafePath, displaySafeUrl, newerBrowserAuth, VIEWER_BUTTONS, VIEWER_MODIFIERS } from ".";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  vi.useRealTimers();
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await show(element);
  return page;
}

async function show(element: React.ReactElement | null): Promise<void> {
  await act(async () => {
    root?.render(element);
  });
  await settle();
}

/** Lets the host's answers land. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

/** Advances fake timers by one pacing window (`PACE_MS = 40`) so held moves/wheel turns flush deterministically. */
async function advancePace(): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(40);
  });
}

async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.click();
  });
  await settle();
}

async function fire(target: Element | null | undefined, event: Event): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.dispatchEvent(event);
  });
}

type BrowserRequest = Extract<
  HostRequest,
  { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthStop" | "browserAuthClear" | "browserViewerStart" | "browserViewerInput" | "browserViewerStop" }
>;

/** The host's own notice, as `cf-host` words it. */
const HOST_NOTICE =
  "The CF4 browser and its saved logins are shared by all projects on this host. ConsensFlow gives agents only the tabs they opened themselves, never yours. This is not operating-system isolation: other programs running as your user could still read the browser's profile or see its window. ConsensFlow asks for access once each time this browser starts, and again when you choose Connect. Refuse any other request.";

/** What a host with no `Xvnc` answers a viewer start with. */
const NO_XVNC = "The remote viewer needs TigerVNC on this host, and Xvnc was not found.\nInstall it, then open the viewer again:\n  sudo apt install tigervnc-standalone-server";

/** Whether the host's Chrome runs in a state, where a test does not say otherwise. */
const runs = (state: BrowserAuthState) => state !== "idle" && state !== "stopped";

/**
 * A host that keeps one host-shared CF4 browser as the real one does: opened or connected, Chrome
 * asks its owner to allow it; stopped, it keeps its profile; cleared, it has none. It starts one
 * viewer at a time and names each anew. It says frames when told to (`frame`), can be slow to
 * answer (`hold`), can refuse (`refuseNext`), and can answer with, or say, a snapshot it no longer
 * holds (`answerOnce`, `late`).
 */
function browserHost(start: Partial<BrowserAuthSessionView> = {}) {
  const sent: BrowserRequest[] = [];
  const listeners = new Set<(event: HostEvent) => void>();
  let session: BrowserAuthSessionView = {
    state: "idle",
    browserRunning: runs(start.state ?? "idle"),
    interactiveViewerAvailable: false,
    viewerTokenActive: false,
    updatedAtMs: 1,
    ...start,
  };
  let viewers = 0;
  const held = new Map<BrowserRequest["op"], Promise<void>>();
  const refusals = new Map<BrowserRequest["op"], string>();
  const scripted = new Map<BrowserRequest["op"], BrowserAuthSessionView>();
  const to = (state: BrowserAuthState) => (session = { ...session, state, browserRunning: runs(state), updatedAtMs: session.updatedAtMs + 1 });
  /** What a change says, and whether Chrome runs after it where it does not say so. */
  const changed = (change: Partial<BrowserAuthSessionView>) => ({ ...session, ...(change.state === undefined ? {} : { browserRunning: runs(change.state) }), ...change });
  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (!req.op.startsWith("browserAuth") && !req.op.startsWith("browserViewer")) {
      return { kind: "ok" };
    }
    const asked = req as BrowserRequest;
    sent.push(asked);
    // Taken when asked, however late the answer lands.
    const snapshot = scripted.get(asked.op);
    scripted.delete(asked.op);
    const gate = held.get(asked.op);
    if (gate) await gate;
    const why = refusals.get(asked.op);
    if (why !== undefined) {
      refusals.delete(asked.op);
      return { kind: "error", code: "browser-unavailable", message: why };
    }
    if (snapshot !== undefined) {
      return { kind: "browserAuth", session: snapshot };
    }
    switch (asked.op) {
      case "browserAuthOpen":
        to(session.state === "ready" ? "ready" : "awaitingAllow");
        break;
      case "browserAuthStop":
        to("stopped");
        break;
      case "browserAuthClear":
        to("idle");
        break;
      case "browserViewerStart":
        viewers += 1;
        session = { ...session, viewerTokenActive: true };
        return { kind: "browserViewer", session: { viewerId: `v-${viewers}`, active: true, width: asked.cols ?? 1280, height: asked.rows ?? 800 } };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "browserViewerStop":
        session = { ...session, viewerTokenActive: false };
        return { kind: "browserViewerStopped" };
      default:
        break;
    }
    return { kind: "browserAuth", session };
  };
  const bridge: Bridge = {
    request,
    onEvent: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
  return {
    bridge,
    sent,
    /** The requests of one kind sent so far. */
    of: <Op extends BrowserRequest["op"]>(op: Op) => sent.filter((one): one is Extract<BrowserRequest, { op: Op }> => one.op === op),
    /** What was sent to the viewer, in order. */
    inputs: (): BrowserViewerInputEvent[] => sent.flatMap((one) => (one.op === "browserViewerInput" ? [one.event] : [])),
    /** How many listen for what the host says by itself. */
    listening: () => listeners.size,
    /** The host changes the session by itself, as when Chrome is closed. */
    become: (change: Partial<BrowserAuthSessionView>) => (session = changed(change)),
    /** It changes it, and says so to whoever listens, as when it is stopped or cleared from elsewhere. */
    tell: async (change: Partial<BrowserAuthSessionView>) => {
      session = { ...changed(change), updatedAtMs: session.updatedAtMs + 1 };
      await act(async () => {
        for (const listener of listeners) {
          listener({ event: "browserAuthChanged", session });
        }
      });
    },
    /** The host says one frame of a viewer's screen. */
    frame: async (viewerId: string, seq: number, data: string, width = 1280, height = 800) => {
      await act(async () => {
        for (const listener of listeners) {
          listener({ event: "browserViewerFrame", viewer_id: viewerId, seq, width, height, mime: "image/png", data_base64: data });
        }
      });
    },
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
    /** The next request of this kind is answered with `snapshot`, as one taken when it was asked, before the host changed: nothing of the host changes. */
    answerOnce: (op: BrowserRequest["op"], snapshot: BrowserAuthSessionView) => void scripted.set(op, snapshot),
    /** A word of the host's that lands late: said to whoever listens as it is, whatever the host holds now. */
    late: async (snapshot: BrowserAuthSessionView) => {
      await act(async () => {
        for (const listener of listeners) {
          listener({ event: "browserAuthChanged", session: snapshot });
        }
      });
    },
  };
}

const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const stateOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-auth-state");
const noticeOf = (page: ParentNode) => page.querySelector(".browser-auth-notice")?.textContent;
/** What the panel says of the browser signed-in sessions run in. */
const distributionOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-auth .persistent-browser");
/** What the host says of the vendor's browser, as `cf-host` words it. */
const VENDOR_NOTICE = "Version 159. Runs in ConsensFlow's isolated host profile directory (never touches personal browser profiles).";
/** What the browser waits for its owner to do, as the panel says it. */
const stepOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-auth-step");
const lineOf = (page: ParentNode) => [...page.querySelectorAll(".browser-auth-line")].map((one) => one.textContent);
/** Every button of the panel itself, by its words. */
const buttonsOf = (page: ParentNode) => [...page.querySelectorAll(".browser-auth > .browser-auth-actions button")].map((one) => one.textContent);
const viewerOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-viewer");
const surfaceOf = (page: ParentNode) => page.querySelector<HTMLElement>(".browser-viewer-surface");
const frameOf = (page: ParentNode) => page.querySelector<HTMLImageElement>(".browser-viewer-frame");

/** Puts the frame where a real window would: at (100, 50), drawn at half its 1280 × 800. */
function place(image: HTMLImageElement | null): void {
  expect(image).not.toBeNull();
  if (image) {
    image.getBoundingClientRect = () => ({ left: 100, top: 50, width: 640, height: 400, right: 740, bottom: 450, x: 100, y: 50, toJSON: () => ({}) });
  }
}

const pointer = (type: string, clientX: number, clientY: number, button = 0) => new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, clientX, clientY, button });
const key = (type: "keydown" | "keyup", name: string, init: KeyboardEventInit = {}) => new KeyboardEvent(type, { bubbles: true, cancelable: true, key: name, ...init });

describe("BrowserAuthPanel", () => {
  it("reads the host browser's state when shown, and says which host it acts on", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    expect(page.querySelector(".browser-auth h3")?.textContent).toBe("CF4 browser");
    expect(page.querySelector(".browser-host")?.textContent).toBe("Host: Linux Box (no screen)");
    expect(page.querySelector(".dialog-help")?.textContent).toContain("One Google Chrome window on Linux Box with a profile of its own, separate from your personal Chrome.");
    // The owner has an address bar: there is no page to type here.
    expect(page.querySelector("input")).toBeNull();
    expect(buttonsOf(page)).toEqual(["Open browser", "Stop", "Clear saved profile"]);
  });

  it.each<[BrowserAuthState, name: string, open: string, words: string | null]>([
    ["idle", "Not open", "Open browser", "Not open. It opens by itself when an agent needs it."],
    ["starting", "Opening…", "Show browser", null],
    [
      "awaitingSetup",
      "Needs setup",
      "Show browser",
      "Set up the CF4 browser on Box, once. Follow the four steps in the window with the violet frame. Change this setting only there, never in your own Chrome.",
    ],
    [
      "awaitingAllow",
      "Waiting for Allow",
      "Show browser",
      "Let agents use the CF4 browser on Box. Chrome asks “Allow remote debugging?” in the window with the violet frame. Click Allow. It asks once each time this browser starts, and again when you choose Connect. Refuse it at any other time.",
    ],
    ["ready", "Connected", "Show browser", null],
    ["disconnected", "Not connected", "Connect", "The CF4 browser on Box is open, but agents cannot use it. Connect makes Chrome ask once more."],
    ["stopped", "Stopped", "Open browser", "Stopped. Agents cannot use it until you open it."],
  ])("in %s says so, what it means, and the one way on", async (state, name, open, words) => {
    const host = browserHost({ state });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Box" />);
    expect(stateOf(page)?.dataset.state).toBe(state);
    expect(stateOf(page)?.textContent).toBe(name);
    const waitsForOwner = state === "awaitingSetup" || state === "awaitingAllow" || state === "disconnected";
    expect(stepOf(page)?.textContent ?? null).toBe(waitsForOwner ? words : null);
    expect(lineOf(page)).toEqual(waitsForOwner || words === null ? [] : [words]);
    // Announced as it comes: the browser may come to wait for its owner while the panel is open.
    expect(stepOf(page)?.getAttribute("role") ?? null).toBe(waitsForOwner ? "status" : null);
    expect(buttonsOf(page)).toEqual([...(state === "awaitingSetup" ? ["Copy address"] : []), open, "Stop", "Clear saved profile"]);
    expect(button(page, open)?.className).toBe("primary-button");
    expect(button(page, "Stop")?.disabled).toBe(!runs(state));

    await press(button(page, open));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen" }]);
  });

  it("offers Stop and the remote viewer while the browser runs, whatever its state says", async () => {
    // Stopped, but its Chrome has not ended yet: there is still something to stop, and to see.
    const ending = await mount(<BrowserAuthPanel bridge={browserHost({ state: "stopped", browserRunning: true, interactiveViewerAvailable: true }).bridge} hostLabel="Box" isHeadless />);
    expect(button(ending, "Stop")?.disabled).toBe(false);
    expect(button(ending, "Open remote viewer")).toBeDefined();
    act(() => root?.unmount());
    document.body.replaceChildren();
    // And none where it does not run: not for a state that says it does, nor for a viewer left behind.
    const gone = await mount(
      <BrowserAuthPanel bridge={browserHost({ state: "ready", browserRunning: false, interactiveViewerAvailable: true, viewerTokenActive: true }).bridge} hostLabel="Box" isHeadless />,
    );
    expect(button(gone, "Stop")?.disabled).toBe(true);
    expect(button(gone, "Open remote viewer")).toBeUndefined();
  });

  it("always says, in plain words, who shares the logins, which tabs agents get, and that it is no isolation from the owner's other programs", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" />);
    // Its own words, where the host sends none.
    expect(noticeOf(page)).toBe(
      "The CF4 browser and its saved logins are shared by all projects on Linux Box. ConsensFlow gives agents only the tabs they opened themselves, never yours. This is not operating-system isolation: other programs running as your user could still read the browser's profile or see its window. ConsensFlow asks for access once each time this browser starts, and again when you choose Connect. Refuse any other request.",
    );
    // There in every state: it is said, not asked.
    for (const act of ["Open browser", "Stop"]) {
      await press(button(page, act));
      expect(noticeOf(page)).toContain("This is not operating-system isolation");
    }
  });

  it("says the host's own notice, word for word, where it sends one", async () => {
    const host = browserHost({ sameUserNotice: HOST_NOTICE });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(noticeOf(page)).toBe(HOST_NOTICE);
  });

  it("says nothing of which browser the sessions run in where the host does not tell", async () => {
    const page = await mount(<BrowserAuthPanel bridge={browserHost().bridge} hostLabel="Local" />);
    expect(distributionOf(page)).toBeNull();
  });

  it("names the vendor-signed browser signed-in sessions run in, plainly and beside the same-user notice", async () => {
    const host = browserHost({ sameUserNotice: HOST_NOTICE, persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome", persistentBrowserNotice: VENDOR_NOTICE });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    const said = distributionOf(page);
    expect(said?.dataset.kind).toBe("vendorSigned");
    // Nothing to be careful of: not in the colour of a warning, and not announced as one.
    expect(said?.dataset.tone).toBeUndefined();
    expect(said?.getAttribute("role")).toBeNull();
    // The browser by name, then what the host says of it, word for word.
    expect(said?.textContent).toBe(`Signed-in sessions use Google Chrome, a vendor-signed browser. ${VENDOR_NOTICE}`);
    // Beside the same-user notice, which is said as before, word for word.
    expect(noticeOf(page)).toBe(HOST_NOTICE);
    expect(page.querySelector(".browser-auth-notice")?.nextElementSibling).toBe(said);
    expect(page.querySelector('[role="alert"]')).toBeNull();

    // Where the host says nothing of it, that its profile is ConsensFlow's own is said all the same.
    act(() => root?.unmount());
    document.body.replaceChildren();
    const unsaid = browserHost({ persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" });
    const other = await mount(<BrowserAuthPanel bridge={unsaid.bridge} hostLabel="Local" />);
    expect(distributionOf(other)?.textContent).toBe("Signed-in sessions use Google Chrome, a vendor-signed browser. It runs in ConsensFlow's isolated profile, never your personal profiles.");
    expect(distributionOf(other)?.dataset.tone).toBeUndefined();
  });

  it.each([
    ["to install Google Chrome", "Install Google Chrome on this host to use signed-in pages."],
    ["to update it to 144", "Update Google Chrome on this host to version 144 or newer."],
  ])("where there is no browser for signed-in sessions, warns %s in the host's words, by its mark too", async (_what, why) => {
    const mark = (page: ParentNode) => [...(distributionOf(page)?.querySelectorAll("svg path") ?? [])].map((one) => one.getAttribute("d")).join(" ");
    const vendor = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" }).bridge} hostLabel="Local" />);
    const vendorMark = mark(vendor);
    act(() => root?.unmount());
    document.body.replaceChildren();

    const host = browserHost({ persistentBrowserKind: "unavailable", persistentBrowserNotice: why });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" />);
    const said = distributionOf(page);
    expect(said?.dataset.kind).toBe("unavailable");
    expect(said?.dataset.tone).toBe("warn");
    expect(said?.textContent).toBe(`No browser for signed-in sessions on Linux Box. ${why}`);
    expect(vendorMark).not.toBe("");
    expect(mark(page)).not.toBe(vendorMark);
    // Read, not announced as a failure. There is nothing of its own to clear for it.
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(said?.querySelector("button")).toBeNull();
    expect(buttonsOf(page)).toEqual(["Open browser", "Stop", "Clear saved profile"]);
    // It cannot open by itself, so that is not promised beside the warning.
    expect(page.textContent).not.toContain("opens by itself");

    // Opening is not what to do first, but is there for once it is installed: until then the host says why not.
    expect(button(page, "Open browser")?.className).toBe("quiet-button");
    host.refuseNext("browserAuthOpen", why);
    await press(button(page, "Open browser"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe(why);
    host.become({ persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" });
    await press(button(page, "Refresh"));
    expect(distributionOf(page)?.dataset.kind).toBe("vendorSigned");
    expect(button(page, "Open browser")?.className).toBe("primary-button");
    expect(page.textContent).toContain("Not open. It opens by itself when an agent needs it.");
  });

  it("puts Clear saved profile beside the words where the profile belongs to another browser, and asks there as ever", async () => {
    const why = "The saved profile belongs to Microsoft Edge. Clear it to use Google Chrome.";
    const host = browserHost({ persistentBrowserKind: "unavailable", persistentBrowserLabel: "Microsoft Edge", persistentBrowserNotice: why });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" />);
    expect(distributionOf(page)?.querySelector("p")?.textContent).toBe(`No browser for signed-in sessions on Linux Box. ${why}`);
    // Once, and there: not among the other buttons too.
    expect(distributionOf(page)?.querySelector("button")?.textContent).toBe("Clear saved profile");
    expect(buttonsOf(page)).toEqual(["Open browser", "Stop"]);
    await press(button(page, "Clear saved profile"));
    expect(host.of("browserAuthClear")).toEqual([]);
    await press(button(page, "Delete profile"));
    expect(host.of("browserAuthClear")).toEqual([{ op: "browserAuthClear" }]);
  });

  it("says nothing of a missing browser where the host does not say why", async () => {
    const untold = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "unavailable" }).bridge} hostLabel="Linux Box" />);
    expect(distributionOf(untold)).toBeNull();
    expect(stateOf(untold)?.textContent).toBe("Not open");
  });

  it("opens the browser, and says what came of it", async () => {
    const host = browserHost();
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" onSaid={(words) => said.push(words)} />);
    const letGo = host.hold("browserAuthOpen");
    await press(button(page, "Open browser"));
    expect(button(page, "Opening…")?.disabled).toBe(true);
    letGo();
    await settle();
    expect(stateOf(page)?.dataset.state).toBe("awaitingAllow");
    expect(said).toEqual(["CF4 browser shown on Local."]);
    // A host with a screen shows the window itself: no remote viewer is offered.
    expect(button(page, "Open remote viewer")).toBeUndefined();

    // Connecting takes a while: the state says that it is under way, and so do the words.
    await host.tell({ state: "disconnected" });
    host.answerOnce("browserAuthOpen", { state: "starting", browserRunning: true, interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 99 });
    const connected = host.hold("browserAuthOpen");
    await press(button(page, "Connect"));
    expect(button(page, "Connecting…")?.disabled).toBe(true);
    connected();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Opening…");
    expect(said.at(-1)).toBe("The CF4 browser is opening on Local.");
  });

  describe("Copy address", () => {
    const withClipboard = (writeText: (text: string) => Promise<void>) => vi.stubGlobal("navigator", Object.assign(Object.create(navigator), { clipboard: { writeText } }));
    afterEach(() => vi.unstubAllGlobals());

    it("copies the address of the first setup step, and says so for a moment", async () => {
      const copied: string[] = [];
      withClipboard(async (text) => void copied.push(text));
      const page = await mount(<BrowserAuthPanel bridge={browserHost({ state: "awaitingSetup" }).bridge} hostLabel="Local" />);
      vi.useFakeTimers();
      await act(async () => button(page, "Copy address")?.click());
      expect(copied).toEqual(["chrome://inspect/#remote-debugging"]);
      expect(button(page, "Copied")).toBeDefined();
      expect(page.querySelector('.browser-auth-actions [role="status"]')?.textContent).toBe("Address copied");
      await act(async () => void (await vi.advanceTimersByTimeAsync(2000)));
      expect(button(page, "Copy address")).toBeDefined();
      expect(page.querySelector('.browser-auth-actions [role="status"]')?.textContent).toBe("");
    });

    it("shows the address to copy by hand where the clipboard refuses it", async () => {
      withClipboard(() => Promise.reject(new Error("denied")));
      const page = await mount(<BrowserAuthPanel bridge={browserHost({ state: "awaitingSetup" }).bridge} hostLabel="Local" />);
      await press(button(page, "Copy address"));
      expect(page.querySelector('[role="alert"]')?.textContent).toBe("Could not copy to the clipboard. Select the address to copy it yourself: chrome://inspect/#remote-debugging");
      expect(page.querySelector('[role="alert"] code')?.textContent).toBe("chrome://inspect/#remote-debugging");
    });
  });

  it("on a headless host without Xvnc, explains how to install the remote viewer, and does not where there is one", async () => {
    const page = await mount(<BrowserAuthPanel bridge={browserHost().bridge} hostLabel="Linux Box" isHeadless />);
    const missing = "Linux Box has no screen and no interactive remote viewer (Xvnc) is available yet. Install tigervnc-standalone-server on Linux Box; ConsensFlow never silently redirects sign-in to your laptop.";
    expect(distributionOf(page)?.dataset.tone).toBe("warn");
    expect(distributionOf(page)?.textContent).toBe(missing);
    expect(button(page, "Open remote viewer")).toBeUndefined();
    act(() => root?.unmount());
    document.body.replaceChildren();
    const viewable = await mount(<BrowserAuthPanel bridge={browserHost({ interactiveViewerAvailable: true }).bridge} hostLabel="Linux Box" isHeadless />);
    expect(distributionOf(viewable)).toBeNull();
  });

  it("stops the browser and says its profile is kept", async () => {
    const host = browserHost({ state: "ready" });
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" onSaid={(words) => said.push(words)} />);
    await press(button(page, "Stop"));
    expect(host.of("browserAuthStop")).toEqual([{ op: "browserAuthStop" }]);
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(lineOf(page)).toEqual(["Stopped. Agents cannot use it until you open it."]);
    expect(button(page, "Stop")?.disabled).toBe(true);
    expect(said).toEqual(["CF4 browser stopped on Linux Box. The saved profile is kept."]);
  });

  it("clears the host profile only when asked twice, clearly warning about host-wide impact", async () => {
    const host = browserHost({ state: "stopped" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" />);
    const confirm = () => page.querySelector<HTMLElement>(".browser-auth-confirm");
    expect(confirm()).toBeNull();

    await press(button(page, "Clear saved profile"));
    expect(host.of("browserAuthClear")).toEqual([]);
    expect(confirm()?.getAttribute("role")).toBe("alert");
    expect(confirm()?.textContent).toContain("Delete the saved CF4 browser profile on Linux Box?");
    expect(confirm()?.textContent).toContain("saved sign-ins and saved browser downloads are removed for all projects on this host");
    expect(confirm()?.textContent).toContain("This also resets Chrome's remote debugging switch, so the one-time setup runs again.");
    // The safe answer has the keyboard, and the first press cannot be pressed through to the second.
    expect(document.activeElement).toBe(button(page, "Cancel"));
    expect(button(page, "Clear saved profile")?.disabled).toBe(true);

    await press(button(page, "Cancel"));
    expect(confirm()).toBeNull();
    expect(host.of("browserAuthClear")).toEqual([]);

    // Escape takes back the question, and nothing around it.
    await press(button(page, "Clear saved profile"));
    const escape = key("keydown", "Escape");
    await fire(button(page, "Cancel"), escape);
    expect(escape.defaultPrevented).toBe(true);
    expect(confirm()).toBeNull();
    expect(host.of("browserAuthClear")).toEqual([]);

    await press(button(page, "Clear saved profile"));
    await press(button(page, "Delete profile"));
    expect(host.of("browserAuthClear")).toEqual([{ op: "browserAuthClear" }]);
    expect(confirm()).toBeNull();
    expect(stateOf(page)?.textContent).toBe("Not open");
  });

  it("reads the state again at Refresh: what the host changed by itself is then shown", async () => {
    const host = browserHost({ state: "ready" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    host.become({ state: "stopped" });
    expect(stateOf(page)?.textContent).toBe("Connected");
    await press(button(page, "Refresh"));
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(host.of("browserAuthStatus")).toHaveLength(2);
  });

  it("says the host's words when it refuses, and goes on working", async () => {
    const host = browserHost();
    host.refuseNext("browserAuthStatus", "CF4 host-private browser adapter is not configured yet");
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("CF4 host-private browser adapter is not configured yet");
    expect(stateOf(page)).toBeNull();
    // Nothing is known of the browser: nothing is done to it until it is read.
    expect(button(page, "Open browser")?.disabled).toBe(true);
    await press(button(page, "Refresh"));
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(stateOf(page)?.textContent).toBe("Not open");

    host.refuseNext("browserAuthOpen", "no browser is installed on this host");
    await press(button(page, "Open browser"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("no browser is installed on this host");
    expect(stateOf(page)?.textContent).toBe("Not open");
    await press(button(page, "Open browser"));
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(stateOf(page)?.textContent).toBe("Waiting for Allow");

    // What failed may have changed the browser all the same: it is read again, and the words stay.
    host.become({ state: "stopped", browserRunning: true });
    host.refuseNext("browserAuthStop", "browser stop cleanup pending: helper still exiting");
    await press(button(page, "Stop"));
    await settle();
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("browser stop cleanup pending: helper still exiting");
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(button(page, "Stop")?.disabled).toBe(false);
  });

  it("says so when the host cannot be reached at all", async () => {
    const bridge: Bridge = { onEvent: () => () => undefined, request: () => Promise.reject(new Error("the host is not connected")) };
    const page = await mount(<BrowserAuthPanel bridge={bridge} hostLabel="Local" />);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("the host is not connected");
  });

  it("reads another host bridge's browser when swapped, and drops what was said of the first", async () => {
    const host1 = browserHost({ state: "ready" });
    const host2 = browserHost({ state: "stopped" });
    const page = await mount(<BrowserAuthPanel bridge={host1.bridge} hostLabel="Host A" />);
    expect(stateOf(page)?.textContent).toBe("Connected");
    const letGo = host2.hold("browserAuthStatus");
    await show(<BrowserAuthPanel bridge={host2.bridge} hostLabel="Host B" />);
    expect(stateOf(page)).toBeNull();
    expect(host2.of("browserAuthStatus")).toEqual([{ op: "browserAuthStatus" }]);
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Stopped");
  });

  it("on a host with no screen, shows the running browser in the remote viewer and reads the state again when it stops", async () => {
    const host = browserHost({ interactiveViewerAvailable: true, sameUserNotice: HOST_NOTICE });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    // Offered while there is a window to see, not before.
    expect(button(page, "Open remote viewer")).toBeUndefined();
    await press(button(page, "Open browser"));
    expect(lineOf(page)).toEqual(["Linux Box has no screen: open the remote viewer to see the browser's window."]);
    // The viewer is what shows it here: that is the way on.
    expect(button(page, "Open remote viewer")?.className).toBe("primary-button");
    expect(button(page, "Show browser")?.className).toBe("quiet-button");
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);

    await press(button(page, "Open remote viewer"));
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(viewerOf(page)?.closest("dialog")?.open).toBe(true);
    expect(viewerOf(page)?.querySelector(".browser-host")?.textContent).toBe("Host: Linux Box");
    await host.frame("v-1", 1, "AAAA");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,AAAA");

    const reads = host.of("browserAuthStatus").length;
    // The state is read again once the viewer has stopped, and the panel is not held for it:
    // the keyboard goes back where the viewer was opened from, and stays there.
    const letGo = host.hold("browserAuthStatus");
    await press(button(viewerOf(page) as HTMLElement, "Stop viewer"));
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(host.of("browserAuthStop")).toEqual([]);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserAuthStatus")).toHaveLength(reads + 1);
    expect(button(page, "Open remote viewer")?.disabled).toBe(false);
    expect(document.activeElement).toBe(button(page, "Open remote viewer"));
    // What is asked meanwhile is what is shown: the read that was overtaken says nothing more.
    await press(button(page, "Stop"));
    expect(stateOf(page)?.textContent).toBe("Stopped");
    host.become({ state: "ready" });
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Stopped");
  });

  it.each<BrowserAuthState>(["awaitingSetup", "awaitingAllow", "ready", "disconnected"])("opens the remote viewer again after it was closed, in %s", async (state) => {
    const host = browserHost({ state, interactiveViewerAvailable: true });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    for (const time of [1, 2]) {
      await press(button(page, "Open remote viewer"));
      expect(viewerOf(page)).not.toBeNull();
      expect(host.of("browserViewerStart")).toHaveLength(time);
      await press(button(viewerOf(page) as HTMLElement, "Stop viewer"));
      expect(viewerOf(page)).toBeNull();
      expect(stateOf(page)?.dataset.state).toBe(state);
    }
    // Closing the view is not closing the browser.
    expect(host.of("browserAuthStop")).toEqual([]);
  });

  it("keeps the remote viewer open while the browser goes from one state to the next, for as long as it runs", async () => {
    const host = browserHost({ state: "awaitingSetup", interactiveViewerAvailable: true });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    await press(button(page, "Open remote viewer"));
    for (const state of ["awaitingAllow", "ready", "disconnected", "starting"] as const) {
      await host.tell({ state });
      expect(viewerOf(page)).not.toBeNull();
    }
    expect(host.of("browserViewerStart")).toHaveLength(1);
    await host.tell({ state: "idle" });
    expect(viewerOf(page)).toBeNull();
  });

  it("shows what the viewer's stop left on the host, when nothing else was asked meanwhile", async () => {
    const host = browserHost({ state: "ready", interactiveViewerAvailable: true });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    await press(button(page, "Open remote viewer"));
    // The browser went away under the viewer: closing it shows so, with no Refresh.
    host.become({ state: "idle" });
    await press(button(viewerOf(page) as HTMLElement, "Stop viewer"));
    expect(stateOf(page)?.textContent).toBe("Not open");
  });

  it("shows what the host tells of its browser by itself, with nothing read again", async () => {
    const host = browserHost({ state: "awaitingAllow" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(stateOf(page)?.textContent).toBe("Waiting for Allow");
    // Allowed in Chrome, then cleared from another window: each is shown as it is told.
    await host.tell({ state: "ready" });
    expect(stateOf(page)?.textContent).toBe("Connected");
    expect(stepOf(page)).toBeNull();
    await host.tell({ state: "idle" });
    expect(stateOf(page)?.textContent).toBe("Not open");
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    // Gone with the panel: nothing listens after it.
    act(() => root?.unmount());
    expect(host.listening()).toBe(0);
  });

  it("never goes back to a snapshot older than the one it shows, answered late or told late", async () => {
    const before: BrowserAuthSessionView = { state: "awaitingAllow", browserRunning: true, interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 1 };
    const host = browserHost(before);
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(stateOf(page)?.textContent).toBe("Waiting for Allow");
    // A read is under way when the owner allows it: its answer was taken before that, and lands after.
    host.answerOnce("browserAuthStatus", before);
    const letGo = host.hold("browserAuthStatus");
    await press(button(page, "Refresh"));
    await host.tell({ state: "ready" });
    expect(stateOf(page)?.textContent).toBe("Connected");
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Connected");
    expect(stepOf(page)).toBeNull();
    // The same of an event that lands late.
    await host.late(before);
    expect(stateOf(page)?.textContent).toBe("Connected");
    // What is newer is taken as before.
    await host.tell({ state: "stopped" });
    expect(stateOf(page)?.textContent).toBe("Stopped");
  });
});

describe("what is taken and shown of the CF4 browser", () => {
  const at = (updatedAtMs: number): BrowserAuthSessionView => ({ state: "idle", browserRunning: false, interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs });

  it("takes a snapshot the host stamped no earlier than the one held, and keeps the one held against an older", () => {
    expect(newerBrowserAuth(null, at(5))).toEqual(at(5));
    expect(newerBrowserAuth(at(5), at(6))).toEqual(at(6));
    // The same stamp is the same word told again: taken, as an answer to a read is.
    const again = { ...at(5), viewerTokenActive: true };
    expect(newerBrowserAuth(at(5), again)).toBe(again);
    const held = at(5);
    expect(newerBrowserAuth(held, at(4))).toBe(held);
  });

  it("shows a page's site and path, and never its query or fragment", () => {
    expect(displaySafeUrl("https://accounts.example.com/signin?continue=billing&token=s3cret#step-2")).toBe("https://accounts.example.com/signin");
    expect(displaySafeUrl("https://user:pw@Accounts.Example.com:443/a/b?x=1")).toBe("https://accounts.example.com/a/b");
    expect(displaySafeUrl("http://localhost:8080/?token=s3cret")).toBe("http://localhost:8080");
    expect(displaySafeUrl("https://accounts.example.com#token=s3cret")).toBe("https://accounts.example.com");
    expect(displaySafePath("https://accounts.example.com/signin?token=s3cret")).toBe("/signin");
    expect(displaySafePath("https://accounts.example.com/?token=s3cret")).toBe("");
  });

  it("shows nothing of what is no web address", () => {
    for (const raw of ["", "accounts.example.com/signin?token=s3cret", "data:text/html,token=s3cret", "javascript:alert('s3cret')"]) {
      expect(displaySafeUrl(raw)).toBe("");
      expect(displaySafePath(raw)).toBe("");
    }
  });
});

describe("BrowserAuthPanel stale replies & live viewer teardown", () => {
  it("drops a stale browserAuthOpen reply superseded by a newer event: no stale announcement", async () => {
    const host = browserHost({ state: "idle", interactiveViewerAvailable: true, updatedAtMs: 1 });
    const staleOpened: BrowserAuthSessionView = {
      state: "awaitingAllow",
      browserRunning: true,
      interactiveViewerAvailable: true,
      viewerTokenActive: false,
      updatedAtMs: 2,
    };
    host.answerOnce("browserAuthOpen", staleOpened);
    const releaseOpen = host.hold("browserAuthOpen");
    const said: string[] = [];

    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless onSaid={(words) => said.push(words)} />);
    await press(button(page, "Open browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen" }]);

    // While browserAuthOpen is still in flight, the host transitions to Stopped at a newer timestamp.
    await host.late({
      state: "stopped",
      browserRunning: false,
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: 3,
    });
    expect(stateOf(page)?.textContent).toBe("Stopped");

    // Now the stale Open reply resolves: it must NOT overwrite state or announce opened.
    releaseOpen();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(said).toEqual([]);
  });

  it("unmounts an open remote viewer immediately when a host event says the browser ended", async () => {
    const host = browserHost({ state: "ready", interactiveViewerAvailable: true, updatedAtMs: 1 });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    await press(button(page, "Open remote viewer"));
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await host.tell({ state: "stopped" });
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(viewerOf(page)).toBeNull();
  });
});

describe("BrowserAuthDialog", () => {
  /** A host that says what it is when asked, and counts how often it was. */
  const screenHost = (isHeadless: boolean) => {
    const host = browserHost();
    let asked = 0;
    const bridge: Bridge = {
      onEvent: host.bridge.onEvent,
      request: async (req) => {
        if (req.op !== "hostCapabilitiesGet") {
          return host.bridge.request(req);
        }
        asked += 1;
        return { kind: "hostCapabilities", view: { settings: { browserUse: "consensflow", computerUse: "native", revision: 0 }, nativeMemoryEnabled: false, rows: [], hostPlatform: "linux/x86_64", isHeadless, authBrowserSupported: true } };
      },
    };
    return { ...host, bridge, asked: () => asked };
  };
  const hostSaid = (page: ParentNode) => page.querySelector(".browser-auth .browser-host")?.textContent;

  it("asks the host whether it has a screen, where whoever drew it was not told", async () => {
    const host = screenHost(true);
    const page = await mount(<BrowserAuthDialog bridge={host.bridge} hostLabel="Linux Box" onClose={() => undefined} />);
    expect(page.querySelector("dialog h2")?.textContent).toBe("CF4 browser");
    expect(host.asked()).toBe(1);
    expect(hostSaid(page)).toBe("Host: Linux Box (no screen)");
  });

  it("does not ask where it was told", async () => {
    const told = screenHost(false);
    const page = await mount(<BrowserAuthDialog bridge={told.bridge} hostLabel="Linux Box" isHeadless onClose={() => undefined} />);
    expect(told.asked()).toBe(0);
    expect(hostSaid(page)).toBe("Host: Linux Box (no screen)");
  });

  it("closes cleanly when Close is pressed and reads status for manual profile maintenance", async () => {
    const host = screenHost(false);
    let closed = 0;
    const page = await mount(<BrowserAuthDialog bridge={host.bridge} hostLabel="Local" isHeadless={false} onClose={() => (closed += 1)} />);
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    await press(button(page.querySelector(".browser-dialog-head") as HTMLElement, "Close"));
    expect(closed).toBe(1);
  });
});

describe("BrowserViewerModal", () => {
  async function open(host: ReturnType<typeof browserHost>, props: Partial<React.ComponentProps<typeof BrowserViewerModal>> = {}) {
    const closes = { closed: 0, stopped: 0 };
    const element = (
      <BrowserViewerModal bridge={host.bridge} hostLabel="Linux Box" onClose={() => (closes.closed += 1)} onStopped={() => (closes.stopped += 1)} {...props} />
    );
    const page = await mount(element);
    return { page, closes };
  }

  it("starts a viewer when shown, and says the host, the screen's size and that it is connected", async () => {
    const host = browserHost();
    const { page } = await open(host);
    expect(host.sent).toEqual([{ op: "browserViewerStart" }]);
    const viewer = viewerOf(page);
    expect(viewer?.closest("dialog")?.open).toBe(true);
    expect(viewer?.querySelector("h2")?.textContent).toBe("CF4 browser, remote view");
    expect(viewer?.querySelector(".browser-host")?.textContent).toBe("Host: Linux Box");
    expect(viewer?.querySelector(".browser-viewer-size")?.textContent).toBe("1280 × 800");
    expect(viewer?.dataset.phase).toBe("waiting");
    expect(viewer?.querySelector(".browser-viewer-phase")?.textContent).toBe("Waiting for the first frame…");
    expect(viewer?.textContent).toContain("Connected to Linux Box. Waiting for the first frame…");
    // The keys are the remote browser's from the start, and its surface says what it is.
    expect(document.activeElement).toBe(surfaceOf(page));
    expect(surfaceOf(page)?.getAttribute("role")).toBe("application");
    expect(surfaceOf(page)?.getAttribute("aria-label")).toBe("CF4 browser on Linux Box");
    // Honest about where the frames go.
    expect(viewer?.querySelector(".browser-viewer-foot")?.textContent).toContain(
      "Frames reach this window only, over ConsensFlow's own authenticated connection to Linux Box. They are never sent to agents.",
    );
    expect(viewer?.querySelector(".browser-viewer-foot")?.textContent).toContain("Esc stops the viewer.");
  });

  it("asks for a screen the size of the room it has, within what a sign-in page needs", async () => {
    const sized = (width: number, height: number) => {
      Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => width });
      Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => height });
    };
    try {
      sized(1144.4, 702);
      const host = browserHost();
      const { page } = await open(host);
      expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart", cols: 1144, rows: 702 }]);
      expect(viewerOf(page)?.querySelector(".browser-viewer-size")?.textContent).toBe("1144 × 702");
      act(() => root?.unmount());
      document.body.replaceChildren();

      // A small window still gets a screen a sign-in page fits, shown smaller; a huge one is not asked for whole.
      sized(520, 300);
      const small = browserHost();
      await open(small);
      expect(small.of("browserViewerStart")).toEqual([{ op: "browserViewerStart", cols: 800, rows: 600 }]);
      act(() => root?.unmount());
      document.body.replaceChildren();
      sized(4000, 3000);
      const huge = browserHost();
      await open(huge);
      expect(huge.of("browserViewerStart")).toEqual([{ op: "browserViewerStart", cols: 1920, rows: 1200 }]);
    } finally {
      delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
      delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    }
  });

  it("draws its own viewer's frames, newest only: another viewer's, and one out of order, are not drawn", async () => {
    const host = browserHost();
    const { page } = await open(host);
    expect(frameOf(page)).toBeNull();

    await host.frame("v-9", 1, "OTHER");
    expect(frameOf(page)).toBeNull();

    await host.frame("v-1", 5, "FIVE");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,FIVE");
    expect(viewerOf(page)?.dataset.phase).toBe("live");
    expect(viewerOf(page)?.querySelector(".browser-viewer-phase")?.textContent).toBe("Live");

    // Late, or said twice: the newer one stays.
    await host.frame("v-1", 4, "FOUR");
    await host.frame("v-1", 5, "FIVE-AGAIN");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,FIVE");
    await host.frame("v-9", 9, "OTHER");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,FIVE");

  });

  it("takes a frame smaller than the screen for the same screen: the pointer goes where it is on the screen", async () => {
    const host = browserHost();
    const { page } = await open(host);
    // The host halves a frame that would be too large to send. The screen is the size it was.
    await host.frame("v-1", 1, "HALF", 640, 400);
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,HALF");
    expect(viewerOf(page)?.querySelector(".browser-viewer-size")?.textContent).toBe("1280 × 800");
    // Drawn where a full frame would be, and a press in its middle is one in the screen's middle.
    place(frameOf(page));
    await fire(frameOf(page), pointer("pointerdown", 420, 250));
    await fire(frameOf(page), pointer("pointerup", 739.9, 449.9));
    expect(host.inputs()).toEqual([
      { kind: "mouseButton", x: 640, y: 400, button: 0, pressed: true },
      { kind: "mouseButton", x: 1279, y: 799, button: 0, pressed: false },
    ]);
  });

  it("draws a frame that came before the host had named the viewer, if it is this viewer's", async () => {
    const host = browserHost();
    const letGo = host.hold("browserViewerStart");
    const { page } = await open(host);
    expect(viewerOf(page)?.dataset.phase).toBe("starting");
    expect(viewerOf(page)?.textContent).toContain("Starting the viewer on Linux Box…");
    await host.frame("v-1", 3, "EARLY");
    expect(frameOf(page)).toBeNull();
    letGo();
    await settle();
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,EARLY");
    // And nothing older after it.
    await host.frame("v-1", 2, "OLDER");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,EARLY");
  });

  it("sends the pointer where it is on the remote screen: scaled to the frame, whole pixels, kept inside it", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    place(frameOf(page));

    // Drawn at half size from (100, 50): the middle of the picture is the middle of the screen.
    await fire(frameOf(page), pointer("pointerdown", 420, 250));
    await fire(frameOf(page), pointer("pointerup", 420, 250));
    expect(host.inputs()).toEqual([
      { kind: "mouseButton", x: 640, y: 400, button: VIEWER_BUTTONS.left, pressed: true },
      { kind: "mouseButton", x: 640, y: 400, button: VIEWER_BUTTONS.left, pressed: false },
    ]);

    // The corners, a place between two pixels, and a release outside the picture (held by the press).
    await fire(frameOf(page), pointer("pointerdown", 100, 50, 2));
    await fire(frameOf(page), pointer("pointerup", 900, 700, 2));
    await fire(frameOf(page), pointer("pointerdown", 100.6, 449.9, 1));
    await fire(frameOf(page), pointer("pointerup", 20, 10, 1));
    expect(host.inputs().slice(2)).toEqual([
      { kind: "mouseButton", x: 0, y: 0, button: VIEWER_BUTTONS.right, pressed: true },
      { kind: "mouseButton", x: 1279, y: 799, button: VIEWER_BUTTONS.right, pressed: false },
      { kind: "mouseButton", x: 1, y: 799, button: VIEWER_BUTTONS.middle, pressed: true },
      { kind: "mouseButton", x: 0, y: 0, button: VIEWER_BUTTONS.middle, pressed: false },
    ]);
    // Buttons the remote screen has no use for are not sent, nor a release with no press.
    await fire(frameOf(page), pointer("pointerdown", 420, 250, 3));
    await fire(frameOf(page), pointer("pointerup", 420, 250, 3));
    await fire(frameOf(page), pointer("pointerup", 420, 250, 0));
    expect(host.inputs()).toHaveLength(6);
    expect(host.of("browserViewerInput").every((one) => one.viewer_id === "v-1")).toBe(true);
    // The window's own menu does not open over the remote one.
    const menu = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    await fire(frameOf(page), menu);
    expect(menu.defaultPrevented).toBe(true);
  });

  it("sends the first move at once, and those that follow closely as one, where the pointer came to rest", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    place(frameOf(page));

    vi.useFakeTimers();
    try {
      await fire(frameOf(page), pointer("pointermove", 110, 60));
      expect(host.inputs()).toEqual([{ kind: "mouseMove", x: 20, y: 20 }]);
      for (let step = 1; step <= 20; step += 1) {
        await fire(frameOf(page), pointer("pointermove", 110 + step * 10, 60 + step * 5));
      }
      expect(host.inputs()).toHaveLength(1);
      await advancePace();
      expect(host.inputs()).toEqual([
        { kind: "mouseMove", x: 20, y: 20 },
        { kind: "mouseMove", x: 420, y: 220 },
      ]);
      // Nothing more is sent of a pointer that rests.
      await advancePace();
      expect(host.inputs()).toHaveLength(2);

      // A press does not wait for a move held back: the move goes first, then the press.
      await fire(frameOf(page), pointer("pointermove", 200, 100));
      await fire(frameOf(page), pointer("pointermove", 300, 150));
      await fire(frameOf(page), pointer("pointerdown", 300, 150));
      expect(host.inputs().slice(2)).toEqual([
        { kind: "mouseMove", x: 200, y: 100 },
        { kind: "mouseMove", x: 400, y: 200 },
        { kind: "mouseButton", x: 400, y: 200, button: 0, pressed: true },
      ]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("sends a wheel turn as one event a notch, and keeps it from scrolling the window", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    place(frameOf(page));
    const wheel = (deltaY: number, init: WheelEventInit = {}) => new WheelEvent("wheel", { bubbles: true, cancelable: true, clientX: 420, clientY: 250, deltaY, ...init });
    const down = { kind: "wheel", x: 640, y: 400, dx: 0, dy: 53 };

    vi.useFakeTimers();
    try {
      // The host makes one notch of each event, whatever it says: a mouse wheel's turn of two
      // notches' worth is two events, and what is left of it is kept for the next turn.
      const first = wheel(120);
      await fire(frameOf(page), first);
      expect(first.defaultPrevented).toBe(true);
      expect(host.inputs()).toEqual([down, down]);

      // A trackpad's many small turns scroll the remote page no further than they would this one:
      // nothing is sent until they add up to a notch (14 were left of the first turn).
      for (let turn = 0; turn < 9; turn += 1) {
        const small = wheel(4);
        await fire(frameOf(page), small);
        expect(small.defaultPrevented).toBe(true);
      }
      await advancePace();
      expect(host.inputs()).toHaveLength(2);
      await fire(frameOf(page), wheel(3));
      await advancePace();
      expect(host.inputs().slice(2)).toEqual([down]);

      // Up, sideways, and both at once: each way by its own notches.
      await fire(frameOf(page), wheel(-106, { deltaX: 60 }));
      await advancePace();
      expect(host.inputs().slice(3)).toEqual([
        { kind: "wheel", x: 640, y: 400, dx: 53, dy: -53 },
        { kind: "wheel", x: 640, y: 400, dx: 0, dy: -53 },
      ]);

      // Told in lines, three to a notch.
      await fire(frameOf(page), wheel(4, { deltaMode: WheelEvent.DOM_DELTA_LINE }));
      await advancePace();
      expect(host.inputs().slice(5)).toEqual([down]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("sends typed characters as text and named keys as keys, with what is held beside them", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    const surface = surfaceOf(page);

    // A character is what it types, once: no press and release of its key.
    const letter = key("keydown", "a");
    await fire(surface, letter);
    await fire(surface, key("keyup", "a"));
    expect(letter.defaultPrevented).toBe(true);
    await fire(surface, key("keydown", "A", { shiftKey: true }));
    await fire(surface, key("keyup", "A", { shiftKey: true }));
    await fire(surface, key("keydown", " "));
    // AltGr reads as Control with Alt and types a character all the same, and so does Option on a Mac.
    await fire(surface, key("keydown", "@", { ctrlKey: true, altKey: true, modifierAltGraph: true }));
    await fire(surface, key("keydown", "@", { altKey: true }));
    await fire(surface, key("keyup", "@", { altKey: true }));
    expect(host.inputs()).toEqual([
      { kind: "text", text: "a" },
      { kind: "text", text: "A" },
      { kind: "text", text: " " },
      { kind: "text", text: "@" },
      { kind: "text", text: "@" },
    ]);

    // A named key is pressed and released, and says what is held with it.
    const tab = key("keydown", "Tab", { shiftKey: true });
    await fire(surface, tab);
    await fire(surface, key("keyup", "Tab", { shiftKey: true }));
    // Not the window's own Tab: the keyboard stays on the remote browser.
    expect(tab.defaultPrevented).toBe(true);
    await fire(surface, key("keydown", "Enter"));
    await fire(surface, key("keyup", "Enter"));
    await fire(surface, key("keydown", "a", { ctrlKey: true }));
    await fire(surface, key("keyup", "a", { ctrlKey: true }));
    await fire(surface, key("keydown", "ArrowLeft", { altKey: true, metaKey: true }));
    await fire(surface, key("keyup", "ArrowLeft"));
    expect(host.inputs().slice(5)).toEqual([
      { kind: "key", key: "Tab", pressed: true, modifiers: VIEWER_MODIFIERS.shift },
      { kind: "key", key: "Tab", pressed: false, modifiers: VIEWER_MODIFIERS.shift },
      { kind: "key", key: "Enter", pressed: true, modifiers: 0 },
      { kind: "key", key: "Enter", pressed: false, modifiers: 0 },
      { kind: "key", key: "a", pressed: true, modifiers: VIEWER_MODIFIERS.control },
      { kind: "key", key: "a", pressed: false, modifiers: VIEWER_MODIFIERS.control },
      { kind: "key", key: "ArrowLeft", pressed: true, modifiers: VIEWER_MODIFIERS.alt | VIEWER_MODIFIERS.meta },
      { kind: "key", key: "ArrowLeft", pressed: false, modifiers: 0 },
    ]);
    expect(VIEWER_MODIFIERS).toEqual({ shift: 1, control: 2, alt: 4, meta: 8 });
    expect(VIEWER_BUTTONS).toEqual({ left: 0, middle: 1, right: 2 });

    // The keys that only change others are not sent by themselves, nor one that types nothing yet.
    const before = host.inputs().length;
    for (const held of ["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock", "Dead", "Process", "Unidentified"]) {
      await fire(surface, key("keydown", held));
      await fire(surface, key("keyup", held));
    }
    expect(host.inputs()).toHaveLength(before);
  });

  it("sends what is pasted as text, once, leaving the paste shortcut to the window", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    const surface = surfaceOf(page);
    for (const chord of [{ metaKey: true }, { ctrlKey: true }]) {
      const shortcut = key("keydown", "v", chord);
      await fire(surface, shortcut);
      await fire(surface, key("keyup", "v", chord));
      // Left to the window, or no paste would follow it.
      expect(shortcut.defaultPrevented).toBe(false);
    }
    expect(host.inputs()).toEqual([]);

    const paste = Object.assign(new Event("paste", { bubbles: true, cancelable: true }), { clipboardData: { getData: (type: string) => (type === "text/plain" ? "correct horse battery" : "") } });
    await fire(surface, paste);
    expect(paste.defaultPrevented).toBe(true);
    expect(host.inputs()).toEqual([{ kind: "text", text: "correct horse battery" }]);
    // Nothing on the clipboard to type: nothing is sent.
    const pasted = (text: string) => Object.assign(new Event("paste", { bubbles: true, cancelable: true }), { clipboardData: { getData: () => text } });
    await fire(surface, pasted(""));
    await fire(surface, pasted("\r\n"));
    expect(host.inputs()).toHaveLength(1);

    // A line break is Enter on the remote side: one for each, and none at the end to send a form off.
    await fire(surface, pasted("first\r\nsecond\n\n"));
    expect(host.inputs().slice(1)).toEqual([{ kind: "text", text: "first\nsecond" }]);

    // The host types 512 characters of one text and drops the rest: a longer paste goes in parts,
    // whole characters each.
    const long = `${"k".repeat(511)}😀${"z".repeat(600)}`;
    await fire(surface, pasted(long));
    const parts = host.inputs().slice(2).map((one) => (one.kind === "text" ? one.text : ""));
    expect(parts.map((one) => [...one].length)).toEqual([512, 512, 88]);
    expect(parts[0]?.endsWith("😀")).toBe(true);
    expect(parts.join("")).toBe(long);
  });

  it("lets go, on the remote side, of what is still held when the keyboard leaves", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    place(frameOf(page));
    await fire(surfaceOf(page), key("keydown", "ArrowDown", { shiftKey: true }));
    await fire(frameOf(page), pointer("pointerdown", 420, 250));
    await act(async () => {
      surfaceOf(page)?.blur();
    });
    expect(host.inputs().slice(2)).toEqual([
      { kind: "mouseButton", x: 640, y: 400, button: 0, pressed: false },
      { kind: "key", key: "ArrowDown", pressed: false, modifiers: 0 },
    ]);
    // Let go once: the releases that come later say nothing more.
    await fire(surfaceOf(page), key("keyup", "ArrowDown"));
    await fire(frameOf(page), pointer("pointerup", 420, 250));
    expect(host.inputs()).toHaveLength(4);
  });

  it("stops the viewer at Escape, never sending Escape to the remote browser, and closes", async () => {
    const host = browserHost();
    const { page, closes } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    const escape = key("keydown", "Escape");
    await fire(surfaceOf(page), escape);
    await settle();
    expect(escape.defaultPrevented).toBe(true);
    expect(host.inputs()).toEqual([]);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(closes).toEqual({ closed: 1, stopped: 1 });

    // Gone with the page that drew it: stopped once, not again, and no longer listening.
    await show(null);
    expect(host.of("browserViewerStop")).toHaveLength(1);
    expect(closes).toEqual({ closed: 1, stopped: 1 });
    expect(host.listening()).toBe(0);
  });

  it("stops the viewer at Stop viewer, once however often it is pressed, and sends nothing after", async () => {
    const host = browserHost();
    const { page, closes } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    place(frameOf(page));
    const stop = button(page, "Stop viewer");
    expect(stop?.className).toBe("danger-button");
    // The host is told to stop before the page is told it closed.
    const letGo = host.hold("browserViewerStop");
    await press(stop);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(closes).toEqual({ closed: 1, stopped: 0 });
    await press(stop);
    // What still reaches a stopped viewer's picture goes nowhere.
    await fire(frameOf(page), pointer("pointerdown", 420, 250));
    await fire(surfaceOf(page), key("keydown", "Enter"));
    await host.frame("v-1", 2, "LATE");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    letGo();
    await settle();
    expect(host.of("browserViewerStop")).toHaveLength(1);
    expect(host.inputs()).toEqual([]);
    expect(closes).toEqual({ closed: 1, stopped: 1 });
  });

  it("starts one viewer where React runs every effect twice, and stops that one when it goes", async () => {
    const host = browserHost();
    const page = await mount(
      <StrictMode>
        <BrowserViewerModal bridge={host.bridge} hostLabel="Linux Box" onClose={() => undefined} />
      </StrictMode>,
    );
    expect(host.sent).toEqual([{ op: "browserViewerStart" }]);
    expect(viewerOf(page)?.dataset.phase).toBe("waiting");
    await host.frame("v-1", 1, "AAAA");
    expect(frameOf(page)?.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    await show(null);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
  });

  it("starts no viewer for a modal that is gone before it could ask", async () => {
    const host = browserHost();
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    // Shown and taken away in one turn: its effect has run, and what it would ask has not gone out yet.
    act(() => root?.render(<BrowserViewerModal bridge={host.bridge} hostLabel="Linux Box" onClose={() => undefined} />));
    expect(viewerOf(page)).not.toBeNull();
    act(() => root?.render(null));
    await settle();
    expect(host.sent).toEqual([]);
  });

  it("stops a viewer that goes with its page, without being asked to close", async () => {
    const host = browserHost();
    const { closes } = await open(host);
    await show(null);
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
    expect(closes).toEqual({ closed: 0, stopped: 1 });
  });

  it("stops a viewer the host started for a modal that had gone meanwhile", async () => {
    const host = browserHost();
    const letGo = host.hold("browserViewerStart");
    await open(host);
    await show(null);
    // Not named yet: there is nothing to stop.
    expect(host.of("browserViewerStop")).toEqual([]);
    letGo();
    await settle();
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
  });

  it("shows the host's own words when no viewer can start: how to install TigerVNC where Xvnc is missing", async () => {
    const host = browserHost();
    host.refuseNext("browserViewerStart", NO_XVNC);
    const { page, closes } = await open(host);
    const viewer = viewerOf(page);
    expect(viewer?.dataset.phase).toBe("failed");
    // Word for word, lines and all: it carries a command to run.
    expect(viewer?.querySelector('[role="alert"]')?.textContent).toBe(NO_XVNC);
    expect(viewer?.querySelector(".browser-viewer-phase")?.textContent).toBe("Not running");
    expect(viewer?.textContent).toContain("No viewer is running on Linux Box.");
    expect(frameOf(page)).toBeNull();
    // Nothing runs: the way out says Close, has the keyboard, and stops nothing. No browser is
    // there to type into, so nothing says to type, and the keys are not kept from the window.
    expect(button(page, "Stop viewer")).toBeUndefined();
    expect(button(page, "Close")?.className).toBe("quiet-button");
    expect(document.activeElement).toBe(button(page, "Close"));
    expect(surfaceOf(page)?.hasAttribute("tabindex")).toBe(false);
    expect(surfaceOf(page)?.hasAttribute("role")).toBe(false);
    expect(viewer?.querySelector(".browser-viewer-foot")?.textContent).not.toContain("then type");
    expect(viewer?.querySelector(".browser-viewer-foot")?.textContent).toContain("They are never sent to agents.");
    await press(button(page, "Close"));
    expect(closes).toEqual({ closed: 1, stopped: 0 });
    expect(host.of("browserViewerStop")).toEqual([]);
  });

  it("says the host's words when it refuses what was sent to a running viewer", async () => {
    const host = browserHost();
    const { page } = await open(host);
    await host.frame("v-1", 1, "AAAA");
    host.refuseNext("browserViewerInput", "the viewer v-1 has ended on the host");
    await fire(surfaceOf(page), key("keydown", "Enter"));
    await settle();
    expect(viewerOf(page)?.querySelector('[role="alert"]')?.textContent).toBe("the viewer v-1 has ended on the host");
    // Still stopped on the way out: the host is asked, whatever it holds.
    await press(button(page, "Stop viewer"));
    expect(host.of("browserViewerStop")).toEqual([{ op: "browserViewerStop", viewer_id: "v-1" }]);
  });
});
