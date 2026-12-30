// @vitest-environment jsdom
// The host's Computer Use in the window (BCU-09): one control in the command bar, beside the
// machine selector, named for what a press does (Enable, Disable, Stop) and never for the host's
// own words for it; what it explains on hover and keyboard focus; the supervision renewed every
// second while it is enabled; each control pinned to the host and boot it is for and to the
// shell's connection it was pressed on, and none sent before the shell has told that connection;
// a desktop another host holds, which is never this host's to stop; what is said under the bar,
// and only of what is out of the ordinary; and the Stop a machine is sent before the window
// leaves it.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopLeaseHolder } from "../../bindings/DesktopLeaseHolder";
import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { HostEvent } from "../../bindings/HostEvent";
import type { HostRequest } from "../../bindings/HostRequest";
import type { HostResponse } from "../../bindings/HostResponse";
import type { Bridge } from "../../host/bridge";
import { fixtureLink } from "../../host/fixture";
import type { HostIdentityInfo, Link, LinkState } from "../../host/link";
import type { MachineProfile, MachinesApi, MachinesState } from "../../host/machines";
import { App } from "../App";
import { ComputerUseControl } from "./ComputerUseControl";
import { ComputerUseWarnings } from "./ComputerUseWarnings";
import {
  autoRestoreTerminalRefusal,
  computerUseAct,
  computerUseBlocker,
  computerUseState,
  departDesktop,
  desktopControlLive,
  desktopLeaseActive,
  desktopLeaseTold,
  desktopReached,
  type PriorTargetWarning,
  RECOVERY_INITIAL_MS,
  RECOVERY_MAX_MS,
  showsComputerUse,
  stopDesktop,
} from "./desktopLease";
import { type ComputerUseProps, SETTLE_MS, useComputerUse } from "./useComputerUse";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};
window.matchMedia ??= (() =>
  ({
    matches: false,
    media: "",
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  }) as MediaQueryList);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let root: Root | null = null;
beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(Date.UTC(2026, 11, 18, 9, 0, 0));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  vi.useRealTimers();
});

/** Lets `ms` pass, with every timer due in it and every answer that lands in it. */
async function tick(ms = 0): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await show(element);
  return page;
}

async function show(element: React.ReactElement): Promise<void> {
  await act(async () => {
    root?.render(element);
  });
  await tick();
}

async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.click();
  });
  await tick();
}

/** Lets the control be left alone for as long as Enable and Disable wait after it was pressed, or changed what it does. */
const settled = () => tick(SETTLE_MS);

const HOST = "h1";
const BOOT = "b1";
const IDLE: DesktopLeaseSnapshot = {
  hostId: HOST,
  bootId: BOOT,
  controllerEpoch: 1,
  stateRevision: 1,
  state: "idle",
  armed: false,
  stopLatched: false,
  cleanupPending: false,
  holder: null,
  queue: [],
};
const snap = (over: Partial<DesktopLeaseSnapshot> = {}): DesktopLeaseSnapshot => ({ ...IDLE, ...over });
/** Enabled, in the host's word for it. */
const ARMED = snap({ armed: true });
const STOPPED = snap({ controllerEpoch: 2, stateRevision: 2, state: "stoppedLatched", stopLatched: true, detail: "stopped by person" });
const holderOf = (over: Partial<DesktopLeaseHolder> = {}): DesktopLeaseHolder => ({
  hostId: HOST,
  hostLabel: "Windows Box",
  projectId: 1,
  projectSlug: "pantry",
  member: "w1",
  acquiredAtMs: Date.now() - 18_000,
  expiresAtMs: Date.now() + 42_000,
  ...over,
});
const QUEUED = { projectId: 2, projectSlug: "ledger", member: "w2", queuedAtMs: 1 };

/** Another host on the desktop, as the host tells it: that host's holder, with no time left that is this host's to count. */
const OWNER = holderOf({ hostId: "h9", hostLabel: "Build Mac", projectSlug: "ledger", member: "w3", actionMode: "external", expiresAtMs: 0 });
const EXTERNAL = snap({ controllerEpoch: 2, stateRevision: 2, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" });
const EXTERNAL_NOTE =
  "Another host holds the desktop of Local. Owner: Build Mac · ledger / @w3. The host says: held by another host (Build Mac, pid 4411). Computer Use cannot be enabled or stopped from here until it is free.";
const EXTERNAL_STOP = "the desktop is not this host's to stop — held by another host (Build Mac, pid 4411)";
const CLEANUP_FAILED = "Computer Use cleanup failed on Local. It stays blocked there until the host has reconciled it.";

const ARM: HostRequest = { op: "desktopSuperviseArm", expected_host_id: HOST, expected_boot_id: BOOT, ttl_ms: 3000 };
const RENEW: HostRequest = { op: "desktopSuperviseRenew", expected_host_id: HOST, expected_boot_id: BOOT, ttl_ms: 3000 };
const STOP: HostRequest = { op: "desktopLeaseForceStop", expected_host_id: HOST, expected_boot_id: BOOT };
const REFUSED: HostResponse = { kind: "error", code: "lease-failed", message: "desktop supervision is not armed on this host" };

/** A host that answers each request as the test says, and keeps what it was sent, and the shell's connection each was pinned to. */
function hostThat(answers: (request: HostRequest) => HostResponse | Promise<HostResponse> = () => ({ kind: "ok" })) {
  const sent: HostRequest[] = [];
  const pins: Array<number | undefined> = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request, expectedConnectionGen) => {
      sent.push(request);
      pins.push(expectedConnectionGen);
      return answers(request);
    },
  };
  return { bridge, sent, pins };
}

/** Said of a control nothing can be sent from, while a shell is there that has not told its connection. */
const NOT_TOLD = "This window has not been told which connection it is on";

/** An answer the test gives when it chooses to. */
function later<T>() {
  let give: (value: T) => void = () => undefined;
  let fail: (why: Error) => void = () => undefined;
  const promise = new Promise<T>((done, failed) => {
    give = done;
    fail = failed;
  });
  return { promise, give, fail };
}

/** The control and what is said under the bar, as the window draws the two from one supervision. */
function Shown({ isRemote = false, ...props }: ComputerUseProps & { isRemote?: boolean }) {
  const use = useComputerUse(props);
  return (
    <>
      <ComputerUseControl use={use} isRemote={isRemote} />
      <ComputerUseWarnings warnings={use.warnings} />
    </>
  );
}

type ShownProps = Partial<ComputerUseProps> & { bridge: Bridge; isRemote?: boolean };
/** Computer Use on the local machine, set to ConsensFlow, connected to the host the lease is of. */
const shown = (props: ShownProps) => <Shown hostId={HOST} bootId={BOOT} hostLabel="Local" connected computerUseConsensFlow snapshot={IDLE} onSnapshot={() => undefined} {...props} />;

/** The same with its snapshot kept as `App` keeps it: the newest the host answered with. */
function Kept({ first, told, ...props }: ShownProps & { first: DesktopLeaseSnapshot; told?: (next: DesktopLeaseSnapshot) => void }) {
  const [snapshot, setSnapshot] = useState(first);
  return shown({
    ...props,
    snapshot,
    onSnapshot: (next) => {
      told?.(next);
      setSnapshot(next);
    },
  });
}

const ENABLE = "Enable Computer Use";
const DISABLE = "Disable Computer Use";
const STOP_IT = "Stop Computer Use";

const control = (page: ParentNode) => page.querySelector<HTMLElement>(".computer-use");
/** The control's own button, whatever it says. */
const theButton = (page: ParentNode) => page.querySelector<HTMLButtonElement>(".computer-use-button");
/** What the control says a press does: the words on its button, without who holds the desktop. */
const label = (page: ParentNode) => page.querySelector(".computer-use-label")?.textContent ?? null;
/** The state the control is drawn in. */
const stateOf = (page: ParentNode) => control(page)?.dataset.state ?? null;
/** The state as it is read out when it changes. */
const status = (page: ParentNode) => page.querySelector('.computer-use > [role="status"]')?.textContent ?? null;
/** A button by its words: the control's by what it says a press does. */
const button = (page: ParentNode, words: string) =>
  [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => (one.querySelector(".computer-use-label") ?? one).textContent?.trim() === words);
/** Whether a press on the control is not taken now. It stays in reach of the keyboard all the same. */
const off = (one: HTMLButtonElement | null | undefined) => one?.getAttribute("aria-disabled") === "true";
const holder = (page: ParentNode) => page.querySelector(".computer-use-holder")?.textContent ?? null;
/** What the control explains on hover and keyboard focus, a line at a time. */
const tip = (page: ParentNode) => [...(page.querySelector('[role="tooltip"]')?.children ?? [])].map((one) => one.textContent ?? "");
const tipLine = (page: ParentNode, of: "facts" | "why" | "said") => page.querySelector(`.computer-use-tip-${of}`)?.textContent ?? null;
const alerts = (page: ParentNode) => [...page.querySelectorAll('[role="alert"]')].map((one) => one.textContent ?? "");
const tones = (page: ParentNode) => [...page.querySelectorAll(".computer-use-warning")].map((one) => one.getAttribute("data-tone"));
const ops = (sent: readonly HostRequest[]) => sent.map((one) => one.op);

describe("the one Computer Use control", () => {
  it.each([
    ["nothing may control the desktop", snap(), ENABLE, "off", "Computer Use is off"],
    ["agents may", ARMED, DISABLE, "enabled", "Computer Use is on"],
    ["an agent holds the desktop", snap({ armed: true, state: "held", holder: holderOf() }), STOP_IT, "held", "Computer Use is in use by pantry / @w1"],
    ["an agent acts on it", snap({ armed: true, state: "running", holder: holderOf() }), STOP_IT, "running", "Computer Use is in use by pantry / @w1"],
    ["an agent waits for it", snap({ armed: true, queue: [QUEUED] }), STOP_IT, "enabled", "Computer Use is on"],
    ["the host is stopping it", snap({ state: "stopping", holder: holderOf() }), "Stopping…", "stopping", "Computer Use is stopping"],
    ["it was stopped", STOPPED, ENABLE, "stopped", "Computer Use is off"],
    ["its cleanup failed", snap({ state: "cleanupFailed", cleanupPending: true }), ENABLE, "cleanupFailed", "Computer Use is blocked"],
    ["its cleanup is pending while it stops", snap({ state: "stopping", cleanupPending: true }), "Stopping…", "cleanupFailed", "Computer Use is blocked"],
    ["another host holds the desktop", snap({ state: "externalBusy" }), ENABLE, "externalBusy", "Another host holds this desktop"],
  ])("where %s, says what a press does and reads out the state", async (_when, snapshot, words, state, said) => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot }));
    // One control, and one button on it.
    expect(page.querySelectorAll(".computer-use")).toHaveLength(1);
    expect(page.querySelectorAll("button")).toHaveLength(1);
    expect(label(page)).toBe(words);
    expect(stateOf(page)).toBe(state);
    // Announced when it changes, and the first thing the control explains.
    expect(status(page)).toBe(said);
    expect(tip(page)[0]).toBe(said);
  });

  it("says what is under way in a word, and takes no press meanwhile", async () => {
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat(() => answer.promise);
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    await press(theButton(page));
    expect(label(page)).toBe("Enabling…");
    expect(theButton(page)?.getAttribute("aria-busy")).toBe("true");
    expect(off(theButton(page))).toBe(true);
    await press(theButton(page));
    expect(sent).toEqual([ARM]);
    answer.give({ kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) });
    await tick();
    expect(label(page)).toBe(DISABLE);
    expect(theButton(page)?.hasAttribute("aria-busy")).toBe(false);
  });

  it("is checking before the host has told its lease, with nothing to press", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot: null }));
    expect(label(page)).toBe("Checking…");
    expect(stateOf(page)).toBe("checking");
    expect(off(theButton(page))).toBe(true);
    expect(tipLine(page, "why")).toBe("Checking Computer Use on Local.");
    await press(theButton(page));
    expect(sent).toEqual([]);
  });

  it("is told apart by shape and not by colour alone: a screen, a screen with a pointer on it, and a square for Stop", async () => {
    const marks = new Set<string>();
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge }));
    for (const [snapshot, look] of [
      [IDLE, "off"],
      [ARMED, "on"],
      [snap({ armed: true, state: "running", holder: holderOf() }), "active"],
    ] as const) {
      await show(shown({ bridge, snapshot }));
      expect(control(page)?.dataset.look).toBe(look);
      marks.add([...page.querySelectorAll(".computer-use-button svg path")].map((one) => one.getAttribute("d")).join(" "));
    }
    expect(marks.size).toBe(3);
  });

  it("never says the host, its session or a laptop on the control, nor the host's words for enabling: the machine selector says which host", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ sessionLabel: "Aqua" }) }));
    const jargon = /\b(un)?arm(ed|ing)?\b|re-arm|laptop|aqua|console|latch/i;
    for (const [snapshot, props] of [
      [snap({ sessionLabel: "Aqua" }), {}],
      [snap({ armed: true, sessionLabel: "Aqua" }), {}],
      [snap({ enabled: true, armed: false, sessionLabel: "Aqua", detail: "supervision renewal deadline expired" }), {}],
      [snap({ enabled: true, armed: false, sessionLabel: "Aqua", detail: "macOS desktop screen is locked" }), {}],
      [snap({ enabled: true, armed: false, sessionLabel: "Aqua", detail: "Operating-system Accessibility permission is not granted." }), {}],
      [snap({ enabled: true, armed: false, sessionLabel: "Console", detail: "Host is running outside a signed-in interactive Windows desktop session." }), {}],
      [snap({ enabled: true, armed: false, sessionLabel: "Aqua" }), { connected: false }],
      [snap({ armed: true, state: "running", sessionLabel: "Console", holder: holderOf({ sessionLabel: "Console" }) }), {}],
      [STOPPED, {}],
      [snap({ state: "cleanupFailed", cleanupPending: true, stopLatched: true }), {}],
      [snap({ state: "externalBusy", sessionLabel: "Aqua" }), {}],
      [snap({ armed: true, sessionLabel: "Aqua" }), { connected: false }],
      [snap({ sessionLabel: "RDP-Tcp#3" }), { isRemote: true, hostLabel: "Windows Box" }],
      [null, {}],
    ] as const) {
      await show(shown({ bridge, snapshot, ...props, priorTargets: [{ id: 1, host: "Build Mac", result: { stop: "cleanupFailed" } }] }));
      // What is drawn, what is read out, and what a hover or a screen reader is told.
      const told = [page.textContent ?? "", ...[...page.querySelectorAll("*")].flatMap((one) => [one.getAttribute("title"), one.getAttribute("aria-label")])].join(" ");
      expect(told).not.toMatch(jargon);
      expect(told).not.toContain("RDP-Tcp#3");
      // On the button itself: what a press does, and who holds the desktop. Never the host.
      expect(theButton(page)?.textContent).not.toMatch(/Local|Windows Box/);
    }
  });
});

describe("what the control explains", () => {
  it("says on hover and keyboard focus that enabling lets agents of every project control the machine's apps, mouse and keyboard", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge }));
    const explained = page.querySelector('[role="tooltip"]');
    // The button is described by it, for who cannot hover.
    expect(theButton(page)?.getAttribute("aria-describedby")).toBe(explained?.id);
    expect(explained?.id).toBeTruthy();
    expect(tip(page)).toEqual([
      "Computer Use is off",
      "Enabling lets agents in every project on this computer control its apps, mouse and keyboard. Computer Use stays enabled on this computer until you disable or stop it; active control pauses automatically when supervision is lost and never replays interrupted input.",
    ]);
    // One explanation, and no second one from the browser over it.
    expect(theButton(page)?.hasAttribute("title")).toBe(false);
  });

  it("names a remote machine, which this computer is not", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, isRemote: true, hostLabel: "Windows Box" }));
    expect(tip(page)[1]).toContain("agents in every project on Windows Box control its apps, mouse and keyboard");
    expect(tip(page).join(" ")).not.toContain("this computer");
  });

  it("says what is on, what a press ends, and who has the desktop", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    expect(tip(page)).toEqual([
      "Computer Use is on",
      "Agents in every project on this computer can control its apps, mouse and keyboard. Computer Use stays enabled on this computer until you disable or stop it; active control pauses automatically when supervision is lost and never replays interrupted input.",
    ]);
    await show(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf() }) }));
    expect(tip(page)).toEqual([
      "Computer Use is in use by pantry / @w1",
      "pantry / @w1 can control the apps, mouse and keyboard of this computer. Stop ends that at once, and turns Computer Use off for every project.",
    ]);
  });

  it("stays in reach of the keyboard while no press is taken, and says why none is", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, connected: false }));
    const it = theButton(page);
    // Not the browser's own way of switching a button off, which would take it out of the Tab order and hide what it explains.
    expect(it?.disabled).toBe(false);
    expect(off(it)).toBe(true);
    expect(tipLine(page, "why")).toBe("Not connected to Local.");
    await press(it);
    expect(sent).toEqual([]);
  });

  it("is put away by Escape (focused or only hovered) and by a press, until the pointer or the keyboard comes back", async () => {
    const { bridge } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    const box = control(page) as HTMLElement;
    const key = (name: string, target: EventTarget = theButton(page) as EventTarget) =>
      act(() => void target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true })));
    expect(box.dataset.tip).toBeUndefined();
    key("a");
    expect(box.dataset.tip).toBeUndefined();
    key("Escape");
    expect(box.dataset.tip).toBe("hushed");
    // jsdom has no pointer events of its own: React listens for what a pointer's leaving is made of.
    act(() => void box.dispatchEvent(new MouseEvent("pointerout", { bubbles: true, relatedTarget: document.body })));
    expect(box.dataset.tip).toBeUndefined();
    // Hovered without focus: Escape on the page puts the explanation away too (WCAG 1.4.13).
    act(() => void box.dispatchEvent(new MouseEvent("pointerover", { bubbles: true, relatedTarget: document.body })));
    key("Escape", document);
    expect(box.dataset.tip).toBe("hushed");
    act(() => void box.dispatchEvent(new MouseEvent("pointerout", { bubbles: true, relatedTarget: document.body })));
    expect(box.dataset.tip).toBeUndefined();
    await press(theButton(page));
    expect(label(page)).toBe(DISABLE);
    expect(box.dataset.tip).toBe("hushed");
    act(() => void theButton(page)?.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
    expect(box.dataset.tip).toBeUndefined();
  });

  it("is shown by the sheet on hover and on keyboard focus only, under the control, and not while put away", () => {
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../styles/desktop.css"), "utf8").replace(/\s+/g, " ");
    expect(sheet).toMatch(/\.computer-use-tip \{[^}]*visibility: hidden;/);
    expect(sheet).toContain('.computer-use:not([data-tip="hushed"]):hover > .computer-use-tip { visibility: visible;');
    expect(sheet).toContain('.computer-use:not([data-tip="hushed"]):has(.computer-use-button:focus-visible) > .computer-use-tip { visibility: visible;');
  });
});

