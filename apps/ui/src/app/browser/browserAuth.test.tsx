// @vitest-environment jsdom
// This host's shared CF4 browser, on the owner's side (BCU-08, m-5229): the panel that opens it
// for sign-in, hands it back to agents, stops it and clears its host profile, and the remote view
// of it on a host with no screen, whose frames are drawn and whose pointer and keys are sent back.
// The panel also says which browser signed-in sessions run in (m-5361, G1): the vendor's own
// plainly, Chrome for Testing as a warning. Opened for a sign-in an agent waits for, it starts
// on the page asked for and opens the browser there by itself, once.

import { StrictMode, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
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

async function fill(input: HTMLInputElement | null | undefined, text: string): Promise<void> {
  expect(input).toBeTruthy();
  await act(async () => {
    if (input) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, text);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
}

async function fire(target: Element | null | undefined, event: Event): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.dispatchEvent(event);
  });
}

type BrowserRequest = Extract<
  HostRequest,
  { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthResume" | "browserAuthStop" | "browserAuthClear" | "browserViewerStart" | "browserViewerInput" | "browserViewerStop" }
>;

/** The host's own notice, as `cf-host` words it. */
const HOST_NOTICE =
  "Saved logins in the CF4 browser are shared across projects on this host. During manual sign-in, ConsensFlow suspends authenticated browser automation, captures, tracing, and diagnostics on this host (isolated disposable browser sessions remain available). Other processes running under the same OS user account on this host could still observe the browser profile or display.";

/** What a host with no `Xvnc` answers a viewer start with. */
const NO_XVNC = "The remote viewer needs TigerVNC on this host, and Xvnc was not found.\nInstall it, then open the viewer again:\n  sudo apt install tigervnc-standalone-server";

/**
 * A host that keeps one host-shared CF4 browser as the real one does: opened, it waits for the
 * owner's sign-in; resumed, it is the agents'; stopped, it keeps its profile; cleared, it has
 * none. It starts one viewer at a time and names each anew. It says frames when told to
 * (`frame`), can be slow to answer (`hold`), can refuse (`refuseNext`), and can answer with, or
 * say, a snapshot it no longer holds (`answerOnce`, `late`).
 */
function browserHost(start: Partial<BrowserAuthSessionView> = {}) {
  const sent: BrowserRequest[] = [];
  const listeners = new Set<(event: HostEvent) => void>();
  let session: BrowserAuthSessionView = {
    state: "idle",
    interactiveViewerAvailable: false,
    viewerTokenActive: false,
    updatedAtMs: 1,
    ...start,
  };
  let viewers = 0;
  const held = new Map<BrowserRequest["op"], Promise<void>>();
  const refusals = new Map<BrowserRequest["op"], string>();
  const scripted = new Map<BrowserRequest["op"], BrowserAuthSessionView>();
  const to = (state: BrowserAuthSessionView["state"]) => (session = { ...session, state, updatedAtMs: session.updatedAtMs + 1 });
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
        to("awaitingLogin");
        break;
      case "browserAuthResume":
        to("authenticated");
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
    /** The host changes the session by itself, as when a site ends a sign-in. */
    become: (change: Partial<BrowserAuthSessionView>) => (session = { ...session, ...change }),
    /** It changes it, and says so to whoever listens, as when it is resumed or cleared from elsewhere. */
    tell: async (change: Partial<BrowserAuthSessionView>) => {
      session = { ...session, ...change, updatedAtMs: session.updatedAtMs + 1 };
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
/** What the host says of the vendor's browser and of Chrome for Testing, as `cf-host` words them. */
const VENDOR_NOTICE = "Using Google Chrome with ConsensFlow's isolated host profile directory (never touches personal browser profiles).";
const CFT_NOTICE = "Using Chrome for Testing (trusted content only; no vendor auto-updates). Install a signed production browser (Chrome, Edge, or Brave) on this host for general real-account browsing.";
const urlOf = (page: ParentNode) => page.querySelector<HTMLInputElement>('input[name="browserAuthUrl"]');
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
    expect(stateOf(page)?.textContent).toBe("Idle");
    expect(stateOf(page)?.dataset.state).toBe("idle");
    expect(page.textContent).toContain("Not opened yet on Linux Box.");
    expect(page.textContent).toContain("saved logins are shared across projects on this host");
    // Nothing runs: there is nothing to stop.
    expect(button(page, "Stop")?.disabled).toBe(true);
    expect(button(page, "Open CF4 browser")?.disabled).toBe(false);
    expect(button(page, "Resume agent")).toBeUndefined();
  });

  it("names each of the five states", async () => {
    const names: Array<[BrowserAuthSessionView["state"], string]> = [
      ["idle", "Idle"],
      ["awaitingLogin", "Awaiting sign-in"],
      ["authenticated", "Authenticated"],
      ["expired", "Expired"],
      ["stopped", "Stopped"],
    ];
    for (const [state, name] of names) {
      const page = await mount(<BrowserAuthPanel bridge={browserHost({ state }).bridge} hostLabel="Local" />);
      expect(stateOf(page)?.dataset.state).toBe(state);
      expect(stateOf(page)?.textContent).toBe(name);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("always says, in plain words, that saved logins are shared across projects, what is paused, and that it is no isolation from the owner's other programs", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" />);
    // Its own words, where the host sends none: host-shared scope, what is paused, and no promise of isolation.
    expect(noticeOf(page)).toBe(
      "Saved logins in the CF4 browser are shared across projects on Linux Box. While you sign in, ConsensFlow pauses authenticated browser automation, captures, tracing, and diagnostics on this host (isolated disposable sessions stay available). This is not operating-system isolation: other programs running as your user on Linux Box could still read the browser's profile or see its window.",
    );
    // There in every state, and nothing to approve: it is said, not asked.
    for (const act of ["Open CF4 browser", "Resume agent", "Stop"]) {
      await press(button(page, act));
      expect(noticeOf(page)).toContain("shared across projects");
      expect(noticeOf(page)).toContain("This is not operating-system isolation");
    }
    expect(page.textContent).not.toMatch(/approve|allow this/i);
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
    const unsaid = browserHost({ persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Microsoft Edge" });
    const other = await mount(<BrowserAuthPanel bridge={unsaid.bridge} hostLabel="Local" />);
    expect(distributionOf(other)?.textContent).toBe("Signed-in sessions use Microsoft Edge, a vendor-signed browser. It runs in ConsensFlow's isolated profile, never your personal profiles.");
    expect(distributionOf(other)?.dataset.tone).toBeUndefined();
  });

  it("warns, in the host's words, that Chrome for Testing is for trusted content only, in every state", async () => {
    const host = browserHost({ persistentBrowserKind: "cftTrustedOnly", persistentBrowserLabel: "Chrome for Testing", persistentBrowserNotice: CFT_NOTICE });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    const said = distributionOf(page);
    expect(said?.dataset.kind).toBe("cftTrustedOnly");
    expect(said?.dataset.tone).toBe("warn");
    expect(said?.textContent).toBe(`Chrome for Testing: trusted content only. ${CFT_NOTICE}`);
    expect(said?.querySelector("strong")?.textContent).toBe("Chrome for Testing: trusted content only.");
    // A warning by its mark too, which is not the vendor's.
    expect(said?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    // Read, not announced as a failure; and the same-user notice is there as it was.
    expect(said?.getAttribute("role")).toBeNull();
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(noticeOf(page)).toContain("This is not operating-system isolation");

    // There while the owner signs in, once signed in, and when stopped: the browser is the same one.
    for (const [act, state] of [
      ["Open CF4 browser", "Awaiting sign-in"],
      ["Resume agent", "Authenticated"],
      ["Stop", "Stopped"],
    ] as const) {
      await press(button(page, act));
      expect(stateOf(page)?.textContent).toBe(state);
      expect(distributionOf(page)?.dataset.tone).toBe("warn");
      expect(distributionOf(page)?.textContent).toContain(CFT_NOTICE);
    }
    expect(host.sent.map((one) => one.op)).toEqual(["browserAuthStatus", "browserAuthOpen", "browserAuthResume", "browserAuthStop"]);
  });

  it("says the limits of Chrome for Testing itself where the host sends no words for them", async () => {
    const page = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "cftTrustedOnly" }).bridge} hostLabel="Linux Box" />);
    expect(distributionOf(page)?.dataset.tone).toBe("warn");
    expect(distributionOf(page)?.textContent).toBe(
      "Chrome for Testing: trusted content only. It gets no vendor auto-updates. Install a signed production browser (Chrome, Edge or Brave) on Linux Box for general real-account browsing.",
    );
  });

  it("tells the vendor's browser from Chrome for Testing by its mark, not by colour alone", async () => {
    const mark = (page: ParentNode) => [...(distributionOf(page)?.querySelectorAll("svg path") ?? [])].map((one) => one.getAttribute("d")).join(" ");
    const vendor = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" }).bridge} hostLabel="Local" />);
    const vendorMark = mark(vendor);
    act(() => root?.unmount());
    document.body.replaceChildren();
    const testing = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "cftTrustedOnly" }).bridge} hostLabel="Local" />);
    expect(vendorMark).not.toBe("");
    expect(mark(testing)).not.toBe("");
    expect(mark(testing)).not.toBe(vendorMark);
  });

  it("warns that there is no browser for signed-in sessions where the host says why, and says nothing where it does not", async () => {
    const why = "No Chrome, Edge or Brave was found on this host, and Chrome for Testing is not installed.";
    const told = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "unavailable", persistentBrowserNotice: why }).bridge} hostLabel="Linux Box" />);
    expect(distributionOf(told)?.dataset.kind).toBe("unavailable");
    expect(distributionOf(told)?.dataset.tone).toBe("warn");
    expect(distributionOf(told)?.textContent).toBe(`No browser for signed-in sessions on Linux Box. ${why}`);

    act(() => root?.unmount());
    document.body.replaceChildren();
    const untold = await mount(<BrowserAuthPanel bridge={browserHost({ persistentBrowserKind: "unavailable" }).bridge} hostLabel="Linux Box" />);
    expect(distributionOf(untold)).toBeNull();
    expect(stateOf(untold)?.textContent).toBe("Idle");
  });

  it("opens the CF4 browser with no start page, or with the one typed", async () => {
    const host = browserHost();
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" onSaid={(words) => said.push(words)} />);
    await press(button(page, "Open CF4 browser"));
    // Blank: no page is named, and the host opens its own.
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen" }]);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    expect(said).toEqual(["CF4 browser opened on Local. Sign in, then resume the agent."]);

    await fill(urlOf(page), "  https://accounts.example.com/login  ");
    // Enter in the field opens it, and sends no form this may stand in.
    const enter = key("keydown", "Enter");
    await fire(urlOf(page), enter);
    await settle();
    expect(enter.defaultPrevented).toBe(true);
    expect(host.of("browserAuthOpen").at(-1)).toEqual({ op: "browserAuthOpen", url: "https://accounts.example.com/login" });
  });

  it("says, while the owner signs in, that ConsensFlow is paused and saved logins are shared across projects, and hands the browser back at Resume agent", async () => {
    const host = browserHost();
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" onSaid={(words) => said.push(words)} />);
    expect(page.querySelector(".browser-auth-signin")).toBeNull();
    await press(button(page, "Open CF4 browser"));

    const signin = page.querySelector(".browser-auth-signin");
    expect(signin?.getAttribute("role")).toBe("status");
    expect(signin?.querySelector("strong")?.textContent).toBe(
      "Authenticated CF4 automation, captures, tracing, and diagnostics are paused while you sign in (isolated sessions stay available).",
    );
    expect(signin?.textContent).toContain("Sign in in the browser window on Local.");
    expect(signin?.textContent).toContain("Saved logins are shared across projects on Local.");
    // A host with a screen has a window to sign in to: no remote viewer is offered.
    expect(button(page, "Open remote viewer")).toBeUndefined();
    expect(button(page, "Stop")?.disabled).toBe(false);

    await press(button(page, "Resume agent"));
    expect(host.of("browserAuthResume")).toEqual([{ op: "browserAuthResume" }]);
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    expect(page.querySelector(".browser-auth-signin")).toBeNull();
    expect(page.textContent).toContain("Signed in. Saved logins are shared across projects on Local");
    expect(said.at(-1)).toBe("Sign-in handed back: agents resume with the saved CF4 browser session.");
  });

  it("on a headless host without Xvnc, explains how to install the remote viewer instead of claiming a local window exists", async () => {
    const host = browserHost({ state: "awaitingLogin", interactiveViewerAvailable: false });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    const signin = page.querySelector(".browser-auth-signin");
    expect(signin?.textContent).toContain("Linux Box has no screen and no interactive remote viewer (Xvnc) is available yet");
    expect(signin?.textContent).toContain("tigervnc-standalone-server");
    expect(signin?.textContent).not.toContain("Sign in in the browser window");
    expect(button(page, "Open remote viewer")).toBeUndefined();
  });

  it("stops the browser and says its profile is kept", async () => {
    const host = browserHost({ state: "authenticated" });
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" onSaid={(words) => said.push(words)} />);
    await press(button(page, "Stop"));
    expect(host.of("browserAuthStop")).toEqual([{ op: "browserAuthStop" }]);
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(page.textContent).toContain("Not running. The saved profile is kept on Linux Box.");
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
    expect(confirm()?.textContent).toContain("saved sign-ins are removed for all projects on this host");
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
    expect(stateOf(page)?.textContent).toBe("Idle");
  });

  it("tells the owner to open the browser again when the saved sign-in has expired", async () => {
    const host = browserHost({ state: "expired" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(stateOf(page)?.textContent).toBe("Expired");
    expect(page.querySelector('.browser-auth-line[data-tone="warn"]')?.textContent).toBe(
      "The saved sign-in has expired. Open the CF4 browser again and sign in to renew it. Until then agents work signed out.",
    );
    await press(button(page, "Open CF4 browser"));
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
  });

  it("reads the state again at Refresh: what the host changed by itself is then shown", async () => {
    const host = browserHost({ state: "authenticated" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    host.become({ state: "expired" });
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    await press(button(page, "Refresh"));
    expect(stateOf(page)?.textContent).toBe("Expired");
    expect(host.of("browserAuthStatus")).toHaveLength(2);
  });

  it("says the host's words when it refuses, and goes on working", async () => {
    const host = browserHost();
    host.refuseNext("browserAuthStatus", "CF4 host-private browser adapter is not configured yet");
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("CF4 host-private browser adapter is not configured yet");
    expect(stateOf(page)).toBeNull();
    // Nothing is known of the browser: nothing is done to it until it is read.
    expect(button(page, "Open CF4 browser")?.disabled).toBe(true);
    await press(button(page, "Refresh"));
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(stateOf(page)?.textContent).toBe("Idle");

    host.refuseNext("browserAuthOpen", "no browser is installed on this host");
    await press(button(page, "Open CF4 browser"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("no browser is installed on this host");
    expect(stateOf(page)?.textContent).toBe("Idle");
    await press(button(page, "Open CF4 browser"));
    expect(page.querySelector('[role="alert"]')).toBeNull();
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");

    // When a transition fails because the host already transitioned (e.g. interrupted handover -> stopped),
    // the panel refreshes status so stale AwaitingLogin controls are replaced while keeping the error alert.
    host.become({ state: "stopped" });
    host.refuseNext("browserAuthResume", "the manual browser did not exit cleanly");
    await press(button(page, "Resume agent"));
    await settle();
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("the manual browser did not exit cleanly");
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(button(page, "Resume agent")).toBeUndefined();
  });

  it("says so when the host cannot be reached at all", async () => {
    const bridge: Bridge = { onEvent: () => () => undefined, request: () => Promise.reject(new Error("the host is not connected")) };
    const page = await mount(<BrowserAuthPanel bridge={bridge} hostLabel="Local" />);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("the host is not connected");
  });

  it("asks a host too old for the CF4 browser nothing, and says why", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Old Box" supported={false} />);
    expect(page.textContent).toContain("The host on Old Box is too old for the CF4 browser. Update it, then open this again.");
    expect(page.querySelector(".browser-host")?.textContent).toBe("Host: Old Box");
    expect(page.querySelectorAll("button, input")).toHaveLength(0);
    expect(host.sent).toEqual([]);
  });

  it("reads another host bridge's browser when swapped, and drops what was said of the first", async () => {
    const host1 = browserHost({ state: "authenticated" });
    const host2 = browserHost({ state: "stopped" });
    const page = await mount(<BrowserAuthPanel bridge={host1.bridge} hostLabel="Host A" />);
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    const letGo = host2.hold("browserAuthStatus");
    await show(<BrowserAuthPanel bridge={host2.bridge} hostLabel="Host B" />);
    expect(stateOf(page)).toBeNull();
    expect(host2.of("browserAuthStatus")).toEqual([{ op: "browserAuthStatus" }]);
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Stopped");
  });

  it("on a host with no screen, signs in through the remote viewer and reads the state again when it stops", async () => {
    const host = browserHost({ interactiveViewerAvailable: true, sameUserNotice: HOST_NOTICE });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    // Offered while the owner is to sign in, not before.
    expect(button(page, "Open remote viewer")).toBeUndefined();
    await press(button(page, "Open CF4 browser"));
    expect(page.querySelector(".browser-auth-signin")?.textContent).toContain("Linux Box has no screen: open the remote viewer and sign in there.");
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
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserAuthStatus")).toHaveLength(reads + 1);
    expect(button(page, "Open remote viewer")?.disabled).toBe(false);
    expect(document.activeElement).toBe(button(page, "Open remote viewer"));
    // What is asked meanwhile is what is shown: the read that was overtaken says nothing more.
    await press(button(page, "Resume agent"));
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    host.become({ state: "expired" });
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Authenticated");
  });

  it("shows what the viewer's stop left on the host, when nothing else was asked meanwhile", async () => {
    const host = browserHost({ state: "awaitingLogin", interactiveViewerAvailable: true });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless />);
    await press(button(page, "Open remote viewer"));
    // The browser went away under the viewer: closing it shows so, with no Refresh.
    host.become({ state: "stopped" });
    await press(button(viewerOf(page) as HTMLElement, "Stop viewer"));
    expect(stateOf(page)?.textContent).toBe("Stopped");
  });

  it("shows what the host tells of its browser by itself, with nothing read again", async () => {
    const host = browserHost({ state: "awaitingLogin" });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    // Resumed from another window, then cleared: each is shown as it is told.
    await host.tell({ state: "authenticated" });
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    expect(button(page, "Resume agent")).toBeUndefined();
    await host.tell({ state: "idle" });
    expect(stateOf(page)?.textContent).toBe("Idle");
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    // Gone with the panel: nothing listens after it.
    act(() => root?.unmount());
    expect(host.listening()).toBe(0);
  });

  it("never goes back to a snapshot older than the one it shows, answered late or told late", async () => {
    const before: BrowserAuthSessionView = { state: "awaitingLogin", interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 1 };
    const host = browserHost(before);
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" />);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    // A read is under way when the sign-in is resumed elsewhere: its answer was taken before that, and lands after.
    host.answerOnce("browserAuthStatus", before);
    const letGo = host.hold("browserAuthStatus");
    await press(button(page, "Refresh"));
    await host.tell({ state: "authenticated" });
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    letGo();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    expect(button(page, "Resume agent")).toBeUndefined();
    // The same of an event that lands late.
    await host.late(before);
    expect(stateOf(page)?.textContent).toBe("Authenticated");
    // What is newer is taken as before.
    await host.tell({ state: "expired" });
    expect(stateOf(page)?.textContent).toBe("Expired");
  });
});

describe("what is taken and shown of the CF4 browser", () => {
  const at = (updatedAtMs: number): BrowserAuthSessionView => ({ state: "idle", interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs });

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

const SIGN_IN = "https://accounts.example.com/signin?continue=billing&token=s3cret#step-2";
/** As much of it as is shown. */
const SIGN_IN_SHOWN = "https://accounts.example.com/signin";
/** What is said under the start page while the page asked for is the one that will be opened. */
const hintOf = (page: ParentNode) => page.querySelector(".browser-auth-open .dialog-help");

describe("BrowserAuthPanel, opened for a sign-in an agent waits for", () => {
  it("starts on the page asked for, and only reads the host until it is told to open", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} />);
    expect(urlOf(page)?.value).toBe(SIGN_IN_SHOWN);
    expect(host.sent).toEqual([{ op: "browserAuthStatus" }]);
    expect(stateOf(page)?.textContent).toBe("Idle");
    await press(button(page, "Open CF4 browser"));
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN }]);
  });

  it("shows the page's site and path only, and opens the whole page all the same, by its button or by Enter", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} />);
    const nothingMoreShown = () => {
      expect(urlOf(page)?.value).toBe(SIGN_IN_SHOWN);
      // Not in what is read, and not in any attribute either.
      expect(page.innerHTML).not.toMatch(/continue=|token|s3cret|step-2/);
    };
    nothingMoreShown();
    // Said under the field, and to whoever is read the field: more is opened than is shown.
    expect(hintOf(page)?.textContent).toBe("Opens the page the agent asked for. What follows “?” or “#” in its address is not shown. Type another page to open that instead.");
    expect(urlOf(page)?.getAttribute("aria-describedby")).toBe(hintOf(page)?.id);
    await press(button(page, "Open CF4 browser"));
    await fire(urlOf(page), key("keydown", "Enter"));
    await settle();
    expect(host.of("browserAuthOpen")).toEqual([
      { op: "browserAuthOpen", url: SIGN_IN },
      { op: "browserAuthOpen", url: SIGN_IN },
    ]);
    nothingMoreShown();
  });

  it("opens what is typed once the start page is typed over, and no more of the page asked for", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} />);
    await fill(urlOf(page), "https://accounts.example.com/login");
    expect(hintOf(page)).toBeNull();
    expect(urlOf(page)?.hasAttribute("aria-describedby")).toBe(false);
    await press(button(page, "Open CF4 browser"));
    // Typed back to what was shown, it is what is shown that is opened: the rest was let go of.
    await fill(urlOf(page), SIGN_IN_SHOWN);
    await press(button(page, "Open CF4 browser"));
    // Emptied, the browser is opened on no page at all.
    await fill(urlOf(page), "  ");
    await press(button(page, "Open CF4 browser"));
    expect(host.of("browserAuthOpen")).toEqual([
      { op: "browserAuthOpen", url: "https://accounts.example.com/login" },
      { op: "browserAuthOpen", url: SIGN_IN_SHOWN },
      { op: "browserAuthOpen" },
    ]);
  });

  it("opens the browser on that page by itself, once, and says so: the answer is the state, so nothing is read", async () => {
    const host = browserHost();
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={`  ${SIGN_IN} `} autoOpen onSaid={(words) => said.push(words)} />);
    expect(host.sent).toEqual([{ op: "browserAuthOpen", url: SIGN_IN }]);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    expect(said).toEqual(["CF4 browser opened on Local. Sign in, then resume the agent."]);
    // Shown again with the same wish, it is not opened a second time.
    await show(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} autoOpen onSaid={(words) => said.push(words)} />);
    expect(host.sent).toHaveLength(1);
  });

  it("opens it once where React runs every effect twice", async () => {
    const host = browserHost({ interactiveViewerAvailable: true });
    const page = await mount(
      <StrictMode>
        <BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless initialUrl={SIGN_IN} autoOpen />
      </StrictMode>,
    );
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN }]);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    expect(viewerOf(page)).not.toBeNull();
    // The viewer too: one is started, and none had to be stopped for having been started twice.
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(host.of("browserViewerStop")).toEqual([]);
    expect(viewerOf(page)?.dataset.phase).toBe("waiting");
  });

  it("opens the remote viewer with it on a host with no screen, and only then: a browser opened by its button waits for the viewer's own", async () => {
    const host = browserHost({ interactiveViewerAvailable: true });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless initialUrl={SIGN_IN} autoOpen />);
    expect(host.of("browserViewerStart")).toEqual([{ op: "browserViewerStart" }]);
    expect(viewerOf(page)?.closest("dialog")?.open).toBe(true);

    // Stopped, and the browser opened again by hand: the viewer is offered, not opened.
    await press(button(viewerOf(page) as HTMLElement, "Stop viewer"));
    await press(button(page, "Open CF4 browser"));
    expect(host.of("browserAuthOpen")).toHaveLength(2);
    expect(viewerOf(page)).toBeNull();
    expect(button(page, "Open remote viewer")?.disabled).toBe(false);
    expect(host.of("browserViewerStart")).toHaveLength(1);
  });

  it("opens no viewer where the host offers none: the browser is on the host's own screen", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} autoOpen />);
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
  });

  it("says the host's words where it refuses to open, shows the state it is in, and leaves the page to open by hand", async () => {
    const host = browserHost();
    host.refuseNext("browserAuthOpen", "No browser for signed-in sessions was found on this host.");
    const said: string[] = [];
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Local" initialUrl={SIGN_IN} autoOpen onSaid={(words) => said.push(words)} />);
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("No browser for signed-in sessions was found on this host.");
    expect(host.sent.map((one) => one.op)).toEqual(["browserAuthOpen", "browserAuthStatus"]);
    expect(stateOf(page)?.textContent).toBe("Idle");
    expect(said).toEqual([]);
    expect(viewerOf(page)).toBeNull();
    await press(button(page, "Open CF4 browser"));
    expect(host.of("browserAuthOpen").at(-1)).toEqual({ op: "browserAuthOpen", url: SIGN_IN });
    expect(stateOf(page)?.textContent).toBe("Awaiting sign-in");
  });

  it("opens nothing on a host too old for the CF4 browser", async () => {
    const host = browserHost();
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Old Box" supported={false} initialUrl={SIGN_IN} autoOpen />);
    expect(host.sent).toEqual([]);
    expect(page.textContent).toContain("too old for the CF4 browser");
  });

  it("drops a stale auto-open reply superseded by a newer event: no stale announcement and no remote viewer start", async () => {
    const host = browserHost({ state: "idle", interactiveViewerAvailable: true, updatedAtMs: 1 });
    const staleOpened: BrowserAuthSessionView = {
      state: "awaitingLogin",
      interactiveViewerAvailable: true,
      viewerTokenActive: false,
      updatedAtMs: 2,
    };
    host.answerOnce("browserAuthOpen", staleOpened);
    const releaseOpen = host.hold("browserAuthOpen");
    const said: string[] = [];

    const page = await mount(
      <BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless initialUrl={SIGN_IN} autoOpen onSaid={(words) => said.push(words)} />,
    );
    expect(host.of("browserAuthOpen")).toEqual([{ op: "browserAuthOpen", url: SIGN_IN }]);

    // While browserAuthOpen is still in flight, the host transitions to Stopped at a newer timestamp.
    await host.late({
      state: "stopped",
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: 3,
    });
    expect(stateOf(page)?.textContent).toBe("Stopped");

    // Now the stale Open reply resolves: it must NOT overwrite state, announce opened, or start a viewer.
    releaseOpen();
    await settle();
    expect(stateOf(page)?.textContent).toBe("Stopped");
    expect(said).toEqual([]);
    expect(viewerOf(page)).toBeNull();
    expect(host.of("browserViewerStart")).toEqual([]);
  });

  it("unmounts an open remote viewer immediately when a host event ends sign-in elsewhere", async () => {
    const host = browserHost({ state: "idle", interactiveViewerAvailable: true, updatedAtMs: 1 });
    const page = await mount(<BrowserAuthPanel bridge={host.bridge} hostLabel="Linux Box" isHeadless initialUrl={SIGN_IN} autoOpen />);
    expect(viewerOf(page)).not.toBeNull();
    expect(host.of("browserViewerStart")).toHaveLength(1);

    await host.tell({ state: "stopped", interactiveViewerAvailable: false });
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
        return { kind: "hostCapabilities", view: { settings: { browserUse: "consensflow", computerUse: "native", revision: 0 }, rows: [], hostPlatform: "linux/x86_64", isHeadless, authBrowserSupported: true } };
      },
    };
    return { ...host, bridge, asked: () => asked };
  };
  const hostSaid = (page: ParentNode) => page.querySelector(".browser-auth .browser-host")?.textContent;

  it("asks the host whether it has a screen, where it can say and whoever drew it was not told", async () => {
    const host = screenHost(true);
    const page = await mount(<BrowserAuthDialog bridge={host.bridge} hostLabel="Linux Box" supported canCapabilities onClose={() => undefined} />);
    expect(page.querySelector("dialog h2")?.textContent).toBe("CF4 browser");
    expect(host.asked()).toBe(1);
    expect(hostSaid(page)).toBe("Host: Linux Box (no screen)");
  });

  it("does not ask where it was told, or where the host cannot say: a screen is then taken for granted", async () => {
    const told = screenHost(false);
    const page = await mount(<BrowserAuthDialog bridge={told.bridge} hostLabel="Linux Box" supported canCapabilities isHeadless onClose={() => undefined} />);
    expect(told.asked()).toBe(0);
    expect(hostSaid(page)).toBe("Host: Linux Box (no screen)");
    act(() => root?.unmount());
    document.body.replaceChildren();
    const mute = screenHost(true);
    const other = await mount(<BrowserAuthDialog bridge={mute.bridge} hostLabel="Linux Box" supported onClose={() => undefined} />);
    expect(mute.asked()).toBe(0);
    expect(hostSaid(other)).toBe("Host: Linux Box");
  });

  it("hands the page asked for, and the wish to open it at once, on to its panel", async () => {
    const host = screenHost(false);
    let closed = 0;
    const page = await mount(<BrowserAuthDialog bridge={host.bridge} hostLabel="Local" supported isHeadless={false} initialUrl={SIGN_IN} autoOpen onClose={() => (closed += 1)} />);
    expect(host.sent).toEqual([{ op: "browserAuthOpen", url: SIGN_IN }]);
    expect(urlOf(page)?.value).toBe(SIGN_IN_SHOWN);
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