describe("when the Computer Use control shows", () => {
  const shows = (of: Partial<Parameters<typeof showsComputerUse>[0]>) => showsComputerUse({ computerUseConsensFlow: false, snapshot: IDLE, ...of });
  const LEFT: PriorTargetWarning = { id: 1, host: "Windows Box", result: { stop: "confirmed" } };

  it("draws nothing while Computer Use is Native and nothing of the lease is under way", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, computerUseConsensFlow: false }));
    expect(page.innerHTML).toBe("");
    await show(shown({ bridge, computerUseConsensFlow: false, snapshot: null }));
    expect(page.innerHTML).toBe("");
  });

  it("is there to enable from once Computer Use is ConsensFlow, even with nothing under way, and says nothing under the bar", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge }));
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(false);
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
  });

  it("is there on Native too for as long as anything of the lease is under way or left over", () => {
    expect(shows({})).toBe(false);
    expect(shows({ snapshot: null })).toBe(false);
    expect(shows({ computerUseConsensFlow: true, snapshot: null })).toBe(true);
    for (const active of [
      snap({ enabled: true }),
      snap({ armed: true }),
      snap({ holder: holderOf() }),
      snap({ queue: [QUEUED] }),
      snap({ stopLatched: true }),
      snap({ cleanupPending: true }),
      snap({ state: "held" }),
      snap({ state: "externalBusy" }),
      snap({ state: "stoppedLatched" }),
    ]) {
      expect(desktopLeaseActive(active)).toBe(true);
      expect(shows({ snapshot: active })).toBe(true);
    }
  });

  it("leaves a warning of a machine left whatever the machine now selected is set to", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, computerUseConsensFlow: false, connected: false, snapshot: null, priorTargets: [LEFT] }));
    expect(alerts(page)).toEqual(["You left Windows Box. Computer Use was on there, and was stopped before you left.Dismiss"]);
    // Nothing of the machine now selected: it has no control, and no button but Dismiss.
    expect(control(page)).toBeNull();
    expect([...page.querySelectorAll("button")].map((one) => one.textContent)).toEqual(["Dismiss"]);
  });
});

describe("what is said under the bar", () => {
  it.each([
    ["off", snap()],
    ["on", ARMED],
    ["held by an agent", snap({ armed: true, state: "held", holder: holderOf() })],
    ["in use by an agent", snap({ armed: true, state: "running", holder: holderOf(), queue: [QUEUED] })],
    ["stopped by the person", STOPPED],
    ["being stopped", snap({ state: "stopping", holder: holderOf() })],
    ["not told yet", null],
  ])("is nothing while Computer Use is %s: only the control in the bar", async (_state, snapshot) => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot }));
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
    expect(alerts(page)).toEqual([]);
    expect([...page.children].map((one) => one.className)).toEqual(["computer-use"]);
  });

  it("says that Computer Use is blocked on the machine where its cleanup failed, and takes no Enable", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ state: "cleanupFailed", cleanupPending: true, stopLatched: true }) }));
    expect(alerts(page)).toEqual([CLEANUP_FAILED]);
    expect(tones(page)).toEqual(["danger"]);
    expect(control(page)?.dataset.tone).toBe("danger");
    // How things stand on the host: not the person's to put away.
    expect(button(page, "Dismiss")).toBeUndefined();
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    expect(tipLine(page, "why")).toBe("It cannot be enabled until the host has reconciled its cleanup.");
    await press(theButton(page));
    expect(sent).toEqual([]);
  });

  it("says who holds the desktop where another host does, as that host's and never as this host's holder", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot: EXTERNAL }));
    expect(stateOf(page)).toBe("externalBusy");
    expect(alerts(page)).toEqual([EXTERNAL_NOTE]);
    expect(tones(page)).toEqual(["warn"]);
    expect(control(page)?.dataset.tone).toBe("warn");
    // The holder the host names is the other host's: not on this host's control, with no task or mode of its own.
    expect(holder(page)).toBeNull();
    expect(tipLine(page, "facts")).toBeNull();
    expect(status(page)).toBe("Another host holds this desktop");
    // Nothing to enable while it is someone else's, and nothing here could stop it.
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    expect(tipLine(page, "why")).toBe("It cannot be enabled or stopped from here until the desktop is free.");
    await press(theButton(page));
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("says that the owner is unknown where the host could not tell who the other host is", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ state: "externalBusy" }) }));
    expect(alerts(page)).toEqual(["Another host holds the desktop of Local. Its owner is unknown. Computer Use cannot be enabled or stopped from here until it is free."]);
    // In the host's own words where it has some: that it read no owner, or could not look.
    for (const detail of ["held by another host (owner metadata unreadable)", "physical desktop session lock unavailable: permission denied"]) {
      await show(shown({ bridge, snapshot: snap({ state: "externalBusy", detail }) }));
      expect(alerts(page)).toEqual([`Another host holds the desktop of Local. The host says: ${detail}. Computer Use cannot be enabled or stopped from here until it is free.`]);
      expect(off(theButton(page))).toBe(true);
    }
  });

  it("offers enabling again, and says no more of another host, once the host tells the desktop is free", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: EXTERNAL }));
    expect(off(theButton(page))).toBe(true);
    // The other host let go: a new revision of the same lease.
    await show(shown({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 3 }) }));
    expect(stateOf(page)).toBe("off");
    expect(alerts(page)).toEqual([]);
    expect(off(button(page, ENABLE))).toBe(false);
  });

  it("says why the host turned it off, in the host's words, in what the control explains", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ detail: "supervision renewal deadline expired" }) }));
    expect(label(page)).toBe(ENABLE);
    expect(tipLine(page, "said")).toBe("The host says: supervision renewal deadline expired");
    expect(alerts(page)).toEqual([]);
  });

  it("says the host's reason where it adds something, and not while an agent has the desktop", async () => {
    const { bridge } = hostThat();
    // As the host writes it while an action runs: the control says the same already.
    const page = await mount(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf({ actionMode: "semantic" }), detail: "running semantic" }) }));
    expect(tipLine(page, "facts")).toBe("semantic");
    expect(tipLine(page, "said")).toBeNull();
    await show(shown({ bridge, snapshot: snap({ armed: true, state: "held", holder: holderOf(), detail: "running semantic" }) }));
    expect(tipLine(page, "said")).toBeNull();
    // Why it is stopping, and why its cleanup failed, are the host's to say.
    await show(shown({ bridge, snapshot: snap({ state: "stopping", holder: holderOf(), detail: "stopping desktop action: supervision renewal deadline expired" }) }));
    expect(tipLine(page, "said")).toBe("The host says: stopping desktop action: supervision renewal deadline expired");
    await show(shown({ bridge, snapshot: snap({ state: "cleanupFailed", cleanupPending: true, detail: "input was not released" }) }));
    expect(alerts(page)).toEqual([`${CLEANUP_FAILED} The host says: input was not released.`]);
  });

  it("is one function of the lease, the connection, and whether the lease was told on it", () => {
    expect(computerUseState(null, true, true)).toBe("checking");
    expect(computerUseState(ARMED, true, false)).toBe("checking");
    expect(computerUseState(snap({ enabled: true }), true, false)).toBe("checking");
    expect(computerUseState(null, false, false)).toBe("disconnected");
    expect(computerUseState(IDLE, false, true)).toBe("disconnected");
    expect(computerUseState(ARMED, false, true)).toBe("unconfirmed");
    expect(computerUseState(snap({ enabled: true }), false, true)).toBe("unconfirmed");
    expect(computerUseState(snap({ state: "running", cleanupPending: true }), true, true)).toBe("cleanupFailed");
    expect(computerUseState(snap({ state: "idle", enabled: true, stopLatched: true }), true, true)).toBe("stopped");
    expect(computerUseState(snap({ state: "idle", stopLatched: true }), true, true)).toBe("stopped");
    expect(computerUseState(snap({ enabled: true, armed: false }), true, true)).toBe("recovering");
    expect(computerUseState(ARMED, true, true)).toBe("enabled");
    expect(computerUseState(snap({ enabled: true, armed: true }), true, true)).toBe("enabled");
    expect(computerUseState(IDLE, true, true)).toBe("off");
  });

  it("leaves one thing to do about a lease, ending what is live before anything else", () => {
    expect(computerUseAct(null)).toBeNull();
    expect(computerUseAct(IDLE)).toBe("enable");
    expect(computerUseAct(STOPPED)).toBe("enable");
    expect(computerUseAct(snap({ ...STOPPED, enabled: true }))).toBe("enable");
    expect(computerUseAct(ARMED)).toBe("disable");
    expect(computerUseAct(snap({ enabled: true, armed: false }))).toBe("disable");
    for (const inUse of [
      snap({ armed: true, holder: holderOf() }),
      snap({ enabled: true, armed: false, holder: holderOf() }),
      snap({ enabled: true, armed: false, queue: [QUEUED] }),
      snap({ state: "held" }),
      snap({ state: "running" }),
      snap({ state: "stopping" }),
      snap({ armed: true, queue: [QUEUED] }),
      snap({ queue: [QUEUED] }),
    ]) {
      expect(computerUseAct(inUse)).toBe("stop");
    }
    // Live while its cleanup is pending: ending it comes first.
    expect(computerUseAct(snap({ armed: true, cleanupPending: true }))).toBe("disable");
    // Not this window's to change: another host's desktop, or a cleanup that failed with nothing live.
    for (const blocked of [
      EXTERNAL,
      snap({ ...EXTERNAL, enabled: true }),
      snap({ ...EXTERNAL, armed: true }),
      snap({ cleanupPending: true, enabled: true }),
      snap({ state: "cleanupFailed", enabled: true }),
    ]) {
      expect(computerUseAct(blocked)).toBeNull();
    }
  });
});

describe("who has the desktop", () => {
  it("is said beside Stop as project and agent, with the task, the action mode and who waits behind in what the control explains", async () => {
    const held = snap({
      armed: true,
      state: "held",
      sessionLabel: "Console",
      holder: holderOf({ taskId: "T-4", actionMode: "semantic" }),
      queue: [
        { projectId: 2, projectSlug: "ledger", member: "w2", taskId: "T-9", queuedAtMs: 1 },
        { projectId: 1, projectSlug: "pantry", member: "w3", queuedAtMs: 2 },
      ],
    });
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: held }));
    expect(label(page)).toBe(STOP_IT);
    expect(holder(page)).toBe("pantry / @w1");
    // Inside the one button: a press anywhere on it stops.
    expect(page.querySelector(".computer-use-holder")?.closest("button")).toBe(theButton(page));
    expect(tip(page)).toEqual([
      "Computer Use is in use by pantry / @w1",
      "pantry / @w1 can control the apps, mouse and keyboard of Windows Box. Stop ends that at once, and turns Computer Use off for every project.",
      "Task T-4 · semantic · 2 waiting: ledger / @w2, pantry / @w3",
    ]);
  });

  it("leaves out a task and a mode the holder has none of, and a queue that is empty", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf() }) }));
    expect(holder(page)).toBe("pantry / @w1");
    expect(tipLine(page, "facts")).toBeNull();
  });

  it("is not said while no agent has it: Enable and Disable stand alone", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    expect(holder(page)).toBeNull();
    await show(shown({ bridge, snapshot: IDLE }));
    expect(holder(page)).toBeNull();
  });

  it("is cut short by the sheet where the bar has no room, never by the page: a long project and agent are whole in what the control explains", async () => {
    const long = holderOf({ projectSlug: "household-pantry-planner-and-shopping", member: "frontend-designer-2" });
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: long }) }));
    const whole = "household-pantry-planner-and-shopping / @frontend-designer-2";
    expect(holder(page)).toBe(whole);
    expect(tip(page)[0]).toBe(`Computer Use is in use by ${whole}`);
    expect(status(page)).toBe(`Computer Use is in use by ${whole}`);
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../styles/desktop.css"), "utf8").replace(/\s+/g, " ");
    // An ellipsis, a least width it is never cut under, and what a press does never cut at all.
    expect(sheet).toMatch(/\.computer-use-holder \{[^}]*min-width: 5ch;[^}]*overflow: hidden; text-overflow: ellipsis; white-space: nowrap; \}/);
    // In a narrow window the control is named by what a press does alone, and all of its name is still read out.
    expect(sheet).toContain("@media (min-width: 761px) and (max-width: 1320px) { .computer-use-what { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; } }");
    expect(page.querySelector(".computer-use-what")?.textContent).toBe(" Computer Use");
    expect(theButton(page)?.textContent).toBe(`Stop Computer Use${whole}`);
  });
});

describe("enabling Computer Use", () => {
  it("sends one Arm pinned to the host and boot, with a three second supervision, and takes the host's answer", async () => {
    const told: DesktopLeaseSnapshot[] = [];
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} told={(next) => told.push(next)} />);
    await press(button(page, ENABLE));
    expect(sent).toEqual([ARM]);
    expect(told).toEqual([snap({ armed: true, controllerEpoch: 2, stateRevision: 2 })]);
    expect(stateOf(page)).toBe("enabled");
    // The one control now disables what it enabled.
    expect(button(page, ENABLE)).toBeUndefined();
    expect(button(page, DISABLE)).toBeTruthy();
  });

  it("is offered again after a Stop, under the same name, and sends the same pinned Arm", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    const page = await mount(<Kept bridge={bridge} first={STOPPED} />);
    expect(stateOf(page)).toBe("stopped");
    expect(tipLine(page, "said")).toBe("The host says: stopped by person");
    await press(button(page, ENABLE));
    expect(sent).toEqual([ARM]);
    expect(stateOf(page)).toBe("enabled");
  });

  it.each([
    ["the host is not reached", { connected: false }, "Not connected to Local."],
    ["the host did not say which host it is", { hostId: undefined }, "This host did not say which host and boot it is, so it cannot be enabled from here."],
    ["the host did not say which boot it is", { bootId: undefined }, "This host did not say which host and boot it is, so it cannot be enabled from here."],
    ["the shell has not told which connection the window is on", { requireConnectionGen: true }, `${NOT_TOLD}, so it cannot be enabled from here.`],
    ["the lease was told before the connection dropped", { confirmed: false }, "Checking Computer Use on Local."],
  ])("sends nothing while %s, and says why", async (_why, props, why) => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, ...props }));
    expect(off(theButton(page))).toBe(true);
    expect(tipLine(page, "why")).toBe(why);
    await press(theButton(page));
    expect(sent).toEqual([]);
  });

  it.each([
    ["enabled already", ARMED],
    ["cleanup is pending", snap({ cleanupPending: true })],
    ["it is stopping", snap({ state: "stopping" })],
    ["another host holds the desktop", snap({ state: "externalBusy" })],
  ])("is never sent while %s", async (_why, snapshot) => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot }));
    await press(theButton(page));
    await tick(SETTLE_MS);
    await press(theButton(page));
    expect(ops(sent)).not.toContain("desktopSuperviseArm");
  });

  it("says why the host refused, and shows nothing as enabled", async () => {
    const onSnapshot = vi.fn();
    const { bridge } = hostThat(() => ({ kind: "error", code: "lease-failed", message: "desktop cleanup is still pending; control is blocked until reconciled" }));
    const page = await mount(shown({ bridge, onSnapshot }));
    await press(button(page, ENABLE));
    expect(alerts(page)).toEqual(["Computer Use was not enabled on Local: desktop cleanup is still pending; control is blocked until reconciled" + "Dismiss"]);
    expect(tones(page)).toEqual(["warn"]);
    expect(stateOf(page)).toBe("off");
    expect(onSnapshot).not.toHaveBeenCalled();
    // Said of the lease as it was: a newer one takes it away.
    await show(shown({ bridge, onSnapshot, snapshot: snap({ stateRevision: 2 }) }));
    expect(alerts(page)).toEqual([]);
  });

  it("lets what it said of a press that did not go through be dismissed", async () => {
    const { bridge } = hostThat(() => REFUSED);
    const page = await mount(shown({ bridge }));
    await press(button(page, ENABLE));
    expect(alerts(page)).toHaveLength(1);
    await press(button(page, "Dismiss"));
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
  });

  it("drops an answer that comes after the window has gone to another host", async () => {
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge } = hostThat(() => answer.promise);
    const page = await mount(shown({ bridge, onSnapshot }));
    await press(button(page, ENABLE));
    await show(shown({ bridge, onSnapshot, hostId: "h2", bootId: "b2", hostLabel: "Windows Box", isRemote: true, snapshot: snap({ hostId: "h2", bootId: "b2" }) }));
    answer.give({ kind: "desktopLeaseStatus", snapshot: ARMED });
    await tick();
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(stateOf(page)).toBe("off");
    expect(tip(page)[1]).toContain("on Windows Box");
  });
});

describe("a control pressed in a hurry", () => {
  const stops = (): HostResponse => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });

  it("never turns a Stop pressed again and again into an Enable", async () => {
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? stops() : { kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    const page = await mount(<Kept bridge={bridge} first={snap({ armed: true, state: "running", holder: holderOf() })} />);
    await press(button(page, STOP_IT));
    expect(sent).toEqual([STOP]);
    // The same button now says Enable: pressed on at once, it sends nothing.
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    await press(theButton(page));
    // Each press in that time starts the wait again.
    await tick(SETTLE_MS - 100);
    await press(theButton(page));
    await tick(SETTLE_MS - 100);
    await press(theButton(page));
    expect(sent).toEqual([STOP]);
    // Left alone for the time, it is the person's to enable again.
    await settled();
    expect(off(theButton(page))).toBe(false);
    await press(theButton(page));
    expect(sent).toEqual([STOP, ARM]);
  });

  it("never turns a double press on Enable into a Disable, nor one on Disable into an Enable", async () => {
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? stops() : { kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    await press(button(page, ENABLE));
    await press(theButton(page));
    expect(label(page)).toBe(DISABLE);
    expect(sent).toEqual([ARM]);
    await settled();
    await press(button(page, DISABLE));
    await press(theButton(page));
    expect(label(page)).toBe(ENABLE);
    expect(sent).toEqual([ARM, STOP]);
  });

  it("takes a Stop at once, whatever was pressed just before: an agent that took the desktop is stopped by the next press", async () => {
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? stops() : { kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(shown({ bridge, snapshot: IDLE }));
    await show(shown({ bridge, snapshot: ARMED }));
    // Enabled a moment ago, and an agent has the desktop already.
    await show(shown({ bridge, snapshot: snap({ armed: true, stateRevision: 2, state: "running", holder: holderOf() }) }));
    expect(off(button(page, STOP_IT))).toBe(false);
    await press(button(page, STOP_IT));
    expect(sent).toEqual([STOP]);
  });
});

describe("renewing supervision while enabled", () => {
  const renews = (sent: readonly HostRequest[]) => sent.filter((one) => one.op === "desktopSuperviseRenew");
  const renewed = (): HostResponse => ({ kind: "desktopLeaseStatus", snapshot: ARMED });

  it("sends one pinned Renew every second, each for three seconds more, and none before the first second", async () => {
    const onSnapshot = vi.fn();
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: ARMED, onSnapshot }));
    await tick(999);
    expect(sent).toEqual([]);
    await tick(1);
    expect(sent).toEqual([RENEW]);
    await tick(2000);
    expect(sent).toEqual([RENEW, RENEW, RENEW]);
    // What the host answers is handed on: whoever keeps the lease keeps the newest.
    expect(onSnapshot).toHaveBeenCalledTimes(3);
    expect(onSnapshot).toHaveBeenLastCalledWith(ARMED);
  });

  it("starts with the Arm, a second after the host answered it", async () => {
    const armed = snap({ armed: true, controllerEpoch: 2, stateRevision: 2 });
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: armed }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    await tick(3000);
    expect(sent).toEqual([]);
    await press(button(page, ENABLE));
    await tick(2000);
    expect(ops(sent)).toEqual(["desktopSuperviseArm", "desktopSuperviseRenew", "desktopSuperviseRenew"]);
  });

  it("keeps its beat while the host's events change the lease many times a second", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: ARMED }));
    for (let revision = 2; revision <= 4; revision += 1) {
      await tick(300);
      // Held, running, held again: each a new snapshot, under the same enabling.
      await show(shown({ bridge, snapshot: snap({ armed: true, stateRevision: revision, state: revision % 2 === 0 ? "running" : "held", holder: holderOf() }) }));
    }
    expect(sent).toEqual([]);
    await tick(100);
    expect(sent).toEqual([RENEW]);
    await tick(1000);
    expect(sent).toEqual([RENEW, RENEW]);
  });

  it.each([
    ["the connection drops", { connected: false }],
    ["the host turns it off", { snapshot: IDLE }],
    ["a Stop holds", { snapshot: STOPPED }],
    ["the window is on another host", { hostId: "h2" }],
    ["the host has restarted", { bootId: "b2" }],
    ["the lease is from before a dropped connection", { confirmed: false }],
    ["the window is leaving the machine", { leaving: true }],
  ])("stops at once when %s", async (_why, change) => {
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(shown({ bridge, snapshot: ARMED, ...change }));
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("renews no more where the window did not leave the machine after all: a Stop was sent for what was enabled, and only explicitly enabling anew is renewed", async () => {
    const { bridge, sent } = hostThat((request) =>
      request.op === "desktopSuperviseArm"
        ? { kind: "desktopLeaseStatus", snapshot: snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 }) }
        : renewed(),
    );
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(shown({ bridge, snapshot: ARMED, leaving: true }));
    await tick(5000);
    // Still on the machine, and the lease still enabled as far as the host has said.
    await show(shown({ bridge, snapshot: ARMED }));
    await tick(5000);
    expect(sent).toEqual([RENEW]);
    // A newer armed broadcast alone never lifts post-leave suppression: only explicit Enable does.
    await show(shown({ bridge, snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    await tick(5000);
    expect(sent).toEqual([RENEW]);
    // Once the host turns it off and the person explicitly enables anew, renewal resumes.
    await show(shown({ bridge, snapshot: IDLE }));
    await settled();
    await press(button(page, ENABLE));
    await show(shown({ bridge, snapshot: snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    await tick(1000);
    expect(sent).toEqual([RENEW, ARM, RENEW]);
  });

  it("sends none while its own Stop is not answered, and none after it where the host refused the Stop: only explicitly enabling anew is renewed", async () => {
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopLeaseForceStop") {
        return answer.promise;
      }
      if (request.op === "desktopSuperviseArm") {
        return { kind: "desktopLeaseStatus", snapshot: snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 }) };
      }
      return renewed();
    });
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await press(button(page, DISABLE));
    expect(label(page)).toBe("Disabling…");
    // However long the Stop takes: a Renew after it would keep enabled what it is to end.
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
    // Refused: the host holds the lease as it did, enabled, and says so.
    answer.give({ kind: "error", code: "lease-failed", message: "the desktop is busy" });
    await tick();
    expect(alerts(page)).toEqual(["Disable was not confirmed by Local: the desktop is busy. Computer Use may still be going on there.Dismiss"]);
    expect(stateOf(page)).toBe("enabled");
    // Never renewed again for what was enabled, however long the host says it is: the host turns it off by itself.
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
    // The host turned it off, which enables nothing, renews nothing, and clears the sticky warning.
    await show(shown({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 2, detail: "supervision renewal deadline expired" }) }));
    await tick(5000);
    expect(alerts(page)).toEqual([]);
    expect(sent).toEqual([RENEW, STOP]);
    // Explicitly enabled anew by the person: renewed again.
    await settled();
    await press(button(page, ENABLE));
    await show(shown({ bridge, snapshot: snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    await tick(1000);
    expect(sent).toEqual([RENEW, STOP, ARM, RENEW]);
  });

  it.each([
    ["never reached the host", () => Promise.reject(new Error("the connection was lost"))],
    ["was refused by the shell, which sent nothing", () => Promise.reject(new Error("desktop control was meant for host 'h1' (boot 'b1'); it was not sent"))],
    ["was answered with something else", (): HostResponse => ({ kind: "ok" })],
  ])("renews no more for what was enabled where its Stop %s", async (_why, stopped) => {
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? stopped() : renewed()));
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    await press(button(page, DISABLE));
    expect(stateOf(page)).toBe("enabled");
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
  });

  it("renews nothing while another host holds the desktop: what was enabled here lapses at the host, and is offered again once the desktop is free", async () => {
    const { bridge, sent } = hostThat(renewed);
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    // Enabled here first; then the other host took the desktop. No Stop here could end what a Renew would keep enabled.
    await show(shown({ bridge, snapshot: snap({ ...EXTERNAL, controllerEpoch: 1, armed: true }) }));
    expect(stateOf(page)).toBe("externalBusy");
    expect(button(page, DISABLE)).toBeUndefined();
    expect(button(page, STOP_IT)).toBeUndefined();
    expect(off(theButton(page))).toBe(true);
    await tick(5000);
    expect(sent).toEqual([RENEW]);
    // The host turned it off when it heard no more, and the other host let go.
    await show(shown({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 4, detail: "supervision renewal deadline expired" }) }));
    expect(stateOf(page)).toBe("off");
    expect(off(button(page, ENABLE))).toBe(false);
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("stops when the window is taken away", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: ARMED }));
    await tick(1000);
    act(() => root?.unmount());
    root = null;
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("goes on whether or not its control is drawn: on a host left at Native, what is enabled is renewed all the same", async () => {
    const { bridge, sent } = hostThat(renewed);
    const page = await mount(shown({ bridge, snapshot: ARMED, computerUseConsensFlow: false }));
    expect(label(page)).toBe(DISABLE);
    await tick(2000);
    expect(sent).toEqual([RENEW, RENEW]);
  });

  it("renews nothing for a lease that is another host's, or another boot's", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: snap({ armed: true, hostId: "h2" }) }));
    await tick(3000);
    await show(shown({ bridge, snapshot: snap({ armed: true, bootId: "b0" }) }));
    await tick(3000);
    expect(sent).toEqual([]);
  });

  it("renews nothing it cannot pin", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(shown({ bridge, snapshot: ARMED, hostId: undefined }));
    await tick(3000);
    await show(shown({ bridge, snapshot: ARMED, bootId: undefined }));
    await tick(3000);
    await show(shown({ bridge, snapshot: ARMED, requireConnectionGen: true }));
    await tick(3000);
    expect(sent).toEqual([]);
  });

  it("drops a Renew's answer that lands after the window has gone to another host", async () => {
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat(() => answer.promise);
    await mount(shown({ bridge, snapshot: ARMED, onSnapshot }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(shown({ bridge, onSnapshot, hostId: "h2", bootId: "b2", snapshot: snap({ hostId: "h2", bootId: "b2" }) }));
    answer.give(renewed());
    await tick(3000);
    expect(onSnapshot).not.toHaveBeenCalled();
    // And nothing is sent to the host now selected on the old one's word.
    expect(sent).toEqual([RENEW]);
  });

  it("asks a host that refused once no more for what was enabled, and says nothing of it", async () => {
    const onSaid = vi.fn();
    const { bridge, sent } = hostThat(() => REFUSED);
    const page = await mount(shown({ bridge, snapshot: ARMED, onSaid }));
    for (let second = 0; second < 5; second += 1) {
      await tick(1000);
    }
    expect(sent).toEqual([RENEW]);
    // The host says in its events what the lease came to: no note per refusal.
    expect(alerts(page)).toEqual([]);
    expect(onSaid).not.toHaveBeenCalled();
    // Enabled anew (a new controller epoch): renewed again.
    await show(shown({ bridge, onSaid, snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    await tick(1000);
    expect(renews(sent)).toHaveLength(2);
  });

  it("goes on after a Renew that could not be sent: the link says so itself", async () => {
    let fails = true;
    const { bridge, sent } = hostThat(() => {
      if (fails) {
        fails = false;
        return Promise.reject(new Error("the host could not be reached"));
      }
      return renewed();
    });
    const page = await mount(shown({ bridge, snapshot: ARMED }));
    await tick(2000);
    expect(sent).toEqual([RENEW, RENEW]);
    expect(alerts(page)).toEqual([]);
  });
});

describe("disabling and stopping Computer Use", () => {
  it.each([
    ["enabled", ARMED, DISABLE],
    ["held", snap({ state: "held", holder: holderOf() }), STOP_IT],
    ["running", snap({ state: "running" }), STOP_IT],
    ["stopping", snap({ state: "stopping" }), "Stopping…"],
    ["queued for", snap({ queue: [QUEUED] }), STOP_IT],
  ])("sends the one pinned Stop while the desktop is %s", async (_state, snapshot, words) => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot }));
    expect(off(button(page, words))).toBe(false);
    await press(button(page, words));
    expect(sent).toEqual([STOP]);
  });

  it("is not offered while nothing could control the desktop", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: IDLE }));
    expect(label(page)).toBe(ENABLE);
    await show(shown({ bridge, snapshot: STOPPED }));
    expect(label(page)).toBe(ENABLE);
  });

  it("is never offered for a desktop another host holds, whatever else the lease says", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot: EXTERNAL }));
    for (const external of [EXTERNAL, snap({ state: "externalBusy" }), snap({ ...EXTERNAL, armed: true }), snap({ ...EXTERNAL, queue: [QUEUED] })]) {
      expect(desktopControlLive(external)).toBe(false);
      await show(shown({ bridge, snapshot: external }));
      expect(label(page)).toBe(ENABLE);
      expect(off(theButton(page))).toBe(true);
      await press(theButton(page));
    }
    expect(sent).toEqual([]);
  });

  it.each([
    ["did not complete it", false],
    ["says it completed it", true],
  ])("never says stopped where the answer is that another host holds the desktop, and the host %s", async (_why, completed) => {
    const onSaid = vi.fn();
    const taken = snap({ ...EXTERNAL, controllerEpoch: 2, stateRevision: 2 });
    const { bridge, sent } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed, snapshot: taken }));
    expect(await stopDesktop(bridge, HOST, BOOT)).toEqual({
      stop: "unconfirmed",
      why: EXTERNAL_STOP,
      snapshot: taken,
    });
    // Pressed while the lease was still told as enabled here: the other host took the desktop meanwhile.
    const page = await mount(<Kept bridge={bridge} first={ARMED} onSaid={onSaid} />);
    await press(button(page, DISABLE));
    expect(onSaid).not.toHaveBeenCalled();
    // Shown as the other host's, as the host answered it: not stopped, not blocked by a cleanup, and not this host's to stop.
    expect(stateOf(page)).toBe("externalBusy");
    expect(alerts(page)).toEqual([`Disable was not confirmed by Local: ${EXTERNAL_STOP}. Computer Use may still be going on there.Dismiss`, EXTERNAL_NOTE]);
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    await tick(5000);
    expect(sent).toEqual([STOP, STOP]);
  });

  it("sends one Stop pinned to the host and boot, says Stopping at once, then that it stopped", async () => {
    const answer = later<HostResponse>();
    const onSaid = vi.fn();
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? answer.promise : { kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(<Kept bridge={bridge} first={snap({ armed: true, state: "running", holder: holderOf() })} onSaid={onSaid} />);
    expect(control(page)?.dataset.look).toBe("active");
    await press(button(page, STOP_IT));
    expect(sent).toEqual([STOP]);
    // Before the host has answered.
    expect(stateOf(page)).toBe("stopping");
    expect(status(page)).toBe("Computer Use is stopping");
    const stopping = button(page, "Stopping…");
    expect(off(stopping)).toBe(true);
    expect(stopping?.getAttribute("aria-busy")).toBe("true");
    expect(onSaid).not.toHaveBeenCalled();

    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });
    await tick();
    expect(stateOf(page)).toBe("stopped");
    expect(onSaid).toHaveBeenCalledWith("Computer Use stopped on Local.");
    expect(alerts(page)).toEqual([]);
    expect(button(page, STOP_IT)).toBeUndefined();
    await settled();
    expect(off(button(page, ENABLE))).toBe(false);
    // Stopped is not renewed.
    await tick(5000);
    expect(sent).toEqual([STOP]);
  });

  it("says that it disabled what was only enabled, by the same Stop", async () => {
    const onSaid = vi.fn();
    const { bridge, sent } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED }));
    const page = await mount(<Kept bridge={bridge} first={ARMED} onSaid={onSaid} />);
    expect(control(page)?.dataset.look).toBe("on");
    await press(button(page, DISABLE));
    expect(sent).toEqual([STOP]);
    expect(onSaid).toHaveBeenCalledWith("Computer Use disabled on Local.");
    expect(label(page)).toBe(ENABLE);
    expect(control(page)?.dataset.look).toBe("off");
    expect(alerts(page)).toEqual([]);
  });

  it("warns honestly without claiming cleanup failed when Stop stopped control but failed to persist the disabled setting", async () => {
    const onSaid = vi.fn();
    const unpersisted = snap({
      controllerEpoch: 2,
      stateRevision: 2,
      state: "stoppedLatched",
      stopLatched: true,
      detail: "stopped by person, but failed to persist disabled state: database or disk is full",
    });
    const { bridge, sent } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: unpersisted }));
    const page = await mount(<Kept bridge={bridge} first={ARMED} onSaid={onSaid} />);
    await press(button(page, DISABLE));
    expect(alerts(page)).toEqual([
      "Computer Use stopped on Local, but the disabled setting was not saved: stopped by person, but failed to persist disabled state: database or disk is full. Control is off now, but it may revert to enabled if Local restarts.Dismiss",
    ]);
    expect(tones(page)).toEqual(["warn"]);
    // Never falsely claims cleanup failed or confirmed, and does not promise continued cleanup blocking.
    expect(alerts(page)[0]).not.toContain("cleanup failed");
    expect(onSaid).not.toHaveBeenCalled();
    expect(stateOf(page)).toBe("stopped");
    await settled();
    expect(off(button(page, ENABLE))).toBe(false);
    expect(sent).toEqual([STOP]);
  });

  it("says cleanup failed, once, where the host's answer says cleanup is pending", async () => {
    const onSaid = vi.fn();
    const pending = snap({ controllerEpoch: 2, stateRevision: 2, state: "cleanupFailed", stopLatched: true, cleanupPending: true });
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: pending }));
    const page = await mount(<Kept bridge={bridge} first={snap({ armed: true, state: "running", holder: holderOf() })} onSaid={onSaid} />);
    await press(button(page, STOP_IT));
    expect(stateOf(page)).toBe("cleanupFailed");
    expect(alerts(page)).toEqual([CLEANUP_FAILED]);
    expect(onSaid).not.toHaveBeenCalled();
    expect(off(button(page, ENABLE))).toBe(true);
  });

  it.each([
    ["the request never reached the host", () => Promise.reject(new Error("the connection was lost")), "the connection was lost"],
    ["the host refused it", (): HostResponse => ({ kind: "error", code: "scope-mismatch", message: "desktop host identity mismatch: expected boot_id b1, active boot is b9" }), "desktop host identity mismatch: expected boot_id b1, active boot is b9"],
  ])("never says stopped where %s", async (_why, answers, words) => {
    const onSaid = vi.fn();
    const onSnapshot = vi.fn();
    const { bridge, sent } = hostThat(answers);
    const page = await mount(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf() }), onSaid, onSnapshot }));
    await press(button(page, STOP_IT));
    expect(alerts(page)).toEqual([`Stop was not confirmed by Local: ${words}. Computer Use may still be going on there.Dismiss`]);
    expect(tones(page)).toEqual(["danger"]);
    expect(onSaid).not.toHaveBeenCalled();
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(stateOf(page)).toBe("running");
    // Still there to press again, at once.
    expect(off(button(page, STOP_IT))).toBe(false);
    await press(button(page, STOP_IT));
    expect(sent).toEqual([STOP, STOP]);
  });

  it.each([
    ["the host is not reached", { connected: false }, "Not connected to Local."],
    ["the host did not say which host it is", { hostId: undefined }, "This host did not say which host and boot it is, so it cannot be stopped from here."],
    ["the shell has not told which connection the window is on", { requireConnectionGen: true }, `${NOT_TOLD}, so it cannot be stopped from here.`],
  ])("sends no Stop that could not reach or be pinned: %s", async (_why, props, why) => {
    const { bridge, sent } = hostThat();
    const page = await mount(shown({ bridge, snapshot: ARMED, ...props }));
    const disable = button(page, DISABLE);
    expect(off(disable)).toBe(true);
    expect(tipLine(page, "why")).toBe(why);
    await press(disable);
    expect(sent.filter((one) => one.op === "desktopLeaseForceStop")).toEqual([]);
  });

  it("drops a Stop's answer that lands after the window has gone to another host", async () => {
    const onSaid = vi.fn();
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? answer.promise : REFUSED));
    const page = await mount(shown({ bridge, snapshot: ARMED, onSaid, onSnapshot }));
    await press(button(page, DISABLE));
    const there = { hostId: "h2", bootId: "b2", hostLabel: "Windows Box", isRemote: true, snapshot: snap({ hostId: "h2", bootId: "b2", armed: true }) };
    await show(shown({ bridge, onSaid, onSnapshot, ...there }));
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });
    await tick();
    // The other host's lease is not said to be stopped by this one's answer.
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(onSaid).not.toHaveBeenCalled();
    expect(stateOf(page)).toBe("enabled");
    expect(alerts(page)).toEqual([]);
  });
});

describe("the shell's connection a desktop control goes out on", () => {
  it("is named by the Arm, by each Renew and by the Stop, as the host and boot are", async () => {
    const { bridge, sent, pins } = hostThat((request) =>
      request.op === "desktopLeaseForceStop"
        ? { kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED }
        : { kind: "desktopLeaseStatus", snapshot: ARMED },
    );
    const page = await mount(<Kept bridge={bridge} first={IDLE} connectionGen={7} requireConnectionGen />);
    await press(button(page, ENABLE));
    await tick(1000);
    await press(button(page, DISABLE));
    expect(sent).toEqual([ARM, RENEW, STOP]);
    expect(pins).toEqual([7, 7, 7]);
  });

  it("is not waited for where there is no shell to tell one: each control goes out, and names none", async () => {
    const { bridge, sent, pins } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    await press(button(page, ENABLE));
    await tick(1000);
    expect(sent).toEqual([ARM, RENEW]);
    expect(pins).toEqual([undefined, undefined]);
  });

  it("holds back every control while a shell is there that has not told it, says why on the control, and lets them go the moment it has", async () => {
    const { bridge, sent, pins } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(shown({ bridge, requireConnectionGen: true }));
    expect(off(button(page, ENABLE))).toBe(true);
    expect(tipLine(page, "why")).toBe(`${NOT_TOLD}, so it cannot be enabled from here.`);
    await show(shown({ bridge, snapshot: ARMED, requireConnectionGen: true }));
    expect(off(button(page, DISABLE))).toBe(true);
    expect(tipLine(page, "why")).toBe(`${NOT_TOLD}, so it cannot be stopped from here.`);
    await tick(3000);
    expect(sent).toEqual([]);

    await show(shown({ bridge, snapshot: ARMED, requireConnectionGen: true, connectionGen: 7 }));
    expect(off(button(page, DISABLE))).toBe(false);
    expect(tipLine(page, "why")).toBeNull();
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    expect(pins).toEqual([7]);
  });

  it("is said apart from a host that did not say which host and boot it is", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, bootId: undefined, connectionGen: 7, requireConnectionGen: true }));
    expect(tipLine(page, "why")).toBe("This host did not say which host and boot it is, so it cannot be enabled from here.");
  });
});

describe("a host that dropped away", () => {
  it("is said under the bar as unconfirmed while Computer Use was on, with nothing renewed and nothing to press", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const running = snap({ armed: true, state: "running", holder: holderOf({ taskId: "T-4" }) });
    const page = await mount(shown({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: running }));
    expect(stateOf(page)).toBe("running");
    expect(holder(page)).toBe("pantry / @w1");
    await show(shown({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: running, connected: false }));
    expect(stateOf(page)).toBe("unconfirmed");
    expect(alerts(page)).toEqual([
      "Connection to Windows Box was lost while Computer Use was on. Its state is unconfirmed until Windows Box is reached again; nothing is enabled again by itself.",
    ]);
    expect(tones(page)).toEqual(["warn"]);
    expect(control(page)?.dataset.tone).toBe("warn");
    // Who held it is the last that was known: not said beside Stop as holding it now, nor is the control lit as in use.
    expect(status(page)).toBe("Computer Use is unconfirmed, last in use by pantry / @w1");
    expect(holder(page)).toBeNull();
    expect(control(page)?.dataset.look).toBe("off");
    expect(tip(page)[1]).toBe("Computer Use lets agents in every project on Windows Box control its apps, mouse and keyboard.");
    expect(off(button(page, STOP_IT))).toBe(true);
    expect(tipLine(page, "why")).toBe("Not connected to Windows Box.");
    await press(theButton(page));
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("is not shown as enabled again on reconnecting: it is checked, and only a fresh status says what it is", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(shown({ bridge, snapshot: ARMED, connected: false }));
    // Reached again, and not yet told anything on the new connection.
    await show(shown({ bridge, snapshot: ARMED, confirmed: false }));
    expect(stateOf(page)).toBe("checking");
    expect(status(page)).toBe("Checking Computer Use");
    expect(control(page)?.dataset.look).toBe("off");
    await tick(5000);
    expect(sent).toEqual([]);
    // The host turned it off when the connection closed: it stays so until the person enables it.
    await show(shown({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 2, detail: "supervising connection closed" }) }));
    expect(stateOf(page)).toBe("off");
    await settled();
    expect(off(button(page, ENABLE))).toBe(false);
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("can still be sent a Stop once it is reached again, before it has told its lease anew", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED }));
    const page = await mount(shown({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf() }), confirmed: false }));
    expect(stateOf(page)).toBe("checking");
    // What ends control waits for less than what enables it.
    expect(off(button(page, STOP_IT))).toBe(false);
    await press(button(page, STOP_IT));
    expect(sent).toEqual([STOP]);
  });

  it("is shown plainly as not reached where nothing was under way, with nothing said under the bar", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, connected: false }));
    expect(stateOf(page)).toBe("disconnected");
    expect(status(page)).toBe("Computer Use is not reached");
    expect(alerts(page)).toEqual([]);
    expect(off(button(page, ENABLE))).toBe(true);
  });
});

describe("a machine left with Computer Use on", () => {
  const CONFIRMED: PriorTargetWarning = { id: 1, host: "Windows Box", result: { stop: "confirmed" } };
  const UNCONFIRMED: PriorTargetWarning = { id: 2, host: "Build Mac", result: { stop: "unconfirmed", why: "the host had not answered after 2 s" } };
  const BLOCKED: PriorTargetWarning = { id: 3, host: "Local", result: { stop: "cleanupFailed" } };

  it("is named on the machine now selected, with what its Stop came to, until dismissed", async () => {
    const PERSIST_FAILED: PriorTargetWarning = {
      id: 4,
      host: "Studio Mac",
      result: { stop: "persistFailed", why: "stopped by person, but failed to persist disabled state: disk full" },
    };
    const dismissed: number[] = [];
    const { bridge } = hostThat();
    const page = await mount(
      shown({
        bridge,
        priorTargets: [CONFIRMED, UNCONFIRMED, BLOCKED, PERSIST_FAILED],
        onDismissPriorTarget: (id) => dismissed.push(id),
      }),
    );
    expect(alerts(page)).toEqual([
      "You left Windows Box. Computer Use was on there, and was stopped before you left.Dismiss",
      "You left Build Mac. Its Stop was not confirmed (the host had not answered after 2 s). Computer Use may still be going on there: check on that machine.Dismiss",
      "You left Local. Stop reached it, but cleanup failed: Computer Use stays blocked there until the host has reconciled it.Dismiss",
      "You left Studio Mac. Computer Use stopped there, but the disabled setting was not saved (stopped by person, but failed to persist disabled state: disk full). It may turn back on if that host restarts.Dismiss",
    ]);
    expect(tones(page)).toEqual(["warn", "danger", "danger", "warn"]);
    // The control says of this machine only, and is not coloured by a machine that was left.
    expect(stateOf(page)).toBe("off");
    expect(control(page)?.dataset.tone).toBeUndefined();

    const dismiss = [...page.querySelectorAll<HTMLButtonElement>(".computer-use-warning button")];
    expect(dismiss.map((one) => one.textContent)).toEqual(["Dismiss", "Dismiss", "Dismiss", "Dismiss"]);
    await press(dismiss[1]);
    expect(dismissed).toEqual([2]);
    await show(shown({ bridge, priorTargets: [CONFIRMED, BLOCKED] }));
    expect(alerts(page)).toHaveLength(2);
    expect(page.textContent).not.toContain("Build Mac");
  });

  it("is said after what is out of the ordinary on the machine now selected", async () => {
    const { bridge } = hostThat();
    const page = await mount(shown({ bridge, snapshot: EXTERNAL, priorTargets: [CONFIRMED] }));
    expect(alerts(page)).toEqual([EXTERNAL_NOTE, "You left Windows Box. Computer Use was on there, and was stopped before you left.Dismiss"]);
    expect(page.querySelector(".computer-use-warnings")?.getAttribute("aria-label")).toBe("Computer Use warnings");
  });
});

describe("the lease the window keeps", () => {
  it("takes a newer snapshot, and never an older one: a late answer does not undo a newer event", () => {
    const held = desktopLeaseTold(null, STOPPED, 1);
    expect(held).toEqual({ snapshot: STOPPED, reach: 1 });
    // An answer from before the Stop: an earlier epoch.
    expect(desktopLeaseTold(held, ARMED, 1)).toBe(held);
    // The same epoch, an earlier revision.
    expect(desktopLeaseTold(held, snap({ controllerEpoch: 2, stateRevision: 1, armed: true }), 1)).toBe(held);
    const rearmed = snap({ controllerEpoch: 3, stateRevision: 3, armed: true });
    expect(desktopLeaseTold(held, rearmed, 1)).toEqual({ snapshot: rearmed, reach: 1 });
  });

  it("changes nothing for the same snapshot told again on the same reach, and confirms it on a new one", () => {
    const held = desktopLeaseTold(null, ARMED, 1);
    // A Renew's answer, every second: nothing is drawn again for it.
    expect(desktopLeaseTold(held, { ...ARMED }, 1)).toBe(held);
    expect(desktopLeaseTold(held, { ...ARMED }, 2)).toEqual({ snapshot: ARMED, reach: 2 });
  });

  it("takes whatever a restarted host tells, whose epochs start again", () => {
    const held = desktopLeaseTold(null, STOPPED, 1);
    const restarted = snap({ bootId: "b2", controllerEpoch: 0, stateRevision: 0 });
    expect(desktopLeaseTold(held, restarted, 2)).toEqual({ snapshot: restarted, reach: 2 });
  });

  it("takes a desktop taken by another host, and its release, each as a newer revision of the lease", () => {
    const armed = desktopLeaseTold(null, ARMED, 1);
    const taken = desktopLeaseTold(armed, snap({ ...EXTERNAL, controllerEpoch: 1, stateRevision: 2, armed: true }), 1);
    expect(taken.snapshot.state).toBe("externalBusy");
    const released = snap({ armed: true, stateRevision: 3 });
    expect(desktopLeaseTold(taken, released, 1)).toEqual({ snapshot: released, reach: 1 });
  });

  it("counts a host as reached only while it is connected and its heartbeat is not lost", () => {
    const connected = { kind: "connected", hostVersion: "4.0.0-alpha.36", since: 1 } as const;
    const health = (status: "connected" | "degraded" | "unreachable") => ({ status, missedPongs: status === "connected" ? 0 : 3, lastSeenMs: 1 });
    expect(desktopReached(connected)).toBe(true);
    expect(desktopReached({ ...connected, health: health("connected") })).toBe(true);
    expect(desktopReached({ ...connected, health: health("degraded") })).toBe(true);
    expect(desktopReached({ ...connected, health: health("unreachable") })).toBe(false);
    expect(desktopReached({ kind: "connecting" })).toBe(false);
    expect(desktopReached({ kind: "noHost", why: "the host has stopped", reason: "stopped" })).toBe(false);
  });
});

describe("the Stop a machine is sent before the window leaves it", () => {
  it("is not sent where nothing could control the desktop", async () => {
    const { bridge, sent } = hostThat();
    expect(await departDesktop(bridge, null, true)).toBeNull();
    expect(await departDesktop(bridge, IDLE, true)).toBeNull();
    expect(await departDesktop(bridge, STOPPED, true)).toBeNull();
    // Another host's control is not this host's to stop, whoever it names as holder.
    expect(await departDesktop(bridge, EXTERNAL, true)).toBeNull();
    expect(await departDesktop(bridge, snap({ ...EXTERNAL, armed: true }), true)).toBeNull();
    expect(sent).toEqual([]);
  });

  it("is pinned to the host and boot the lease is of, and confirmed by the host's answer", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED }));
    for (const live of [ARMED, snap({ holder: holderOf() }), snap({ state: "running" }), snap({ state: "stopping" }), snap({ queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", queuedAtMs: 1 }] })]) {
      expect(await departDesktop(bridge, live, true)).toEqual({ first: { stop: "confirmed", snapshot: STOPPED }, late: null });
    }
    expect(sent).toEqual([STOP, STOP, STOP, STOP, STOP]);
  });

  it("is unconfirmed, and nothing is sent, where the host is not reached or the lease names no host", async () => {
    const { bridge, sent } = hostThat();
    expect(await departDesktop(bridge, ARMED, false)).toEqual({ first: { stop: "unconfirmed", why: "the host was not reached when you left it" }, late: null });
    const unnamed = await departDesktop(bridge, snap({ armed: true, hostId: "" }), true);
    expect(unnamed?.first.stop).toBe("unconfirmed");
    expect((await stopDesktop(bridge, HOST, undefined)).stop).toBe("unconfirmed");
    // Never a Stop that names no host: it could land on whichever machine is selected.
    expect(sent).toEqual([]);
  });

  it("is pinned to the shell's connection being left too, and names none where there is no shell to tell one", async () => {
    const { bridge, sent, pins } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED }));
    await departDesktop(bridge, ARMED, true, { connectionGen: 7, requireConnectionGen: true });
    await departDesktop(bridge, ARMED, true);
    expect(sent).toEqual([STOP, STOP]);
    expect(pins).toEqual([7, undefined]);
  });

  it("is unconfirmed, and nothing is sent, where a shell is there that has not told which connection is being left", async () => {
    const { bridge, sent } = hostThat();
    const why = "this window was not told which connection it is on, so Stop could not be pinned to it";
    expect(await departDesktop(bridge, ARMED, true, { requireConnectionGen: true })).toEqual({ first: { stop: "unconfirmed", why }, late: null });
    expect(await stopDesktop(bridge, HOST, BOOT, { requireConnectionGen: true })).toEqual({ stop: "unconfirmed", why });
    // Never a Stop on whichever connection the shell happens to be on: it could land on a machine selected since.
    expect(sent).toEqual([]);
  });

  it("says cleanup failed where the host received it and did not complete it, and persistFailed where only saving failed", async () => {
    const pending = snap({ state: "cleanupFailed", cleanupPending: true });
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: pending }));
    expect((await departDesktop(bridge, ARMED, true))?.first).toEqual({ stop: "cleanupFailed", snapshot: pending });

    const unpersisted = snap({
      state: "stoppedLatched",
      stopLatched: true,
      detail: "stopped by person, but failed to persist disabled state: disk full",
    });
    const { bridge: persistBridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: unpersisted }));
    expect((await departDesktop(persistBridge, ARMED, true))?.first).toEqual({
      stop: "persistFailed",
      why: "stopped by person, but failed to persist disabled state: disk full",
      snapshot: unpersisted,
    });
  });

  it("is unconfirmed, and no cleanup is said to have failed, where the host answers that another host holds the desktop", async () => {
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: EXTERNAL }));
    expect((await departDesktop(bridge, ARMED, true))?.first).toEqual({
      stop: "unconfirmed",
      why: EXTERNAL_STOP,
      snapshot: EXTERNAL,
    });
  });

  it("does not hold the switch for a host that does not answer: unconfirmed after the wait, and the answer is told when it comes", async () => {
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat(() => answer.promise);
    let departure: Awaited<ReturnType<typeof departDesktop>> | undefined;
    void departDesktop(bridge, ARMED, true).then((left) => {
      departure = left;
    });
    await tick(1999);
    expect(departure).toBeUndefined();
    await tick(1);
    expect(departure?.first).toEqual({ stop: "unconfirmed", why: "the host had not answered after 2 s" });
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });
    expect(await departure?.late).toEqual({ stop: "confirmed", snapshot: STOPPED });
    // One Stop, sent once: never again, to anyone.
    expect(sent).toEqual([STOP]);
  });

  it("is unconfirmed where the request fails, in the link's words", async () => {
    const { bridge } = hostThat(() => Promise.reject(new Error("the session was closed")));
    expect((await departDesktop(bridge, ARMED, true))?.first).toEqual({ stop: "unconfirmed", why: "the session was closed" });
  });
});

describe("persistent enable, recovering supervision, blockers and bounded backoff", () => {
  const AUTO_ARM: HostRequest = { op: "desktopSuperviseArm", expected_host_id: HOST, expected_boot_id: BOOT, ttl_ms: 3000, auto_restore: true };
  const RECOVERING = snap({ enabled: true, armed: false, controllerEpoch: 2, stateRevision: 2, detail: "supervision renewal deadline expired" });
  const RESTORED = snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 });

  it("exports the 1s..15s recovery backoff bounds and classifies OS blockers and terminal refusals", () => {
    expect(RECOVERY_INITIAL_MS).toBe(1000);
    expect(RECOVERY_MAX_MS).toBe(15000);

    expect(computerUseBlocker("supervision renewal deadline expired")).toBeNull();
    expect(computerUseBlocker("supervising connection closed")).toBeNull();
    expect(computerUseBlocker("desktop control is blocked")).toBeNull();
    expect(computerUseBlocker("macOS desktop screen is locked; unlock the desktop before using Computer Use.")).toBe("screenLocked");
    expect(computerUseBlocker("Windows desktop is locked or showing a secure prompt.")).toBe("screenLocked");
    expect(computerUseBlocker("interactive desktop session lost (macos-locked)")).toBe("screenLocked");
    expect(computerUseBlocker("desktop interactive session unavailable: macOS desktop screen is locked.")).toBe("screenLocked");
    expect(computerUseBlocker("Operating-system Accessibility permission is not granted.")).toBe("missingPermissions");
    expect(computerUseBlocker("desktop OS permission missing: Accessibility permission is not granted on this host.")).toBe("missingPermissions");
    expect(computerUseBlocker("macOS Accessibility permission is not granted for ConsensFlow.app.")).toBe("missingPermissions");
    expect(computerUseBlocker("macOS System & App Protection Override permission is not granted for ConsensFlow 4.")).toBe("missingPermissions");
    expect(computerUseBlocker("macOS Device Control and Data Access permission is not granted for ConsensFlow 4.")).toBe("missingPermissions");
    expect(computerUseBlocker("System & App Protection Override not granted")).toBe("missingPermissions");
    expect(computerUseBlocker("Host is running in headless boot mode without an interactive macOS GUI session.")).toBe("noDesktopSession");
    expect(computerUseBlocker("desktop interactive session unavailable: interactive desktop session unavailable (linux-unknown)")).toBe("noDesktopSession");
    expect(computerUseBlocker("Windows Session 0 service has no interactive desktop.")).toBe("noDesktopSession");
    expect(computerUseBlocker("interactive desktop session lost (windows-disconnected)")).toBe("noDesktopSession");

    expect(autoRestoreTerminalRefusal("lease-failed", "desktop control is stop-latched until explicitly re-armed by the person")).toBe(true);
    expect(autoRestoreTerminalRefusal("lease-failed", "desktop control is not enabled on this host")).toBe(true);
    expect(autoRestoreTerminalRefusal("not-allowed", "desktop supervision belongs to another connection")).toBe(true);
    expect(autoRestoreTerminalRefusal("lease-failed", "desktop is held by another host on this physical session")).toBe(true);
    expect(autoRestoreTerminalRefusal("lease-failed", "desktop cleanup is still pending; control is blocked until reconciled")).toBe(true);
    expect(autoRestoreTerminalRefusal("scope-mismatch", "desktop host identity mismatch: expected boot_id b1")).toBe(true);
    expect(autoRestoreTerminalRefusal("lease-failed", "macOS desktop screen is locked")).toBe(false);
    expect(autoRestoreTerminalRefusal("not-allowed", "Accessibility permission is not granted")).toBe(false);
    expect(autoRestoreTerminalRefusal("lease-failed", "desktop teardown is currently in progress")).toBe(false);
  });

  it("recovers automatically from idle supervision expiry (with no active agent) via auto_restore: true and resumes renewal", async () => {
    const { bridge, sent, pins } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm") {
        return {
          kind: "desktopLeaseStatus",
          snapshot: request.auto_restore ? RESTORED : snap({ enabled: true, armed: true, controllerEpoch: 1, stateRevision: 1 }),
        };
      }
      return { kind: "desktopLeaseStatus", snapshot: RESTORED };
    });

    const page = await mount(<Kept bridge={bridge} first={IDLE} connectionGen={4} requireConnectionGen />);
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");
    expect(sent).toEqual([ARM]);
    expect(pins).toEqual([4]);

    // Idle with no active agent: supervision expires while user choice `enabled: true` stays saved on the host.
    await show(<Kept key="lapsed" bridge={bridge} first={RECOVERING} connectionGen={4} requireConnectionGen />);
    // Immediate 0ms auto_restore: true restores supervision and resumes 1s renewals on the new controllerEpoch.
    expect(sent).toEqual([ARM, AUTO_ARM]);
    expect(pins).toEqual([4, 4]);
    expect(stateOf(page)).toBe("enabled");
    expect(label(page)).toBe(DISABLE);
    await tick(1000);
    expect(sent).toEqual([ARM, AUTO_ARM, RENEW]);
    expect(pins).toEqual([4, 4, 4]);
  });

  it("renews immediately on visibilitychange/focus while enabled, and refreshes status into auto_restore if a Renew fails after backgrounding", async () => {
    let hostExpired = false;
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopSuperviseRenew") {
        return hostExpired ? REFUSED : { kind: "desktopLeaseStatus", snapshot: snap({ enabled: true, armed: true }) };
      }
      if (request.op === "desktopLeaseStatus") {
        return { kind: "desktopLeaseStatus", snapshot: RECOVERING };
      }
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        hostExpired = false;
        return { kind: "desktopLeaseStatus", snapshot: RESTORED };
      }
      return { kind: "ok" };
    });

    const page = await mount(<Kept bridge={bridge} first={snap({ enabled: true, armed: true })} />);
    // Before 1s tick, window focus triggers an immediate Renew.
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await tick();
    expect(sent).toEqual([RENEW]);

    // Backgrounding throttled timers so the host expired supervision without the broadcast reaching the tab yet.
    hostExpired = true;
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await tick();
    // Renew failed -> refreshed desktopLeaseStatus -> saw enabled && !armed -> immediately sent auto_restore: true!
    expect(sent).toEqual([RENEW, RENEW, { op: "desktopLeaseStatus" }, AUTO_ARM]);
    expect(stateOf(page)).toBe("enabled");
    expect(label(page)).toBe(DISABLE);
  });

  it("shows 'Enabled · Waiting for connection' and specific OS blockers on the single compact button, keeps narrow-width CSS & amber look, and allows one-click Disable", async () => {
    const pending = later<HostResponse>();
    const { bridge, sent } = hostThat((request) =>
      request.op === "desktopLeaseForceStop"
        ? { kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ ...STOPPED, enabled: false }) }
        : pending.promise,
    );

    const page = await mount(shown({ bridge, snapshot: RECOVERING }));
    expect(stateOf(page)).toBe("recovering");
    expect(control(page)?.dataset.look).toBe("recovering");
    expect(control(page)?.dataset.tone).toBe("warn");
    expect(label(page)).toBe("Enabled · Waiting for connection");
    expect(page.querySelector(".computer-use-what")?.textContent).toBe(" · Waiting for connection");
    expect(status(page)).toBe("Computer Use is enabled — waiting for connection");
    // No noisy warning banner under the bar during recovery, and honest tooltip copy.
    expect(alerts(page)).toEqual([]);
    expect(tip(page)[1]).toBe(
      "Computer Use stays enabled on this computer until you disable or stop it. Active control pauses automatically when supervision is lost and never replays interrupted input. Press to disable Computer Use.",
    );

    // Stylesheet styles data-look="recovering" in amber and hides .computer-use-what visually at 761px..1320px (including 960px).
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../styles/desktop.css"), "utf8").replace(/\s+/g, " ");
    expect(sheet).toContain('.computer-use[data-look="recovering"] .computer-use-button');

    // Disconnected while persisted-enabled (no active holder) also shows "Enabled · Waiting for connection".
    await show(shown({ bridge, snapshot: RECOVERING, connected: false }));
    expect(stateOf(page)).toBe("unconfirmed");
    expect(label(page)).toBe("Enabled · Waiting for connection");
    expect(off(theButton(page))).toBe(true);

    // Specific OS blockers from snapshot.detail on the single button.
    for (const [detail, expectedLabel, expectedWhat, expectedStatus] of [
      ["macOS desktop screen is locked; unlock the desktop before using Computer Use.", "Enabled · Screen locked", " · Screen locked", "Computer Use is enabled — screen locked"],
      ["Operating-system Accessibility permission is not granted.", "Enabled · Missing permissions", " · Missing permissions", "Computer Use is enabled — missing permissions"],
      ["Host is running outside a signed-in interactive Windows desktop session.", "Enabled · No desktop session", " · No desktop session", "Computer Use is enabled — no desktop session"],
    ] as const) {
      await show(shown({ bridge, snapshot: snap({ ...RECOVERING, detail }) }));
      expect(stateOf(page)).toBe("recovering");
      expect(label(page)).toBe(expectedLabel);
      expect(page.querySelector(".computer-use-what")?.textContent).toBe(expectedWhat);
      expect(status(page)).toBe(expectedStatus);
      expect(off(theButton(page))).toBe(false);
    }

    // Specific OS blocker reported by the latest auto_restore refusal when snapshot.detail only mentions expiry.
    const { bridge: lockBridge } = hostThat(() => ({
      kind: "error",
      code: "lease-failed",
      message: "macOS desktop screen is locked; unlock the desktop before using Computer Use.",
    }));
    const lockedPage = await mount(shown({ bridge: lockBridge, snapshot: RECOVERING }));
    expect(label(lockedPage)).toBe("Enabled · Screen locked");
    expect(tipLine(lockedPage, "said")).toBe("The host says: macOS desktop screen is locked; unlock the desktop before using Computer Use.");

    // externalBusy even with enabled: true keeps "Another host holds this desktop" with zero local Stop and zero auto-retry.
    const { bridge: extBridge, sent: extSent } = hostThat();
    const extPage = await mount(shown({ bridge: extBridge, snapshot: snap({ ...EXTERNAL, enabled: true }) }));
    expect(stateOf(extPage)).toBe("externalBusy");
    expect(status(extPage)).toBe("Another host holds this desktop");
    expect(off(theButton(extPage))).toBe(true);
    await tick(15000);
    expect(extSent).toEqual([]);

    // One-click Disable while recovering (including right after running -> recovering without any settling trap).
    const { bridge: stopBridge, sent: stopSent } = hostThat((request) =>
      request.op === "desktopLeaseForceStop"
        ? { kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ ...STOPPED, enabled: false, controllerEpoch: 5, stateRevision: 5 }) }
        : pending.promise,
    );
    const liveToRecoverPage = await mount(shown({ bridge: stopBridge, snapshot: snap({ enabled: true, armed: true, state: "running", holder: holderOf() }) }));
    await show(shown({ bridge: stopBridge, snapshot: RECOVERING }));
    expect(label(liveToRecoverPage)).toBe("Enabled · Waiting for connection");
    expect(off(theButton(liveToRecoverPage))).toBe(false);
    await press(theButton(liveToRecoverPage));
    expect(stopSent.filter((one) => one.op === "desktopLeaseForceStop")).toEqual([STOP]);
    expect(sent.filter((one) => one.op === "desktopLeaseForceStop")).toEqual([]);
  });

  it("backs off exponentially (1s -> 2s -> 4s -> 8s -> 15s cap) with at most one in-flight auto_restore, and wakes immediately on recoveryNeeded, visibility, focus, online and reconnect", async () => {
    let failMode: "transient" | "inflight" | "ok" = "transient";
    let inflight = later<HostResponse>();
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        if (failMode === "transient") {
          return Promise.reject(new Error("connection reset"));
        }
        if (failMode === "inflight") {
          return inflight.promise;
        }
        return { kind: "desktopLeaseStatus", snapshot: RESTORED };
      }
      return { kind: "ok" };
    });

    const page = await mount(shown({ bridge, snapshot: RECOVERING }));
    const autoArms = () => sent.filter((one) => one.op === "desktopSuperviseArm");

    // Attempt 1 fired immediately at 0ms.
    expect(autoArms()).toHaveLength(1);

    // Backoff schedule: 1s -> 2s -> 4s -> 8s -> 15s -> 15s cap.
    for (const [waitMs, expectedCount] of [
      [999, 1],
      [1, 2],
      [1999, 2],
      [1, 3],
      [3999, 3],
      [1, 4],
      [7999, 4],
      [1, 5],
      [14999, 5],
      [1, 6],
      [14999, 6],
      [1, 7],
    ] as const) {
      await tick(waitMs);
      expect(autoArms()).toHaveLength(expectedCount);
    }

    // Immediate 0ms wake on host pushing snapshot.recoveryNeeded: true (cancelling the 15s backoff!).
    const wakeSnap = snap({ ...RECOVERING, stateRevision: 3, recoveryNeeded: true });
    expect(desktopLeaseTold({ snapshot: RECOVERING, reach: 1 }, snap({ ...RECOVERING, recoveryNeeded: true }), 1).snapshot.recoveryNeeded).toBe(true);
    await show(shown({ bridge, snapshot: wakeSnap }));
    expect(autoArms()).toHaveLength(8);

    // While waiting in 1s backoff, hidden visibilitychange does NOT wake, visible visibilitychange wakes at 0ms.
    await tick(300);
    const prevVisibility = document.visibilityState;
    try {
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      await tick();
      expect(autoArms()).toHaveLength(8);

      Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      await tick();
      expect(autoArms()).toHaveLength(9);
    } finally {
      Object.defineProperty(document, "visibilityState", { configurable: true, value: prevVisibility });
    }

    // Window focus and online events also wake immediately at 0ms, and at most one request is ever in flight at once.
    await tick(300);
    failMode = "inflight";
    inflight = later<HostResponse>();
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
      window.dispatchEvent(new Event("online"));
    });
    await tick();
    // Only ONE in-flight auto_restore despite back-to-back focus + online events!
    expect(autoArms()).toHaveLength(10);

    // Reconnecting after disconnect cancels old state and retries immediately on fresh confirmation.
    await show(shown({ bridge, snapshot: wakeSnap, connected: false }));
    inflight.give({ kind: "desktopLeaseStatus", snapshot: RESTORED });
    await tick();
    // Dropped because connection dropped while in flight.
    expect(stateOf(page)).toBe("unconfirmed");

    failMode = "ok";
    const onSnapshot = vi.fn();
    await show(shown({ bridge, snapshot: RECOVERING, connected: true, confirmed: true, onSnapshot }));
    expect(autoArms()).toHaveLength(11);
    expect(onSnapshot).toHaveBeenCalledWith(RESTORED);
  });

  it.each([
    ["stop-latched", "lease-failed", "desktop control is stop-latched until explicitly re-armed by the person", snap({ ...STOPPED, enabled: false })],
    ["not enabled", "lease-failed", "desktop control is not enabled on this host", IDLE],
    ["another connection", "not-allowed", "desktop supervision belongs to another connection", RESTORED],
    ["externalBusy", "lease-failed", "desktop is held by another host on this physical session", EXTERNAL],
    ["cleanup pending", "lease-failed", "desktop cleanup is still pending; control is blocked until reconciled", snap({ state: "cleanupFailed", cleanupPending: true })],
    ["scope-mismatch", "scope-mismatch", "desktop host identity mismatch: expected boot_id b1, active boot is b2", IDLE],
  ])("stops retrying on non-retryable %s refusal and refreshes desktopLeaseStatus", async (_case, code, message, authoritative) => {
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm") {
        return { kind: "error", code, message };
      }
      if (request.op === "desktopLeaseStatus") {
        return { kind: "desktopLeaseStatus", snapshot: authoritative };
      }
      return { kind: "ok" };
    });

    await mount(<Kept bridge={bridge} first={RECOVERING} />);
    expect(sent).toEqual([AUTO_ARM, { op: "desktopLeaseStatus" }]);
    // Never retries after a non-retryable refusal.
    await tick(30000);
    expect(sent.filter((one) => one.op === "desktopSuperviseArm")).toHaveLength(1);
  });

  it("ensures explicit Stop / Disable ALWAYS wins over delayed auto_restore, delayed renewal, and stale events", async () => {
    const delayedRestore = later<HostResponse>();
    const delayedStop = later<HostResponse>();
    const stoppedSnap = snap({ ...STOPPED, enabled: false, controllerEpoch: 4, stateRevision: 4 });
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        return delayedRestore.promise;
      }
      if (request.op === "desktopLeaseForceStop") {
        return delayedStop.promise;
      }
      return { kind: "desktopLeaseStatus", snapshot: RESTORED };
    });

    const page = await mount(<Kept bridge={bridge} first={RECOVERING} />);
    expect(sent).toEqual([AUTO_ARM]);
    expect(label(page)).toBe("Enabled · Waiting for connection");

    // User clicks Disable while auto_restore: true is in flight!
    await press(theButton(page));
    expect(sent).toEqual([AUTO_ARM, STOP]);
    expect(label(page)).toBe("Disabling…");

    // Delayed auto_restore resolves BEFORE Stop finishes — must be dropped and never revive enabled/armed!
    delayedRestore.give({ kind: "desktopLeaseStatus", snapshot: RESTORED });
    await tick();
    expect(stateOf(page)).toBe("stopping");

    delayedStop.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: stoppedSnap });
    await tick();
    expect(stateOf(page)).toBe("stopped");
    expect(label(page)).toBe(ENABLE);

    // No delayed renewal or auto_restore ever fires after Stop, even on focus/visibility events.
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
      window.dispatchEvent(new Event("online"));
    });
    await tick(20000);
    expect(sent).toEqual([AUTO_ARM, STOP]);

    // Stale lower-epoch / lower-revision events never undo Stop in desktopLeaseTold.
    const held = desktopLeaseTold(null, stoppedSnap, 1);
    expect(desktopLeaseTold(held, RESTORED, 1)).toBe(held);
    expect(desktopLeaseTold(held, snap({ ...RESTORED, recoveryNeeded: true }), 1)).toBe(held);
  });
});

// ---------------------------------------------------------------------------------------------
// In the window
// ---------------------------------------------------------------------------------------------

const windowsBox: MachineProfile = { id: "win", label: "Windows Box", sshTarget: "gab@win", runMode: "user", lastHostId: "host-win", lastOs: "windows", lastArch: "x86_64", lastSeenMs: 1 };
const identity = (hostId: string, bootId: string): HostIdentityInfo => ({ hostId, bootId, os: "macos", arch: "aarch64", hostname: hostId, homeDir: "/home/demo", pathSep: "/", capabilities: ["update-readiness", "member-mcp"] });
type Control = Extract<HostRequest, { op: "desktopSuperviseArm" | "desktopSuperviseRenew" | "desktopLeaseForceStop" }>;
const isControl = (request: HostRequest): request is Control =>
  request.op === "desktopSuperviseArm" || request.op === "desktopSuperviseRenew" || request.op === "desktopLeaseForceStop";

/**
 * Two machines and the shell between them and the window: a request goes to whichever machine is
 * selected when it is sent, as the shell routes it, and each host refuses a control pinned to
 * another host or boot, as the host does. `happened` keeps the order of the controls and the
 * switches.
 */
function twoMachines(
  opts: {
    winComputerUse?: "native" | "consensflow";
    persistent?: boolean;
    arm?: Partial<Record<"local" | "win", () => Promise<HostResponse>>>;
    stop?: Partial<Record<"local" | "win", () => HostResponse | Promise<HostResponse>>>;
    start?: "local" | "win";
    removeRefused?: string;
    /** How the shell answers `machines.list()`, where not with its machines at once: given them, to tell late, changed, or never. */
    list?: (told: MachinesState) => Promise<MachinesState>;
  } = {},
) {
  const hosts = {
    local: { identity: identity("host-local", "b-loc"), computerUse: "consensflow" as const, lease: snap({ hostId: "host-local", bootId: "b-loc" }) },
    win: { identity: identity("host-win", "b-win"), computerUse: opts.winComputerUse ?? "native", lease: snap({ hostId: "host-win", bootId: "b-win" }) },
  };
  type Name = keyof typeof hosts;
  let selected: Name = opts.start ?? "local";
  let listed = [windowsBox];
  let since = 1;
  let state: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.36", since, host: hosts[selected].identity };
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const happened: string[] = [];
  const controls: Array<{ to: Name; request: Control }> = [];
  /** The shell's connection each control was pinned to, in the order they were sent: none where it named none. */
  const pins: Array<number | undefined> = [];
  /** Each `desktopLeaseStatus` asked, by the machine it went to, and what answers the next ones where not the lease at once. */
  const statusAsks: Name[] = [];
  let statusAnswer: (() => Promise<HostResponse>) | null = null;
  const become = (next: LinkState) => {
    state = next;
    for (const listener of stateListeners) listener();
  };
  const view = (name: Name): HostCapabilitiesView => ({
    settings: { browserUse: "native", computerUse: hosts[name].computerUse, revision: 0 },
    rows: [],
    hostPlatform: "macos/aarch64",
    isHeadless: false,
    nativeMemoryEnabled: false,
    authBrowserSupported: true,
  });
  const control = (to: Name, request: Control): HostResponse | Promise<HostResponse> => {
    const host = hosts[to];
    if (request.expected_host_id !== host.identity.hostId || request.expected_boot_id !== host.identity.bootId) {
      return { kind: "error", code: "scope-mismatch", message: `desktop host identity mismatch: expected host_id ${request.expected_host_id}, active host is ${host.identity.hostId}` };
    }
    const next = (change: Partial<DesktopLeaseSnapshot>) => {
      host.lease = { ...host.lease, ...change, controllerEpoch: host.lease.controllerEpoch + 1, stateRevision: host.lease.stateRevision + 1 };
      return host.lease;
    };
    switch (request.op) {
      case "desktopSuperviseArm":
        if (request.auto_restore) {
          if (host.lease.stopLatched || host.lease.state === "stoppedLatched") {
            return { kind: "error", code: "lease-failed", message: "desktop control is stop-latched until explicitly re-armed by the person" };
          }
          if (!host.lease.enabled || host.lease.cleanupPending || host.lease.state === "externalBusy") {
            return { kind: "error", code: "lease-failed", message: "desktop control is not enabled on this host" };
          }
          return opts.arm?.[to]?.() ?? { kind: "desktopLeaseStatus", snapshot: next({ enabled: true, armed: true, state: "idle" }) };
        }
        return (
          opts.arm?.[to]?.() ?? {
            kind: "desktopLeaseStatus",
            snapshot: next({ ...(opts.persistent ? { enabled: true } : {}), armed: true, stopLatched: false, state: "idle" }),
          }
        );
      case "desktopSuperviseRenew":
        return host.lease.armed ? { kind: "desktopLeaseStatus", snapshot: host.lease } : REFUSED;
      case "desktopLeaseForceStop":
        if (opts.stop?.[to]) {
          return opts.stop[to]();
        }
        return {
          kind: "desktopStopAck",
          received: true,
          completed: true,
          snapshot: next({ ...(opts.persistent ? { enabled: false } : {}), armed: false, stopLatched: true, state: "stoppedLatched", holder: null, queue: [] }),
        };
    }
  };
  const link: Link = {
    state: () => state,
    onState: (listener) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
    onEvent: (listener) => {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    retryNow: () => {
      since += 1;
      become({ kind: "connected", hostVersion: "4.0.0-alpha.36", since, host: hosts[selected].identity });
    },
    request: async (request, expectedConnectionGen) => {
      const to = selected;
      if (isControl(request)) {
        happened.push(`${request.op} → ${to}`);
        controls.push({ to, request });
        pins.push(expectedConnectionGen);
        return control(to, request);
      }
      switch (request.op) {
        case "desktopLeaseStatus":
          statusAsks.push(to);
          return statusAnswer?.() ?? { kind: "desktopLeaseStatus", snapshot: hosts[to].lease };
        case "hostCapabilitiesGet":
          return { kind: "hostCapabilities", view: view(to) };
        case "board":
          return request.call.call === "projectList" ? { kind: "board", reply: { reply: "projects", projects: [] } } : { kind: "ok" };
        default:
          return { kind: "ok" };
      }
    },
  };
  const machinesState = (): MachinesState => ({ activeMachineId: selected, connectionGen: since, appVersion: "4.0.0-alpha.36", minProtocol: 25, maxProtocol: 25, machines: listed });
  const unused = async (): Promise<never> => {
    throw new Error("not used here");
  };
  const machines: MachinesApi = {
    list: async () => opts.list?.(machinesState()) ?? machinesState(),
    select: async (machineId) => {
      happened.push(`select ${machineId}`);
      selected = machineId as Name;
      return { ...machinesState(), connectionGen: since + 1 };
    },
    probe: unused,
    install: unused,
    registerExisting: unused,
    // As the shell does it: the machine goes from the list, and the window is on Local.
    remove: async (machineId) => {
      happened.push(`remove ${machineId}`);
      if (opts.removeRefused !== undefined) {
        throw new Error(opts.removeRefused);
      }
      listed = listed.filter((one) => one.id !== machineId);
      selected = "local";
      return { ...machinesState(), connectionGen: since + 1 };
    },
    updateHost: unused,
    changeRunMode: unused,
    localHostStatus: async () => ({ running: true, pid: 1, version: "4.0.0-alpha.36" }),
    localHostStop: async () => true,
  };
  return {
    link,
    machines,
    hosts,
    happened,
    controls,
    pins,
    statusAsks,
    answerStatusWith: (answer: (() => Promise<HostResponse>) | null) => {
      statusAnswer = answer;
    },
    /** The connection to the selected machine drops, and comes back. */
    drop: () => become({ kind: "noHost", why: "The connection was lost.", reason: "error" }),
    reconnect: () => link.retryNow?.(),
    /** The selected machine's heartbeat, as the shell tells it of a link that stays open. */
    health: (status: "connected" | "degraded" | "unreachable") => {
      if (state.kind === "connected") {
        become({ ...state, health: { status, missedPongs: status === "connected" ? 0 : status === "degraded" ? 1 : 3, lastSeenMs: Date.now() } });
      }
    },
    /** The selected machine's lease changes by itself, and the host says so: what the last change was for is not said of this one. */
    leaseBecomes: (change: Partial<DesktopLeaseSnapshot>) => {
      const host = hosts[selected];
      const { detail: _, ...was } = host.lease;
      host.lease = { ...was, ...change, stateRevision: was.stateRevision + 1 };
      for (const listener of eventListeners) listener({ event: "desktopLeaseChanged", snapshot: host.lease });
    },
    /** Simulates a host restart onto a new bootId, preserving only its persisted `enabled` choice with `armed: false` and fresh epochs. */
    reboot: (name: Name, newBootId: string) => {
      const host = hosts[name];
      host.identity = { ...host.identity, bootId: newBootId };
      host.lease = snap({
        hostId: host.identity.hostId,
        bootId: newBootId,
        controllerEpoch: 0,
        stateRevision: 0,
        ...(host.lease.enabled !== undefined ? { enabled: host.lease.enabled } : {}),
        armed: false,
      });
    },
  };
}

async function switchTo(page: HTMLElement, label: string): Promise<void> {
  await press(page.querySelector<HTMLButtonElement>(".machine-trigger"));
  await press([...page.querySelectorAll<HTMLButtonElement>(".machine-option")].find((one) => one.textContent?.includes(label)));
}

/** The window on Windows Box, with an agent's desktop control running there. */
function running(opts: Parameters<typeof twoMachines>[0] = {}) {
  const world = twoMachines({ ...opts, start: "win" });
  world.hosts.win.lease = { ...world.hosts.win.lease, armed: true, state: "running", sessionLabel: "Console", holder: holderOf() };
  return world;
}

/** Removes the machine the window is on, from its settings. */
async function removeMachine(page: HTMLElement): Promise<void> {
  await press(page.querySelector<HTMLButtonElement>(".machine-trigger"));
  await press([...page.querySelectorAll<HTMLButtonElement>(".machine-option")].find((one) => one.textContent?.includes("Machine settings")));
  await press(button(page, "Remove machine…"));
  await press(button(page, "Yes, remove machine"));
}

describe("Computer Use in the window", () => {
  const LEFT_LOCAL = "You left Local. Computer Use was on there, and was stopped before you left.Dismiss";
  const LEFT_WIN = "You left Windows Box. Computer Use was on there, and was stopped before you left.Dismiss";
  const notConfirmed = (host: string, why: string) => `You left ${host}. Its Stop was not confirmed (${why}). Computer Use may still be going on there: check on that machine.Dismiss`;

  it("is one control in the command bar, right after the machine selector, with no banner under the bar; and is not there for Native with nothing under way", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(page.querySelectorAll(".computer-use")).toHaveLength(1);
    expect(page.querySelector(".command-bar > .machine-switcher + .computer-use")).not.toBeNull();
    expect(label(page)).toBe(ENABLE);
    expect(stateOf(page)).toBe("off");
    // Nothing of Computer Use under the bar, off or on.
    expect(page.querySelector(".shell-banners")).toBeNull();
    await press(button(page, ENABLE));
    expect(label(page)).toBe(DISABLE);
    expect(page.querySelector(".shell-banners")).toBeNull();
    await settled();
    await press(button(page, DISABLE));
    expect(page.querySelector(".status-text")?.textContent).toBe("Computer Use disabled on Local.");
    expect(page.querySelector(".shell-banners")).toBeNull();

    // The other machine keeps Computer Use Native, and nothing is under way on it.
    await switchTo(page, "Windows Box");
    expect(control(page)).toBeNull();
    expect(page.querySelector(".shell-banners")).toBeNull();
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
  });

  it("has no banner under the bar while an agent uses the desktop either: Stop is in the bar, with who has it", async () => {
    const world = running({ winComputerUse: "consensflow" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(label(page)).toBe(STOP_IT);
    expect(holder(page)).toBe("pantry / @w1");
    expect(tip(page)[1]).toContain("of Windows Box");
    expect(page.querySelector(".shell-banners")).toBeNull();
    await press(button(page, STOP_IT));
    expect(world.happened).toEqual(["desktopLeaseForceStop → win"]);
    expect(page.querySelector(".status-text")?.textContent).toBe("Computer Use stopped on Windows Box.");
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("stops Computer Use on the machine being left before it switches, pinned to that machine, and says so on the next", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);

    await switchTo(page, "Windows Box");
    // The Stop went to the machine left, while the shell still led to it, with that machine's own host and boot.
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local", "desktopLeaseForceStop → local", "select win"]);
    expect(world.controls.at(-1)).toEqual({ to: "local", request: { op: "desktopLeaseForceStop", expected_host_id: "host-local", expected_boot_id: "b-loc" } });
    expect(world.hosts.local.lease).toMatchObject({ armed: false, stopLatched: true, state: "stoppedLatched" });

    // On the machine now selected: the warning, first under the bar, and nothing of its own (Native, nothing under way).
    expect(alerts(page)).toEqual([LEFT_LOCAL]);
    expect(page.querySelectorAll(".shell-banners")).toHaveLength(1);
    expect(page.querySelector(".shell-banners")?.firstElementChild?.matches("section.computer-use-warnings")).toBe(true);
    expect(control(page)).toBeNull();
    // No Arm, Renew or Stop was ever sent to it, then or after.
    await tick(5000);
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
    expect(world.hosts.win.lease).toMatchObject({ armed: false, stopLatched: false, state: "idle" });

    await press(button(page, "Dismiss"));
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("keeps the warning on the way there and back, until it is dismissed", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    await switchTo(page, "Windows Box");
    expect(alerts(page)).toEqual([LEFT_LOCAL]);
    expect(control(page)).toBeNull();
    await switchTo(page, "Local");
    expect(alerts(page)).toHaveLength(1);
    expect(stateOf(page)).toBe("stopped");
    expect(label(page)).toBe(ENABLE);
  });

  it("switches after two seconds without an answer, says the Stop is unconfirmed, and never sends it again", async () => {
    const answer = later<HostResponse>();
    const world = twoMachines({ stop: { local: () => answer.promise } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    await switchTo(page, "Windows Box");
    // Waited for, on the machine being left, and not renewed there meanwhile: a Renew would keep enabled what the Stop is to end.
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local"]);
    await tick(2000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local", "select win"]);
    expect(alerts(page)).toEqual([notConfirmed("Local", "the host had not answered after 2 s")]);
    expect(tones(page)).toEqual(["danger"]);

    // Its answer, when it comes, only changes what is said of the machine left.
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ hostId: "host-local", bootId: "b-loc", controllerEpoch: 3, stateRevision: 3, state: "stoppedLatched", stopLatched: true }) });
    await tick(5000);
    expect(alerts(page)).toEqual([LEFT_LOCAL]);
    expect(control(page)).toBeNull();
    expect(world.controls.filter((one) => one.request.op === "desktopLeaseForceStop")).toHaveLength(1);
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
  });

  it("sends no Stop, and says none was confirmed, for a machine that is not reached when it is left", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    world.drop();
    await tick();
    expect(stateOf(page)).toBe("unconfirmed");
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "select win"]);
    expect(alerts(page).at(-1)).toContain("Its Stop was not confirmed (the host was not reached when you left it).");
  });

  it("stops Computer Use on a machine before it removes it, pinned to that machine, and says so on Local", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(stateOf(page)).toBe("running");
    expect(holder(page)).toBe("pantry / @w1");
    await removeMachine(page);
    // The Stop went first, while the shell still led to the machine, with that machine's own host and boot.
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win"]);
    expect(world.controls).toEqual([{ to: "win", request: { op: "desktopLeaseForceStop", expected_host_id: "host-win", expected_boot_id: "b-win" } }]);
    expect(world.hosts.win.lease).toMatchObject({ armed: false, stopLatched: true, state: "stoppedLatched", holder: null });

    // On Local, where the window now is: the warning of the machine left, by the name the selector gave it, and Local's own Computer Use, untouched.
    expect(alerts(page)).toEqual([LEFT_WIN]);
    expect(tones(page)).toEqual(["warn"]);
    expect(stateOf(page)).toBe("off");
    expect(label(page)).toBe(ENABLE);
    // Nothing that was the removed machine's is ever sent to Local: no Stop, no Arm, no Renew.
    await tick(5000);
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win"]);
    expect(world.hosts.local.lease).toMatchObject({ armed: false, stopLatched: false, state: "idle" });
    expect(page.querySelector(".machine-trigger")?.textContent).not.toContain("Windows Box");
  });

  it("removes a machine after two seconds without an answer to its Stop, says the Stop is unconfirmed, and sends Local none", async () => {
    const answer = later<HostResponse>();
    const world = running({ stop: { win: () => answer.promise } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await removeMachine(page);
    // Waited for, on the machine being removed: it is not removed yet.
    expect(world.happened).toEqual(["desktopLeaseForceStop → win"]);
    expect(button(page, "Removing…")?.disabled).toBe(true);
    await tick(2000);
    // Not renewed through the wait, though the lease still says enabled: a Renew would keep enabled what the Stop is to end.
    const untilRemoved = ["desktopLeaseForceStop → win", "remove win"];
    expect(world.happened).toEqual(untilRemoved);
    expect(alerts(page)).toEqual([notConfirmed("Windows Box", "the host had not answered after 2 s")]);
    expect(tones(page)).toEqual(["danger"]);
    // The lease last told as running was the removed machine's: nothing is renewed or stopped on its word on Local.
    await tick(5000);
    expect(world.happened).toEqual(untilRemoved);
    expect(stateOf(page)).toBe("off");

    // Its answer, when it comes, only changes what is said of the machine left.
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ hostId: "host-win", bootId: "b-win", controllerEpoch: 3, stateRevision: 3, state: "stoppedLatched", stopLatched: true }) });
    await tick(5000);
    expect(alerts(page)).toEqual([LEFT_WIN]);
    expect(stateOf(page)).toBe("off");
    // One Stop, never sent again, and nothing at all to Local.
    expect(world.happened).toEqual(untilRemoved);
    expect(world.hosts.local.lease).toMatchObject({ armed: false, stopLatched: false, state: "idle" });
  });

  it("sends no Stop for a machine that is not reached when it is removed, removes it all the same, and says none was confirmed", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    world.drop();
    await tick();
    expect(stateOf(page)).toBe("unconfirmed");
    await removeMachine(page);
    expect(world.happened).toEqual(["remove win"]);
    expect(alerts(page).at(-1)).toBe(notConfirmed("Windows Box", "the host was not reached when you left it"));
    await tick(5000);
    expect(world.controls).toEqual([]);
  });

  it("says nothing of a machine left where its removal was refused: the window is still on it, with its Computer Use stopped", async () => {
    const world = running({ removeRefused: "could not save machines.json: read-only file system" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await removeMachine(page);
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win"]);
    // Not left: no warning of a machine left, and the dialog says why, still open on that machine.
    expect(alerts(page)).toEqual(["could not save machines.json: read-only file system"]);
    expect(page.querySelector("#machine-settings-title")?.textContent).toBe("Machine settings · Windows Box");
    expect(stateOf(page)).toBe("stopped");
    // The leaving is over: enabled again there by the person, it is supervised again.
    await press(button(page, "Close"));
    await settled();
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");
    await tick(1000);
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win", "desktopSuperviseArm → win", "desktopSuperviseRenew → win"]);
    expect(alerts(page)).toEqual([]);
  });

  it("never supervises a machine again on what its departing Stop was sent for, where its removal was refused with the Stop not answered", async () => {
    const answer = later<HostResponse>();
    const world = running({ winComputerUse: "consensflow", stop: { win: () => answer.promise }, removeRefused: "could not save machines.json: read-only file system" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(1000);
    await removeMachine(page);
    await tick(2000);
    const untilRefused = ["desktopSuperviseRenew → win", "desktopLeaseForceStop → win", "remove win"];
    expect(world.happened).toEqual(untilRefused);
    // Not left, and not stopped as far as the host has said: shown as it is, with Stop there to press.
    expect(alerts(page)).toEqual(["could not save machines.json: read-only file system"]);
    expect(stateOf(page)).toBe("running");
    expect(off(button(page, STOP_IT))).toBe(false);
    // The Stop is still out: no Renew outlasts it, however long the window stays on the machine.
    await tick(5000);
    expect(world.happened).toEqual(untilRefused);

    // The host turned it off by itself when it heard no more, which enables nothing and renews nothing.
    world.leaseBecomes({ armed: false, state: "idle", holder: null, controllerEpoch: world.hosts.win.lease.controllerEpoch + 1, detail: "supervision renewal deadline expired" });
    await press(button(page, "Close"));
    await tick(5000);
    expect(stateOf(page)).toBe("off");
    expect(world.happened).toEqual(untilRefused);
    // Only the person enabling it anew, under a new controller epoch, is renewed.
    await press(button(page, ENABLE));
    await tick(1000);
    expect(world.happened).toEqual([...untilRefused, "desktopSuperviseArm → win", "desktopSuperviseRenew → win"]);
  });

  it("never renews again what was enabled where its Stop, pressed in the bar, failed: the host turns it off by itself, and only enabling anew is renewed", async () => {
    const world = twoMachines({ stop: { local: () => Promise.reject(new Error("the connection was lost")) } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    await tick(1000);
    await press(button(page, DISABLE));
    const untilStop = ["desktopSuperviseArm → local", "desktopSuperviseRenew → local", "desktopLeaseForceStop → local"];
    expect(world.happened).toEqual(untilStop);
    expect(alerts(page)).toEqual(["Disable was not confirmed by Local: the connection was lost. Computer Use may still be going on there.Dismiss"]);
    expect(stateOf(page)).toBe("enabled");
    await tick(5000);
    expect(world.happened).toEqual(untilStop);

    world.leaseBecomes({ armed: false, controllerEpoch: world.hosts.local.lease.controllerEpoch + 1, detail: "supervision renewal deadline expired" });
    await tick();
    await tick(5000);
    expect(stateOf(page)).toBe("off");
    expect(alerts(page)).toEqual([]);
    expect(world.happened).toEqual(untilStop);
    await press(button(page, ENABLE));
    await tick(1000);
    expect(world.happened).toEqual([...untilStop, "desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
  });

  it("supervises the machine come to once it is enabled there, with nothing renewed between the Stop and the enabling", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    await switchTo(page, "Local");
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win", "desktopLeaseForceStop → win", "select local"]);
    await press(button(page, ENABLE));
    await tick(1000);
    expect(world.happened.slice(3)).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
  });

  it("removes a machine with nothing under way on it without a Stop or a warning", async () => {
    const world = twoMachines({ start: "win" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await removeMachine(page);
    expect(world.happened).toEqual(["remove win"]);
    expect(alerts(page)).toEqual([]);
    expect(label(page)).toBe(ENABLE);
  });

  it("leaves nothing to say of a machine left with nothing under way", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["select win"]);
    expect(control(page)).toBeNull();
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
  });

  it("shows a dropped host as unconfirmed, and after it is back shows what it then says, enabling nothing", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    world.drop();
    await tick(5000);
    expect(stateOf(page)).toBe("unconfirmed");
    expect(alerts(page)).toContain("Connection to Local was lost while Computer Use was on. Its state is unconfirmed until Local is reached again; nothing is enabled again by itself.");
    // The host turned it off when its supervising connection closed.
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: false, controllerEpoch: 9, stateRevision: 9, detail: "supervising connection closed" };
    world.reconnect();
    await tick(5000);
    expect(stateOf(page)).toBe("off");
    expect(label(page)).toBe(ENABLE);
    expect(tipLine(page, "said")).toBe("The host says: supervising connection closed");
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
    // One Arm, the person's: nothing was enabled again, and nothing renewed on the old lease's word.
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it.each([
    [
      "is still enabled and supervised by this window, which is renewed again from then",
      (lease: DesktopLeaseSnapshot) => lease,
      "running",
      ["desktopSuperviseRenew → win", "desktopSuperviseRenew → win"],
    ],
    [
      "turned it off when it heard no more, which stays so",
      (lease: DesktopLeaseSnapshot) => ({ ...lease, armed: false, state: "idle" as const, holder: null, controllerEpoch: 9, stateRevision: 9, detail: "supervision renewal deadline expired" }),
      "off",
      ["desktopSuperviseRenew → win"],
    ],
  ])("counts a host whose heartbeat is lost as not reached, though its link is open, and after it is back shows only what a fresh status says: it %s", async (_what, told, shownAs, sentInAll) => {
    const world = running({ winComputerUse: "consensflow" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(1000);
    expect(stateOf(page)).toBe("running");
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    const asksBefore = world.statusAsks.length;

    // Heartbeats missed, and not yet lost: still reached.
    world.health("degraded");
    await tick();
    expect(stateOf(page)).toBe("running");

    // Lost. The link is still "connected": nothing has closed it.
    world.health("unreachable");
    await tick();
    expect(world.link.state().kind).toBe("connected");
    expect(stateOf(page)).toBe("unconfirmed");
    expect(alerts(page)).toContain("Connection to Windows Box was lost while Computer Use was on. Its state is unconfirmed until Windows Box is reached again; nothing is enabled again by itself.");
    expect(status(page)).toBe("Computer Use is unconfirmed, last in use by pantry / @w1");
    expect(off(button(page, STOP_IT))).toBe(true);
    // Nothing is renewed, and nothing asked, over a link that does not answer.
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    expect(world.statusAsks).toHaveLength(asksBefore);

    // Back. What was told before the loss is not shown as sure, and not renewed, until the host has told its lease anew.
    const answered = later<HostResponse>();
    world.answerStatusWith(() => answered.promise);
    world.health("connected");
    await tick(5000);
    expect(stateOf(page)).toBe("checking");
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    expect(world.statusAsks).toHaveLength(asksBefore + 1);

    answered.give({ kind: "desktopLeaseStatus", snapshot: told(world.hosts.win.lease) });
    await tick();
    expect(stateOf(page)).toBe(shownAs);
    await tick(1000);
    // No Arm, ever: the window enables nothing by itself.
    expect(world.happened).toEqual(sentInAll);
  });

  it("sends no Stop over a link whose heartbeat is lost: the machine is left with none confirmed", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    world.health("unreachable");
    await tick();
    expect(stateOf(page)).toBe("unconfirmed");
    await switchTo(page, "Local");
    expect(world.happened).toEqual(["select local"]);
    expect(alerts(page).at(-1)).toBe(notConfirmed("Windows Box", "the host was not reached when you left it"));
  });

  it("takes no answer on a later reach than the one it was asked on: what the host tells on the reach as it now is, is what is shown", async () => {
    const answer = later<HostResponse>();
    const world = twoMachines({ arm: { local: () => answer.promise } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    expect(label(page)).toBe("Enabling…");
    // The host is reached anew before the Arm is answered, and tells its lease on the new reach.
    world.health("unreachable");
    await tick();
    world.health("connected");
    await tick();
    expect(stateOf(page)).toBe("off");
    answer.give({ kind: "desktopLeaseStatus", snapshot: { ...world.hosts.local.lease, armed: true, controllerEpoch: 5, stateRevision: 5 } });
    await tick(5000);
    // Not shown as enabled on the word of an earlier reach, and nothing renewed on it.
    expect(stateOf(page)).toBe("off");
    expect(label(page)).toBe(ENABLE);
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it("pins every desktop control to the shell's connection too: the one it was pressed on, and for the departing Stop the one being left", async () => {
    const world = twoMachines({ winComputerUse: "consensflow" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    await tick(1000);
    await switchTo(page, "Windows Box");
    // The control is Windows Box's now, and explains itself as that machine's.
    expect(tip(page)[1]).toContain("agents in every project on Windows Box");
    await settled();
    await press(button(page, ENABLE));
    await tick(1000);
    expect(world.happened).toEqual([
      "desktopSuperviseArm → local",
      "desktopSuperviseRenew → local",
      "desktopLeaseForceStop → local",
      "select win",
      "desktopSuperviseArm → win",
      "desktopSuperviseRenew → win",
    ]);
    // The shell counted one connection on at the switch, and refuses what names another than the one it is on.
    expect(world.pins).toEqual([1, 1, 1, 2, 2]);
  });

  it("pins a desktop control to no connection where there is no shell to tell one, and waits for none", async () => {
    const world = twoMachines();
    // No shell: a browser's preview.
    const page = await mount(<App link={world.link} />);
    // In the bar all the same, where the machine selector would be.
    expect(page.querySelector(".command-bar > .computer-use")).not.toBeNull();
    await press(button(page, ENABLE));
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
    expect(world.pins).toEqual([undefined]);
  });

  it.each<[string, () => Promise<MachinesState>]>([
    ["has not told its machines yet", () => new Promise(() => undefined)],
    ["could not tell its machines", () => Promise.reject(new Error("the machines could not be read"))],
  ])("sends no Arm, Renew or Stop while the shell %s: none is pinned to a connection it has not told", async (_why, list) => {
    // Enabled, with an agent on the desktop: there is something to renew, and to stop.
    const world = twoMachines({ list });
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: true, state: "running", holder: holderOf() };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(stateOf(page)).toBe("running");
    const stop = button(page, STOP_IT);
    expect(off(stop)).toBe(true);
    expect(tipLine(page, "why")).toBe(`${NOT_TOLD}, so it cannot be stopped from here.`);
    await press(stop);
    await tick(5000);
    expect(world.controls).toEqual([]);

    // Nor is anything enabled once the desktop is free.
    world.leaseBecomes({ armed: false, state: "idle", holder: null });
    await tick();
    await settled();
    expect(stateOf(page)).toBe("off");
    const enable = button(page, ENABLE);
    expect(off(enable)).toBe(true);
    expect(tipLine(page, "why")).toBe(`${NOT_TOLD}, so it cannot be enabled from here.`);
    await press(enable);
    await tick(5000);
    expect(world.controls).toEqual([]);
  });

  it("renews and stops what is live the moment the shell tells its connection, pinned to that connection", async () => {
    const asked = later<void>();
    const world = twoMachines({ list: (told) => asked.promise.then(() => ({ ...told, connectionGen: 7 })) });
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: true, state: "running", holder: holderOf() };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(5000);
    expect(off(button(page, STOP_IT))).toBe(true);
    expect(world.controls).toEqual([]);

    asked.give();
    await tick();
    expect(stateOf(page)).toBe("running");
    expect(off(button(page, STOP_IT))).toBe(false);
    await tick(1000);
    await press(button(page, STOP_IT));
    expect(world.happened).toEqual(["desktopSuperviseRenew → local", "desktopLeaseForceStop → local"]);
    expect(world.pins).toEqual([7, 7]);
  });

  it("enables the moment the shell tells its connection, and supervises on that connection", async () => {
    const asked = later<void>();
    const world = twoMachines({ list: (told) => asked.promise.then(() => ({ ...told, connectionGen: 7 })) });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(off(button(page, ENABLE))).toBe(true);

    asked.give();
    await tick();
    const enable = button(page, ENABLE);
    expect(off(enable)).toBe(false);
    expect(tipLine(page, "why")).toBeNull();
    await press(enable);
    expect(stateOf(page)).toBe("enabled");
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
    expect(world.pins).toEqual([7, 7]);
  });

  it("takes no lease that does not name the host and boot the window is on", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, hostId: "", armed: true };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(stateOf(page)).toBe("checking");
    expect(label(page)).toBe("Checking…");
    world.leaseBecomes({ hostId: "host-win", bootId: "b-win" });
    await tick(5000);
    expect(stateOf(page)).toBe("checking");
    expect(world.controls).toEqual([]);
  });

  it("shows a desktop another host holds as that host's, sends it no Stop, and offers enabling again once the host says it is free", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(stateOf(page)).toBe("externalBusy");
    expect(alerts(page)).toEqual([EXTERNAL_NOTE]);
    expect(holder(page)).toBeNull();
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    await press(theButton(page));

    // The other host let go, and the host says so.
    world.leaseBecomes({ state: "idle", holder: null });
    await tick();
    expect(stateOf(page)).toBe("off");
    expect(alerts(page)).toEqual([]);
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it("leaves a machine whose desktop another host holds without a Stop or a warning: that control is not the machine's to stop", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["select win"]);
    expect(control(page)).toBeNull();
    expect(page.querySelector(".computer-use-warnings")).toBeNull();
  });

  it("never says stopped, and says whose the desktop is, where a Stop is answered that another host holds it; then offers enabling once it is free", async () => {
    const world = twoMachines({
      stop: {
        // As the host answers it: turned off here, not held stopped, and nothing of the other host's completed.
        local: () => {
          const lease = world.hosts.local.lease;
          world.hosts.local.lease = { ...lease, armed: false, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)", controllerEpoch: lease.controllerEpoch + 1, stateRevision: lease.stateRevision + 1 };
          return { kind: "desktopStopAck", received: true, completed: false, snapshot: world.hosts.local.lease };
        },
      },
    });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    await settled();
    await press(button(page, DISABLE));
    expect(stateOf(page)).toBe("externalBusy");
    expect(page.querySelector(".status-text")?.textContent ?? "").not.toMatch(/stopped|disabled/);
    expect(alerts(page)).toEqual([`Disable was not confirmed by Local: ${EXTERNAL_STOP}. Computer Use may still be going on there.Dismiss`, EXTERNAL_NOTE]);
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);

    world.leaseBecomes({ state: "idle", holder: null });
    await tick();
    expect(stateOf(page)).toBe("off");
    expect(alerts(page)).toEqual([]);
    await settled();
    expect(off(button(page, ENABLE))).toBe(false);
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local"]);
  });

  it("is there the moment Computer Use is set to ConsensFlow in Settings, by the host's own answer to the save", async () => {
    const link = fixtureLink();
    const asked = vi.spyOn(link, "request");
    const capabilityOps = () => asked.mock.calls.map(([request]) => request.op).filter((op) => op.startsWith("hostCapabilities"));
    const page = await mount(<App link={link} />);
    expect(control(page)).toBeNull();
    // Read once, when the host was reached.
    expect(capabilityOps()).toEqual(["hostCapabilitiesGet"]);
    await press(page.querySelector<HTMLButtonElement>('button[aria-label="App settings"]'));
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-capabilities"));
    await press(page.querySelector<HTMLInputElement>('.capability-choice[data-capability="computerUse"] input[value="consensflow"]'));
    // Settings is still open over it.
    expect(page.querySelector("#settings-panel-capabilities")).not.toBeNull();
    expect(page.querySelector(".command-bar > .computer-use")).not.toBeNull();
    expect(label(page)).toBe(ENABLE);
    expect(stateOf(page)).toBe("off");
    // And gone again with Native, while nothing is under way.
    await press(page.querySelector<HTMLInputElement>('.capability-choice[data-capability="computerUse"] input[value="native"]'));
    expect(control(page)).toBeNull();
    // Both views share one refresh per change event, even when Settings made the change.
    expect(capabilityOps()).toEqual([
      "hostCapabilitiesGet", "hostCapabilitiesGet",
      "hostCapabilitiesSet", "hostCapabilitiesGet",
      "hostCapabilitiesSet", "hostCapabilitiesGet",
    ]);
  });

  it("refreshes the command bar after a capability change in another window while Settings is closed", async () => {
    const link = fixtureLink();
    const page = await mount(<App link={link} />);
    expect(control(page)).toBeNull();
    await act(async () => {
      await link.request({ op: "hostCapabilitiesSet", computer_use: "consensflow" });
    });
    expect(label(page)).toBe(ENABLE);
    await act(async () => {
      await link.request({ op: "hostCapabilitiesSet", computer_use: "native" });
    });
    expect(control(page)).toBeNull();
  });

  it("preserves per-host enabled across app and host restarts (new bootId restores cleanly; disabled never auto-restores)", async () => {
    const world = twoMachines({ persistent: true });
    let page = await mount(<App link={world.link} machines={world.machines} />);
    // Starts with enabled: false — never auto-restores on mount.
    await tick(3000);
    expect(stateOf(page)).toBe("off");
    expect(world.controls).toEqual([]);

    // Person enables Computer Use on Local -> persisted `enabled: true`.
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");
    expect(world.hosts.local.lease.enabled).toBe(true);

    // Host restarts onto a new bootId (`b-loc-2`): starts with `enabled: true, armed: false`, controllerEpoch 0.
    world.drop();
    await tick();
    expect(stateOf(page)).toBe("unconfirmed");
    expect(label(page)).toBe("Enabled · Waiting for connection");
    world.reboot("local", "b-loc-2");
    world.reconnect();
    await tick();

    // Automatically restores live supervision pinned to the new bootId via auto_restore: true!
    expect(stateOf(page)).toBe("enabled");
    expect(label(page)).toBe(DISABLE);
    expect(world.controls.at(-1)).toEqual({
      to: "local",
      request: { op: "desktopSuperviseArm", expected_host_id: "host-local", expected_boot_id: "b-loc-2", ttl_ms: 3000, auto_restore: true },
    });

    // App restart (unmount and mount a fresh <App> while host has `enabled: true, armed: false`): restores cleanly.
    act(() => root?.unmount());
    root = null;
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: false, controllerEpoch: 5, stateRevision: 5 };
    page = await mount(<App link={world.link} machines={world.machines} />);
    expect(stateOf(page)).toBe("enabled");
    expect(label(page)).toBe(DISABLE);

    // Explicit Disable persists `enabled: false`; subsequent host restart onto `b-loc-3` NEVER auto-restores!
    await settled();
    await press(button(page, DISABLE));
    expect(world.hosts.local.lease.enabled).toBe(false);
    const controlsBeforeDisabledReboot = world.controls.length;
    world.drop();
    await tick();
    world.reboot("local", "b-loc-3");
    world.reconnect();
    await tick(5000);
    expect(stateOf(page)).toBe("off");
    expect(label(page)).toBe(ENABLE);
    expect(world.controls).toHaveLength(controlsBeforeDisabledReboot);
  });

  it("never transfers consent across hosts on remote host switching: Host B disabled stays off, while independently enabled Host B recovers on Host B only", async () => {
    const world = twoMachines({ winComputerUse: "consensflow", persistent: true });
    world.hosts.local.lease = { ...world.hosts.local.lease, enabled: false };
    world.hosts.win.lease = { ...world.hosts.win.lease, enabled: false };

    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, ENABLE));
    expect(stateOf(page)).toBe("enabled");

    // Host A (Local) enabled -> switch to Host B (Windows Box, disabled): stops Host A pinned to Host A, Host B stays off!
    await switchTo(page, "Windows Box");
    await tick(3000);
    expect(stateOf(page)).toBe("off");
    expect(label(page)).toBe(ENABLE);
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
    expect(world.controls.map((one) => `${one.request.op}:${one.to}`)).toEqual([
      "desktopSuperviseArm:local",
      "desktopLeaseForceStop:local",
    ]);

    // Now suppose Host B independently has persisted `enabled: true, armed: false` while Local remains `enabled: false`.
    await switchTo(page, "Local");
    expect(stateOf(page)).toBe("stopped");
    world.hosts.win.lease = snap({ hostId: "host-win", bootId: "b-win", enabled: true, armed: false, controllerEpoch: 2, stateRevision: 2 });

    await switchTo(page, "Windows Box");
    await tick();
    expect(stateOf(page)).toBe("enabled");
    expect(label(page)).toBe(DISABLE);
    const winControls = world.controls.filter((one) => one.to === "win");
    expect(winControls).toEqual([
      {
        to: "win",
        request: { op: "desktopSuperviseArm", expected_host_id: "host-win", expected_boot_id: "b-win", ttl_ms: 3000, auto_restore: true },
      },
    ]);
    // And switching back to Local stops Host B pinned to Host B while keeping Local stopped/disabled!
    await switchTo(page, "Local");
    await tick(3000);
    expect(stateOf(page)).toBe("stopped");
    expect(label(page)).toBe(ENABLE);
    expect(world.controls.filter((one) => one.to === "local").map((one) => one.request.op)).toEqual([
      "desktopSuperviseArm",
      "desktopLeaseForceStop",
    ]);
  });
});

describe("the preview's made-up host, asked to control its desktop", () => {
  const PINNED = { expected_host_id: "made-up", expected_boot_id: "made-up" };

  it("refuses an Arm, a Renew and a Stop that name no host and boot, or another's", async () => {
    const link = fixtureLink();
    for (const op of ["desktopSuperviseArm", "desktopSuperviseRenew", "desktopLeaseForceStop"] as const) {
      for (const pin of [{}, { expected_host_id: "made-up" }, { expected_boot_id: "made-up" }, { ...PINNED, expected_host_id: "another" }, { ...PINNED, expected_boot_id: "an-earlier-boot" }]) {
        expect(await link.request({ op, ...pin })).toMatchObject({ kind: "error", code: "scope-mismatch" });
      }
    }
    expect(await link.request({ op: "desktopLeaseStatus" })).toMatchObject({ kind: "desktopLeaseStatus", snapshot: { armed: false, stopLatched: false, state: "idle", controllerEpoch: 0 } });
  });

  it("arms, renews only what is armed, stops with a latch, and says each change as the host does", async () => {
    const link = fixtureLink();
    const events: HostEvent[] = [];
    link.onEvent((event) => events.push(event));
    expect(await link.request({ op: "desktopSuperviseRenew", ...PINNED })).toMatchObject({ kind: "error", code: "lease-failed" });
    expect(await link.request({ op: "desktopSuperviseArm", ...PINNED, ttl_ms: 3000 })).toMatchObject({ kind: "desktopLeaseStatus", snapshot: { armed: true, stopLatched: false, controllerEpoch: 1, stateRevision: 1 } });
    expect(await link.request({ op: "desktopSuperviseRenew", ...PINNED, ttl_ms: 3000 })).toMatchObject({ kind: "desktopLeaseStatus", snapshot: { armed: true, stateRevision: 1 } });
    expect(await link.request({ op: "desktopLeaseForceStop", ...PINNED })).toMatchObject({
      kind: "desktopStopAck",
      received: true,
      completed: true,
      snapshot: { armed: false, stopLatched: true, state: "stoppedLatched", detail: "stopped by person", controllerEpoch: 2 },
    });
    // A Stop is not renewed away: only the person arms again, which clears the latch and its reason.
    expect(await link.request({ op: "desktopSuperviseRenew", ...PINNED })).toMatchObject({ kind: "error", code: "lease-failed" });
    const rearmed = await link.request({ op: "desktopSuperviseArm", ...PINNED });
    expect(rearmed).toMatchObject({ kind: "desktopLeaseStatus", snapshot: { armed: true, stopLatched: false, state: "idle" } });
    expect(rearmed.kind === "desktopLeaseStatus" && "detail" in rearmed.snapshot).toBe(false);
    await tick();
    expect(events.map((event) => (event.event === "desktopLeaseChanged" ? [event.snapshot.armed, event.snapshot.stopLatched] : null))).toEqual([
      [true, false],
      [false, true],
      [true, false],
    ]);
  });

  it("stops nothing of another host's: a Stop while one holds its desktop disarms it, latches nothing, and is not completed", async () => {
    const link = fixtureLink({ desktopLease: { state: "externalBusy", armed: true, holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" } });
    const events: HostEvent[] = [];
    link.onEvent((event) => events.push(event));
    const answer = await link.request({ op: "desktopLeaseForceStop", ...PINNED });
    expect(answer).toMatchObject({
      kind: "desktopStopAck",
      received: true,
      completed: false,
      snapshot: { state: "externalBusy", armed: false, stopLatched: false, holder: OWNER, detail: "held by another host (Build Mac, pid 4411)", controllerEpoch: 1 },
    });
    await tick();
    expect(events).toEqual([{ event: "desktopLeaseChanged", snapshot: answer.kind === "desktopStopAck" ? answer.snapshot : null }]);
    // And the window on it never says it stopped, nor offers a Stop for it.
    expect((await stopDesktop(link, "made-up", "made-up")).stop).toBe("unconfirmed");
    const page = await mount(<App link={link} />);
    expect(stateOf(page)).toBe("externalBusy");
    expect(label(page)).toBe(ENABLE);
    expect(off(theButton(page))).toBe(true);
    expect(button(page, STOP_IT)).toBeUndefined();
    expect(button(page, DISABLE)).toBeUndefined();
  });

  it.each([
    ["computer-use", ENABLE, "off", null, 0],
    ["computer-use-on", DISABLE, "enabled", null, 0],
    ["computer-use-recovering", "Enabled · Waiting for connection", "recovering", null, 0],
    ["computer-use-locked", "Enabled · Screen locked", "recovering", null, 0],
    ["computer-use-active", STOP_IT, "running", "pantry / @w1", 0],
    ["computer-use-external", ENABLE, "externalBusy", null, 1],
    ["computer-use-cleanup-failed", ENABLE, "cleanupFailed", null, 1],
  ])("opens at ?preview=%s on the control as it then is, with a line under the bar only where something is out of the ordinary", async (name, words, state, who, warned) => {
    window.history.replaceState(null, "", `?preview=${name}`);
    let link: Link;
    try {
      link = fixtureLink();
    } finally {
      window.history.replaceState(null, "", window.location.pathname);
    }
    const page = await mount(<App link={link} />);
    expect(label(page)).toBe(words);
    expect(stateOf(page)).toBe(state);
    expect(holder(page)).toBe(who);
    expect(page.querySelectorAll(".computer-use-warning")).toHaveLength(warned);
  });

  it("maintains persisted enabled and honors auto_restore semantics faithfully in fixtureLink", async () => {
    const link = fixtureLink();
    // Starts with enabled: false -> rejects auto_restore: true.
    expect(await link.request({ op: "desktopSuperviseArm", ...PINNED, auto_restore: true })).toMatchObject({
      kind: "error",
      code: "lease-failed",
    });

    // Explicit Enable persists enabled: true and arms.
    expect(await link.request({ op: "desktopSuperviseArm", ...PINNED, ttl_ms: 3000 })).toMatchObject({
      kind: "desktopLeaseStatus",
      snapshot: { enabled: true, armed: true, stopLatched: false },
    });

    // Seeded lapsed supervision (`enabled: true, armed: false`) accepts `auto_restore: true`.
    const lapsed = fixtureLink({ desktopLease: { enabled: true, armed: false } });
    expect(await lapsed.request({ op: "desktopSuperviseArm", ...PINNED, ttl_ms: 3000, auto_restore: true })).toMatchObject({
      kind: "desktopLeaseStatus",
      snapshot: { enabled: true, armed: true, stopLatched: false },
    });

    // ForceStop clears `enabled: false` and sets `stopLatched: true`, after which `auto_restore: true` is rejected.
    expect(await lapsed.request({ op: "desktopLeaseForceStop", ...PINNED })).toMatchObject({
      kind: "desktopStopAck",
      completed: true,
      snapshot: { enabled: false, armed: false, stopLatched: true },
    });
    expect(await lapsed.request({ op: "desktopSuperviseArm", ...PINNED, auto_restore: true })).toMatchObject({
      kind: "error",
      code: "lease-failed",
    });

    // `externalBusy` and `cleanupPending` also reject `auto_restore: true` even if `enabled: true` was seeded.
    for (const blockedSeed of [
      { enabled: true, armed: false, state: "externalBusy" as const },
      { enabled: true, armed: false, state: "cleanupFailed" as const, cleanupPending: true },
    ]) {
      const blockedLink = fixtureLink({ desktopLease: blockedSeed });
      expect(await blockedLink.request({ op: "desktopSuperviseArm", ...PINNED, auto_restore: true })).toMatchObject({
        kind: "error",
        code: "lease-failed",
      });
    }
  });

  it("preserves suppression and warning after Disable transport failure when a late armed broadcast from an in-flight auto-restore arrives", async () => {
    const autoArm = later<HostResponse>();
    let toldState = desktopLeaseTold(null, snap({ enabled: true, armed: false, controllerEpoch: 2, stateRevision: 2 }), 1);
    const { bridge, sent } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        return autoArm.promise;
      }
      if (request.op === "desktopLeaseForceStop") {
        return Promise.reject(new Error("transport reset"));
      }
      return { kind: "desktopLeaseStatus", snapshot: toldState.snapshot };
    });

    const applySnapshot = (next: DesktopLeaseSnapshot) => {
      toldState = desktopLeaseTold(toldState, next, 1);
      return toldState.snapshot;
    };

    const page = await mount(shown({ bridge, snapshot: toldState.snapshot, onSnapshot: applySnapshot }));
    // Auto-restore fired immediately at epoch 2 and is still pending.
    expect(sent).toEqual([{ ...ARM, auto_restore: true }]);

    // User clicks Disable -> transport fails (unconfirmed Stop).
    await press(button(page, "Enabled · Waiting for connection"));
    expect(sent).toEqual([{ ...ARM, auto_restore: true }, STOP]);
    expect(alerts(page)).toEqual(["Disable was not confirmed by Local: transport reset. Computer Use may still be going on there.Dismiss"]);

    // Late armed broadcast at epoch 3 arrives (from the pre-Disable auto-restore succeeding on host).
    const lateArmed = applySnapshot(snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 }));
    await show(shown({ bridge, snapshot: lateArmed, onSnapshot: applySnapshot }));
    autoArm.give({ kind: "desktopLeaseStatus", snapshot: lateArmed });
    await tick();

    // Window focus and 5s passing MUST send ZERO Renew and ZERO auto-restore, AND keep the danger warning visible!
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await tick(5000);
    expect(sent).toEqual([{ ...ARM, auto_restore: true }, STOP]);
    expect(alerts(page)).toEqual(["Disable was not confirmed by Local: transport reset. Computer Use may still be going on there.Dismiss"]);
  });

  it("keeps recovery retries alive (and honors queued wake) when a stale auto-restore success lands after a newer disarmed epoch", async () => {
    // 1. Without queued wake: epoch 2 auto-arm pending -> newer disarmed epoch 4 arrives -> stale
    //    epoch 3 armed response lands (rejected by desktopLeaseTold) -> recovery schedules retry at
    //    RECOVERY_INITIAL_MS (1s) and arms epoch 5!
    const staleArm = later<HostResponse>();
    let armCount = 0;
    const epoch2 = snap({ enabled: true, armed: false, controllerEpoch: 2, stateRevision: 2 });
    const epoch3Armed = snap({ enabled: true, armed: true, controllerEpoch: 3, stateRevision: 3 });
    const epoch4Disarmed = snap({ enabled: true, armed: false, controllerEpoch: 4, stateRevision: 4 });
    const epoch5Armed = snap({ enabled: true, armed: true, controllerEpoch: 5, stateRevision: 5 });

    let told1 = desktopLeaseTold(null, epoch2, 1);
    const { bridge: bridge1, sent: sent1 } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        armCount += 1;
        return armCount === 1 ? staleArm.promise : { kind: "desktopLeaseStatus", snapshot: epoch5Armed };
      }
      return { kind: "desktopLeaseStatus", snapshot: told1.snapshot };
    });

    let push1: (next: DesktopLeaseSnapshot) => void = () => undefined;
    function Harness1() {
      const [held, setHeld] = useState(told1);
      push1 = (next) => {
        setHeld((was) => {
          told1 = desktopLeaseTold(was, next, 1);
          return told1;
        });
      };
      return shown({ bridge: bridge1, snapshot: held.snapshot, onSnapshot: push1 });
    }

    const page1 = await mount(<Harness1 />);
    expect(sent1).toEqual([{ ...ARM, auto_restore: true }]);

    // Newer disarmed epoch 4 arrives BEFORE stale epoch 3 armed response lands!
    await act(async () => push1(epoch4Disarmed));
    await tick();
    staleArm.give({ kind: "desktopLeaseStatus", snapshot: epoch3Armed });
    await tick();
    // Stale epoch 3 was rejected by desktopLeaseTold, so UI is still recovering at epoch 4.
    expect(stateOf(page1)).toBe("recovering");

    // Recovery loop MUST NOT stall: after RECOVERY_INITIAL_MS (1s), it retries and arms epoch 5!
    await tick(1000);
    expect(sent1).toEqual([
      { ...ARM, auto_restore: true },
      { ...ARM, auto_restore: true },
    ]);
    expect(stateOf(page1)).toBe("enabled");
    expect(label(page1)).toBe(DISABLE);

    // 2. With queued wake (`recoveryNeeded: true` on epoch 4 arriving while epoch 3 is in flight):
    //    retries IMMEDIATELY (0ms) as soon as stale epoch 3 response completes!
    const staleArm2 = later<HostResponse>();
    let armCount2 = 0;
    const epoch4Wake = snap({ enabled: true, armed: false, recoveryNeeded: true, controllerEpoch: 4, stateRevision: 4 });
    let told2 = desktopLeaseTold(null, epoch2, 1);
    const { bridge: bridge2, sent: sent2 } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        armCount2 += 1;
        return armCount2 === 1 ? staleArm2.promise : { kind: "desktopLeaseStatus", snapshot: epoch5Armed };
      }
      return { kind: "desktopLeaseStatus", snapshot: told2.snapshot };
    });

    let push2: (next: DesktopLeaseSnapshot) => void = () => undefined;
    function Harness2() {
      const [held, setHeld] = useState(told2);
      push2 = (next) => {
        setHeld((was) => {
          told2 = desktopLeaseTold(was, next, 1);
          return told2;
        });
      };
      return shown({ bridge: bridge2, snapshot: held.snapshot, onSnapshot: push2 });
    }

    const page2 = await mount(<Harness2 />);
    expect(sent2).toEqual([{ ...ARM, auto_restore: true }]);
    await act(async () => push2(epoch4Wake));
    await tick();
    staleArm2.give({ kind: "desktopLeaseStatus", snapshot: epoch3Armed });
    await tick(0);
    expect(sent2).toEqual([
      { ...ARM, auto_restore: true },
      { ...ARM, auto_restore: true },
    ]);
    expect(stateOf(page2)).toBe("enabled");

    // 3. Batched in ONE `act` (no intermediate render between newer disarmed epoch 4 and stale
    //    armed epoch 3 response): `now.current.snapshot` is still epoch 2 when the promise settles,
    //    `desktopLeaseTold` rejects 3, and the fallback retry MUST still recover epoch 5!
    const staleArm3 = later<HostResponse>();
    let armCount3 = 0;
    let told3 = desktopLeaseTold(null, epoch2, 1);
    const { bridge: bridge3, sent: sent3 } = hostThat((request) => {
      if (request.op === "desktopSuperviseArm" && request.auto_restore) {
        armCount3 += 1;
        return armCount3 === 1 ? staleArm3.promise : { kind: "desktopLeaseStatus", snapshot: epoch5Armed };
      }
      return { kind: "desktopLeaseStatus", snapshot: told3.snapshot };
    });

    let push3: (next: DesktopLeaseSnapshot) => void = () => undefined;
    function Harness3() {
      const [held, setHeld] = useState(told3);
      push3 = (next) => {
        setHeld((was) => {
          told3 = desktopLeaseTold(was, next, 1);
          return told3;
        });
      };
      return shown({ bridge: bridge3, snapshot: held.snapshot, onSnapshot: push3 });
    }

    const page3 = await mount(<Harness3 />);
    expect(sent3).toEqual([{ ...ARM, auto_restore: true }]);
    await act(async () => {
      push3(epoch4Disarmed);
      staleArm3.give({ kind: "desktopLeaseStatus", snapshot: epoch3Armed });
    });
    expect(stateOf(page3)).toBe("recovering");
    await tick(1000);
    expect(sent3).toEqual([
      { ...ARM, auto_restore: true },
      { ...ARM, auto_restore: true },
    ]);
    expect(stateOf(page3)).toBe("enabled");
  });
});
