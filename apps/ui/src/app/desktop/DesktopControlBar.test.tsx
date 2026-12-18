// @vitest-environment jsdom
// The host's desktop control under the command bar (BCU-09): which desktop is acted on, said in
// full; the lease's state and who holds it; Arm, the supervision renewed every second while
// armed, and Stop, each pinned to the host and boot it is for and to the shell's connection it was
// pressed on, and none sent before the shell has told that connection; a desktop another host
// holds, which is never this host's to stop; what is shown of a host that dropped away or stopped
// answering; and the Stop a machine is sent before the window leaves it.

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
import { DesktopControlBar, type DesktopControlBarProps } from "./DesktopControlBar";
import {
  departDesktop,
  desktopBarState,
  desktopControlLive,
  desktopLeaseTold,
  desktopReached,
  desktopTargetLabel,
  type PriorTargetWarning,
  showsDesktopControlBar,
  stopDesktop,
} from "./desktopLease";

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

/** Another host on the desktop, as the host tells it: that host's holder, with no time left that is this host's to count. */
const OWNER = holderOf({ hostId: "h9", hostLabel: "Build Mac", projectSlug: "ledger", member: "w3", actionMode: "external", expiresAtMs: 0 });
const EXTERNAL = snap({ controllerEpoch: 2, stateRevision: 2, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" });
const EXTERNAL_NOTE = "This host cannot take the desktop: held by another host (Build Mac, pid 4411). Nothing can be armed or stopped from here until it is free.";
const EXTERNAL_STOP = "the desktop is not this host's to stop — held by another host (Build Mac, pid 4411)";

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

/** Said on a button nothing can be sent from, while a shell is there that has not told its connection. */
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

type BarProps = Partial<DesktopControlBarProps> & { bridge: Bridge };
/** The bar on the local machine, Computer Use set to ConsensFlow, connected to the host the lease is of. */
const bar = (props: BarProps) => (
  <DesktopControlBar hostId={HOST} bootId={BOOT} hostLabel="Local" isRemote={false} connected supported computerUseConsensFlow snapshot={IDLE} onSnapshot={() => undefined} {...props} />
);

/** The bar with its snapshot kept as `App` keeps it: the newest the host answered with. */
function Kept({ first, told, ...props }: BarProps & { first: DesktopLeaseSnapshot; told?: (next: DesktopLeaseSnapshot) => void }) {
  const [snapshot, setSnapshot] = useState(first);
  return bar({
    ...props,
    snapshot,
    onSnapshot: (next) => {
      told?.(next);
      setSnapshot(next);
    },
  });
}

const target = (page: ParentNode) => page.querySelector(".desktop-bar-target")?.textContent ?? null;
const pill = (page: ParentNode) => page.querySelector(".desktop-state")?.textContent ?? null;
const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const alerts = (page: ParentNode) => [...page.querySelectorAll('[role="alert"]')].map((one) => one.textContent ?? "");
const fact = (page: ParentNode, heading: string) =>
  [...page.querySelectorAll(".desktop-bar-facts > div")].find((one) => one.querySelector("dt")?.textContent === heading)?.querySelector("dd")?.textContent ?? null;
const ops = (sent: readonly HostRequest[]) => sent.map((one) => one.op);

describe("the desktop bar's target", () => {
  it("names the local machine as this laptop, and its session where the host tells one", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge }));
    expect(target(page)).toBe("This laptop · Local");
    await show(bar({ bridge, snapshot: snap({ sessionLabel: "Console" }) }));
    expect(target(page)).toBe("This laptop · Local · Console");
    expect(page.querySelector('[aria-label="Desktop control"]')).not.toBeNull();
  });

  it("names a remote machine as a desktop, by host and session", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: snap({ sessionLabel: "RDP-Tcp#3" }) }));
    expect(target(page)).toBe("Desktop · Windows Box · RDP-Tcp#3");
    await show(bar({ bridge, isRemote: true, hostLabel: "Windows Box" }));
    expect(target(page)).toBe("Desktop · Windows Box");
  });

  it("is said in full by the one function every place uses", () => {
    expect(desktopTargetLabel(false, "Local")).toBe("This laptop · Local");
    expect(desktopTargetLabel(true, "Build Mac", "Aqua")).toBe("Desktop · Build Mac · Aqua");
    expect(desktopTargetLabel(true, "Build Mac", "")).toBe("Desktop · Build Mac");
  });
});

describe("when the desktop bar shows", () => {
  const shows = (of: Partial<Parameters<typeof showsDesktopControlBar>[0]>) =>
    showsDesktopControlBar({ supported: true, computerUseConsensFlow: false, snapshot: IDLE, priorTargets: [], ...of });
  const LEFT: PriorTargetWarning = { id: 1, target: "Desktop · Windows Box", result: { stop: "confirmed" } };

  it("draws nothing while Computer Use is Native and nothing of the lease is under way", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, computerUseConsensFlow: false }));
    expect(page.innerHTML).toBe("");
    await show(bar({ bridge, computerUseConsensFlow: false, snapshot: null }));
    expect(page.innerHTML).toBe("");
  });

  it("is there to arm from once Computer Use is ConsensFlow, even with nothing under way", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge }));
    expect(pill(page)).toBe("Unarmed");
    expect(page.textContent).toContain("Agents cannot control this desktop until you arm it.");
    expect(button(page, "Arm desktop")).toBeTruthy();
    expect(button(page, "Stop desktop")).toBeUndefined();
  });

  it("is there on Native too for as long as anything of the lease is under way or left over", () => {
    expect(shows({})).toBe(false);
    expect(shows({ snapshot: null })).toBe(false);
    expect(shows({ computerUseConsensFlow: true, snapshot: null })).toBe(true);
    for (const active of [
      snap({ armed: true }),
      snap({ holder: holderOf() }),
      snap({ queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", queuedAtMs: 1 }] }),
      snap({ stopLatched: true }),
      snap({ cleanupPending: true }),
      snap({ state: "held" }),
      snap({ state: "externalBusy" }),
      snap({ state: "stoppedLatched" }),
    ]) {
      expect(shows({ snapshot: active })).toBe(true);
    }
  });

  it("never shows this host's own line where the host does not know Computer Use", async () => {
    expect(shows({ supported: false, computerUseConsensFlow: true, snapshot: ARMED })).toBe(false);
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, supported: false, snapshot: ARMED }));
    expect(page.innerHTML).toBe("");
  });

  it("shows a warning of a machine left whatever the machine now selected can do", async () => {
    expect(shows({ supported: false, priorTargets: [LEFT] })).toBe(true);
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, supported: false, computerUseConsensFlow: false, connected: false, snapshot: null, priorTargets: [LEFT] }));
    expect(alerts(page)).toHaveLength(1);
    expect(alerts(page)[0]).toContain("You left Desktop · Windows Box.");
    // Nothing of the machine now selected: it has no line, no state, no button but Dismiss.
    expect(target(page)).toBeNull();
    expect(pill(page)).toBeNull();
    expect([...page.querySelectorAll("button")].map((one) => one.textContent)).toEqual(["Dismiss"]);
  });
});

describe("the desktop bar's state", () => {
  it.each([
    ["Unarmed", snap()],
    ["Armed", ARMED],
    ["Held", snap({ armed: true, state: "held", holder: holderOf() })],
    ["Running", snap({ armed: true, state: "running", holder: holderOf() })],
    ["Stopping…", snap({ state: "stopping", holder: holderOf() })],
    ["Stopped", STOPPED],
    ["Cleanup failed", snap({ state: "cleanupFailed", cleanupPending: true })],
    ["Cleanup failed", snap({ state: "stopping", cleanupPending: true })],
    ["Busy on another host", snap({ state: "externalBusy" })],
  ])("says %s, by word and by its own mark", async (word, snapshot) => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot }));
    expect(pill(page)).toBe(word);
    // Announced when it changes, and told from the others by shape, not by colour alone.
    expect(page.querySelector('[role="status"]')?.textContent).toBe(word);
    expect(page.querySelectorAll(".desktop-state svg path").length).toBeGreaterThan(0);
  });

  it("draws each state's mark differently from every other's", () => {
    const states = ["checking", "disconnected", "unconfirmed", "cleanupFailed", "externalBusy", "running", "held", "stopped", "armed", "unarmed"] as const;
    const marks = new Set<string>();
    for (const state of states) {
      const page = document.createElement("div");
      const at = createRoot(page);
      const lease = {
        checking: null,
        disconnected: IDLE,
        unconfirmed: ARMED,
        cleanupFailed: snap({ cleanupPending: true }),
        externalBusy: snap({ state: "externalBusy" }),
        running: snap({ state: "running" }),
        held: snap({ state: "held" }),
        stopped: STOPPED,
        armed: ARMED,
        unarmed: IDLE,
      }[state];
      act(() => at.render(bar({ bridge: hostThat().bridge, snapshot: lease, connected: state !== "disconnected" && state !== "unconfirmed" })));
      expect(page.querySelector(".desktop-state")?.getAttribute("data-state")).toBe(state);
      marks.add([...page.querySelectorAll(".desktop-state svg path")].map((one) => one.getAttribute("d")).join(" "));
      act(() => at.unmount());
    }
    expect(marks.size).toBe(states.length);
  });

  it("says that control is blocked until reconciled where cleanup failed, and offers no arming", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: snap({ state: "cleanupFailed", cleanupPending: true, stopLatched: true }) }));
    expect(alerts(page)).toEqual(["Cleanup failed — desktop control blocked until reconciled on Local."]);
    expect(page.querySelector(".desktop-bar-line")?.getAttribute("data-tone")).toBe("danger");
    expect(button(page, "Arm desktop")).toBeUndefined();
    expect(button(page, "Re-arm desktop")).toBeUndefined();
  });

  it("says who holds the desktop where another host does, in that host's words, and never as this host's holder", async () => {
    const { bridge, sent } = hostThat();
    const page = await mount(bar({ bridge, snapshot: EXTERNAL }));
    expect(pill(page)).toBe("Busy on another host");
    expect(alerts(page)).toEqual([EXTERNAL_NOTE]);
    expect(page.querySelector(".desktop-bar-line")?.getAttribute("data-tone")).toBe("warn");
    // The holder the host names is the other host's: its owner, with no task, mode or time left of this host's.
    expect(page.querySelector(".desktop-bar-facts")?.getAttribute("aria-label")).toBe("Owner on another host");
    expect(fact(page, "Owner")).toBe("Build Mac · ledger / @w3");
    expect(fact(page, "Holder")).toBeNull();
    expect(fact(page, "Mode")).toBeNull();
    expect(fact(page, "Expires in")).toBeNull();
    // Nothing to arm while it is someone else's, and nothing here could stop it.
    expect(button(page, "Arm desktop")).toBeUndefined();
    expect(button(page, "Stop desktop")).toBeUndefined();
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("says that the owner is unknown where the host could not tell who the other host is", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: snap({ state: "externalBusy" }) }));
    expect(pill(page)).toBe("Busy on another host");
    expect(alerts(page)).toEqual(["This host cannot take the desktop: another ConsensFlow host holds it, owner unknown. Nothing can be armed or stopped from here until it is free."]);
    expect(page.querySelector(".desktop-bar-facts")).toBeNull();
    expect(button(page, "Stop desktop")).toBeUndefined();
    // In the host's own words where it has some: that it read no owner, or could not look.
    for (const detail of ["held by another host (owner metadata unreadable)", "physical desktop session lock unavailable: permission denied"]) {
      await show(bar({ bridge, snapshot: snap({ state: "externalBusy", detail }) }));
      expect(alerts(page)).toEqual([`This host cannot take the desktop: ${detail}. Nothing can be armed or stopped from here until it is free.`]);
      expect(button(page, "Stop desktop")).toBeUndefined();
      expect(button(page, "Arm desktop")).toBeUndefined();
    }
  });

  it("offers arming again, and says no more of another host, once the host tells the desktop is free", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: EXTERNAL }));
    expect(button(page, "Arm desktop")).toBeUndefined();
    // The other host let go: a new revision of the same lease.
    await show(bar({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 3 }) }));
    expect(pill(page)).toBe("Unarmed");
    expect(alerts(page)).toEqual([]);
    expect(page.querySelector(".desktop-bar-facts")).toBeNull();
    expect(button(page, "Arm desktop")?.disabled).toBe(false);
    expect(button(page, "Stop desktop")).toBeUndefined();
  });

  it("says why the host disarmed, in the host's words", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: snap({ detail: "supervision renewal deadline expired" }) }));
    expect(pill(page)).toBe("Unarmed");
    expect(page.querySelector(".desktop-bar-detail")?.textContent).toBe(" (supervision renewal deadline expired)");
  });

  it("says the host's reason where it adds something, and not while an agent has the desktop", async () => {
    const { bridge } = hostThat();
    // As the host writes it while an action runs: the line says the same already.
    const page = await mount(bar({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf({ actionMode: "semantic" }), detail: "running semantic" }) }));
    expect(fact(page, "Mode")).toBe("semantic");
    expect(page.querySelector(".desktop-bar-detail")).toBeNull();
    await show(bar({ bridge, snapshot: snap({ armed: true, state: "held", holder: holderOf(), detail: "running semantic" }) }));
    expect(page.querySelector(".desktop-bar-detail")).toBeNull();
    // Why it is stopping, and why its cleanup failed, are the host's to say.
    await show(bar({ bridge, snapshot: snap({ state: "stopping", holder: holderOf(), detail: "stopping desktop action: supervision renewal deadline expired" }) }));
    expect(page.querySelector(".desktop-bar-detail")?.textContent).toBe(" (stopping desktop action: supervision renewal deadline expired)");
    await show(bar({ bridge, snapshot: snap({ state: "cleanupFailed", cleanupPending: true, detail: "input was not released" }) }));
    expect(page.querySelector(".desktop-bar-detail")?.textContent).toBe(" (input was not released)");
  });

  it("is one function of the lease, the connection, and whether the lease was told on it", () => {
    expect(desktopBarState(null, true, true)).toBe("checking");
    expect(desktopBarState(ARMED, true, false)).toBe("checking");
    expect(desktopBarState(null, false, false)).toBe("disconnected");
    expect(desktopBarState(IDLE, false, true)).toBe("disconnected");
    expect(desktopBarState(ARMED, false, true)).toBe("unconfirmed");
    expect(desktopBarState(snap({ state: "running", cleanupPending: true }), true, true)).toBe("cleanupFailed");
    expect(desktopBarState(snap({ state: "idle", stopLatched: true }), true, true)).toBe("stopped");
    expect(desktopBarState(ARMED, true, true)).toBe("armed");
  });
});

describe("the desktop bar's holder", () => {
  it("says the project, the member, the task, the action mode and how many wait behind", async () => {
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
    const page = await mount(bar({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: held }));
    expect(target(page)).toBe("Desktop · Windows Box · Console");
    expect(fact(page, "Holder")).toBe("pantry / @w1");
    expect(fact(page, "Task")).toBe("T-4");
    expect(fact(page, "Mode")).toBe("semantic");
    expect(fact(page, "Expires in")).toBe("42s");
    const queue = page.querySelector(".desktop-bar-queue");
    expect(queue?.textContent).toBe("+2 queued");
    expect(queue?.getAttribute("title")).toBe("ledger / @w2 (T-9)\npantry / @w3");
  });

  it("leaves out a task and a mode the holder has none of, and a queue that is empty", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf() }) }));
    expect(fact(page, "Holder")).toBe("pantry / @w1");
    expect(fact(page, "Task")).toBeNull();
    expect(fact(page, "Mode")).toBeNull();
    expect(page.querySelector(".desktop-bar-queue")).toBeNull();
  });

  it("counts the lease down a second at a time, in minutes past sixty seconds, and never under zero", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: snap({ armed: true, state: "running", holder: holderOf({ expiresAtMs: Date.now() + 125_000 }) }) }));
    expect(fact(page, "Expires in")).toBe("2m 05s");
    await tick(1000);
    expect(fact(page, "Expires in")).toBe("2m 04s");
    await tick(64_000);
    expect(fact(page, "Expires in")).toBe("1m 00s");
    await tick(1000);
    expect(fact(page, "Expires in")).toBe("59s");
    // The host's clock is not this window's: a lease it still tells of is never shown as past.
    await tick(120_000);
    expect(fact(page, "Expires in")).toBe("0s");
    // Counted in place, and not read out each second.
    expect(page.querySelector(".desktop-bar-expiry")?.closest("[aria-live]")?.getAttribute("aria-live")).toBe("off");
    expect(page.querySelector('[role="status"] .desktop-bar-expiry')).toBeNull();
  });
});

describe("arming the desktop", () => {
  it("sends one Arm pinned to the host and boot, with a three second supervision, and takes the host's answer", async () => {
    const told: DesktopLeaseSnapshot[] = [];
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} told={(next) => told.push(next)} />);
    await press(button(page, "Arm desktop"));
    expect(sent).toEqual([ARM]);
    expect(told).toEqual([snap({ armed: true, controllerEpoch: 2, stateRevision: 2 })]);
    expect(pill(page)).toBe("Armed");
    expect(page.textContent).toContain("Agents may take control while this stays armed.");
    expect(button(page, "Arm desktop")).toBeUndefined();
    expect(button(page, "Stop desktop")).toBeTruthy();
  });

  it("is offered as Re-arm after a Stop, and sends the same pinned Arm", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: snap({ armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    const page = await mount(<Kept bridge={bridge} first={STOPPED} />);
    expect(pill(page)).toBe("Stopped");
    expect(page.textContent).toContain("Nothing controls this desktop until you re-arm it.");
    expect(button(page, "Arm desktop")).toBeUndefined();
    await press(button(page, "Re-arm desktop"));
    expect(sent).toEqual([ARM]);
    expect(pill(page)).toBe("Armed");
  });

  it.each([
    ["the host is not reached", { connected: false }],
    ["the host did not say which host it is", { hostId: undefined }],
    ["the host did not say which boot it is", { bootId: undefined }],
    ["the shell has not told which connection the window is on", { requireConnectionGen: true }],
    ["the lease was told before the connection dropped", { confirmed: false }],
  ])("sends nothing while %s", async (_why, props) => {
    const { bridge, sent } = hostThat();
    const page = await mount(bar({ bridge, ...props }));
    const arm = button(page, "Arm desktop");
    expect(arm?.disabled).toBe(true);
    await press(arm);
    expect(sent).toEqual([]);
  });

  it.each([
    ["armed already", ARMED],
    ["cleanup is pending", snap({ cleanupPending: true })],
    ["it is stopping", snap({ state: "stopping" })],
    ["another host holds the desktop", snap({ state: "externalBusy" })],
  ])("is not offered while %s", async (_why, snapshot) => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot }));
    expect(button(page, "Arm desktop")).toBeUndefined();
    expect(button(page, "Re-arm desktop")).toBeUndefined();
  });

  it("says why the host refused, and shows nothing as armed", async () => {
    const onSnapshot = vi.fn();
    const { bridge } = hostThat(() => ({ kind: "error", code: "lease-failed", message: "desktop cleanup is still pending; control is blocked until reconciled" }));
    const page = await mount(bar({ bridge, onSnapshot }));
    await press(button(page, "Arm desktop"));
    expect(alerts(page)).toEqual(["Not armed: desktop cleanup is still pending; control is blocked until reconciled"]);
    expect(pill(page)).toBe("Unarmed");
    expect(onSnapshot).not.toHaveBeenCalled();
    // Said of the lease as it was: a newer one takes it away.
    await show(bar({ bridge, onSnapshot, snapshot: snap({ stateRevision: 2 }) }));
    expect(alerts(page)).toEqual([]);
  });

  it("drops an answer that comes after the window has gone to another host", async () => {
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge } = hostThat(() => answer.promise);
    const page = await mount(bar({ bridge, onSnapshot }));
    await press(button(page, "Arm desktop"));
    await show(bar({ bridge, onSnapshot, hostId: "h2", bootId: "b2", hostLabel: "Windows Box", isRemote: true, snapshot: snap({ hostId: "h2", bootId: "b2" }) }));
    answer.give({ kind: "desktopLeaseStatus", snapshot: ARMED });
    await tick();
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(pill(page)).toBe("Unarmed");
    expect(target(page)).toBe("Desktop · Windows Box");
  });
});

describe("renewing supervision while armed", () => {
  const renews = (sent: readonly HostRequest[]) => sent.filter((one) => one.op === "desktopSuperviseRenew");
  const renewed = (): HostResponse => ({ kind: "desktopLeaseStatus", snapshot: ARMED });

  it("sends one pinned Renew every second, each for three seconds more, and none before the first second", async () => {
    const onSnapshot = vi.fn();
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED, onSnapshot }));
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
    await press(button(page, "Arm desktop"));
    await tick(2000);
    expect(ops(sent)).toEqual(["desktopSuperviseArm", "desktopSuperviseRenew", "desktopSuperviseRenew"]);
  });

  it("keeps its beat while the host's events change the lease many times a second", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED }));
    for (let revision = 2; revision <= 4; revision += 1) {
      await tick(300);
      // Held, running, held again: each a new snapshot, under the same arming.
      await show(bar({ bridge, snapshot: snap({ armed: true, stateRevision: revision, state: revision % 2 === 0 ? "running" : "held", holder: holderOf() }) }));
    }
    expect(sent).toEqual([]);
    await tick(100);
    expect(sent).toEqual([RENEW]);
    await tick(1000);
    expect(sent).toEqual([RENEW, RENEW]);
  });

  it.each([
    ["the connection drops", { connected: false }],
    ["the host disarms", { snapshot: IDLE }],
    ["a Stop latches", { snapshot: STOPPED }],
    ["the window is on another host", { hostId: "h2" }],
    ["the host has restarted", { bootId: "b2" }],
    ["the lease is from before a dropped connection", { confirmed: false }],
    ["the window is leaving the machine", { leaving: true }],
  ])("stops at once when %s", async (_why, change) => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(bar({ bridge, snapshot: ARMED, ...change }));
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("renews no more where the window did not leave the machine after all: a Stop was sent for that arming, and only arming anew is renewed", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(bar({ bridge, snapshot: ARMED, leaving: true }));
    await tick(5000);
    // Still on the machine, and the lease still armed as far as the host has said.
    await show(bar({ bridge, snapshot: ARMED }));
    await tick(5000);
    expect(sent).toEqual([RENEW]);
    // Armed anew by the person: a new controller epoch.
    await show(bar({ bridge, snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
    await tick(1000);
    expect(sent).toEqual([RENEW, RENEW]);
  });

  it("sends none while its own Stop is not answered, and none after it where the host refused the Stop: only arming anew is renewed", async () => {
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? answer.promise : renewed()));
    const page = await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await press(button(page, "Stop desktop"));
    // However long the Stop takes: a Renew after it would keep armed what it is to end.
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
    // Refused: the host holds the lease as it did, armed, and says so.
    answer.give({ kind: "error", code: "lease-failed", message: "the desktop is busy" });
    await tick();
    expect(alerts(page)).toEqual(["Stop was not confirmed by Local: the desktop is busy. Desktop control may still be going on there."]);
    expect(pill(page)).toBe("Armed");
    // Never renewed again for that arming, however long the host says it is armed: it disarms by itself.
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
    // The host disarmed, which arms nothing and renews nothing.
    await show(bar({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 2, detail: "supervision renewal deadline expired" }) }));
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
    // Armed anew by the person, under a new controller epoch: renewed again.
    await show(bar({ bridge, snapshot: snap({ armed: true, controllerEpoch: 3, stateRevision: 3 }) }));
    await tick(1000);
    expect(sent).toEqual([RENEW, STOP, RENEW]);
  });

  it.each([
    ["never reached the host", () => Promise.reject(new Error("the connection was lost"))],
    ["was refused by the shell, which sent nothing", () => Promise.reject(new Error("desktop control was meant for host 'h1' (boot 'b1'); it was not sent"))],
    ["was answered with something else", (): HostResponse => ({ kind: "ok" })],
  ])("renews no more for an arming whose Stop %s", async (_why, stopped) => {
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? stopped() : renewed()));
    const page = await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    await press(button(page, "Stop desktop"));
    expect(pill(page)).toBe("Armed");
    await tick(5000);
    expect(sent).toEqual([RENEW, STOP]);
  });

  it("renews nothing while another host holds the desktop: an arming made here lapses at the host, and is offered again once the desktop is free", async () => {
    const { bridge, sent } = hostThat(renewed);
    const page = await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    // Armed here first; then the other host took the desktop. No Stop here could end what a Renew would keep armed.
    await show(bar({ bridge, snapshot: snap({ ...EXTERNAL, controllerEpoch: 1, armed: true }) }));
    expect(pill(page)).toBe("Busy on another host");
    expect(button(page, "Stop desktop")).toBeUndefined();
    await tick(5000);
    expect(sent).toEqual([RENEW]);
    // The host disarmed when it heard no more, and the other host let go.
    await show(bar({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 4, detail: "supervision renewal deadline expired" }) }));
    expect(pill(page)).toBe("Unarmed");
    expect(button(page, "Arm desktop")?.disabled).toBe(false);
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("stops when the bar is taken away", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED }));
    await tick(1000);
    act(() => root?.unmount());
    root = null;
    await tick(5000);
    expect(sent).toEqual([RENEW]);
  });

  it("renews nothing for a lease that is another host's, or another boot's", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: snap({ armed: true, hostId: "h2" }) }));
    await tick(3000);
    await show(bar({ bridge, snapshot: snap({ armed: true, bootId: "b0" }) }));
    await tick(3000);
    expect(sent).toEqual([]);
  });

  it("renews nothing it cannot pin", async () => {
    const { bridge, sent } = hostThat(renewed);
    await mount(bar({ bridge, snapshot: ARMED, hostId: undefined }));
    await tick(3000);
    await show(bar({ bridge, snapshot: ARMED, bootId: undefined }));
    await tick(3000);
    await show(bar({ bridge, snapshot: ARMED, requireConnectionGen: true }));
    await tick(3000);
    expect(sent).toEqual([]);
  });

  it("drops a Renew's answer that lands after the window has gone to another host", async () => {
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge, sent } = hostThat(() => answer.promise);
    await mount(bar({ bridge, snapshot: ARMED, onSnapshot }));
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    await show(bar({ bridge, onSnapshot, hostId: "h2", bootId: "b2", snapshot: snap({ hostId: "h2", bootId: "b2" }) }));
    answer.give(renewed());
    await tick(3000);
    expect(onSnapshot).not.toHaveBeenCalled();
    // And nothing is sent to the host now selected on the old one's word.
    expect(sent).toEqual([RENEW]);
  });

  it("asks a host that refused once no more for that arming, and says nothing of it", async () => {
    const onSaid = vi.fn();
    const { bridge, sent } = hostThat(() => REFUSED);
    const page = await mount(bar({ bridge, snapshot: ARMED, onSaid }));
    for (let second = 0; second < 5; second += 1) {
      await tick(1000);
    }
    expect(sent).toEqual([RENEW]);
    // The host says in its events what the lease came to: no note per refusal.
    expect(alerts(page)).toEqual([]);
    expect(onSaid).not.toHaveBeenCalled();
    // Armed anew (a new controller epoch): renewed again.
    await show(bar({ bridge, onSaid, snapshot: snap({ armed: true, controllerEpoch: 2, stateRevision: 2 }) }));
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
    const page = await mount(bar({ bridge, snapshot: ARMED }));
    await tick(2000);
    expect(sent).toEqual([RENEW, RENEW]);
    expect(alerts(page)).toEqual([]);
  });
});

describe("stopping the desktop", () => {
  it.each([
    ["armed", ARMED],
    ["held", snap({ state: "held", holder: holderOf() })],
    ["running", snap({ state: "running" })],
    ["stopping", snap({ state: "stopping" })],
    ["queued for", snap({ queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", queuedAtMs: 1 }] })],
  ])("is offered while the desktop is %s", async (_state, snapshot) => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot }));
    expect(button(page, "Stop desktop")?.disabled).toBe(false);
  });

  it("is not offered while nothing could control the desktop", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: IDLE }));
    expect(button(page, "Stop desktop")).toBeUndefined();
    await show(bar({ bridge, snapshot: STOPPED }));
    expect(button(page, "Stop desktop")).toBeUndefined();
  });

  it("is never offered for a desktop another host holds, whatever else the lease says", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: EXTERNAL }));
    for (const external of [
      EXTERNAL,
      snap({ state: "externalBusy" }),
      snap({ ...EXTERNAL, armed: true }),
      snap({ ...EXTERNAL, queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", queuedAtMs: 1 }] }),
    ]) {
      expect(desktopControlLive(external)).toBe(false);
      await show(bar({ bridge, snapshot: external }));
      expect(button(page, "Stop desktop")).toBeUndefined();
      expect(button(page, "Stopping…")).toBeUndefined();
    }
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
    // Pressed while the lease was still told as armed here: the other host took the desktop meanwhile.
    const page = await mount(<Kept bridge={bridge} first={ARMED} onSaid={onSaid} />);
    await press(button(page, "Stop desktop"));
    expect(onSaid).not.toHaveBeenCalled();
    // Shown as the other host's, as the host answered it: not stopped, not blocked by a cleanup, and not this host's to stop.
    expect(pill(page)).toBe("Busy on another host");
    expect(alerts(page)).toEqual([
      `Stop was not confirmed by Local: ${EXTERNAL_STOP}. Desktop control may still be going on there.`,
      EXTERNAL_NOTE,
    ]);
    expect(button(page, "Stop desktop")).toBeUndefined();
    expect(button(page, "Arm desktop")).toBeUndefined();
    expect(button(page, "Re-arm desktop")).toBeUndefined();
    await tick(5000);
    expect(sent).toEqual([STOP, STOP]);
  });

  it("sends one Stop pinned to the host and boot, says Stopping at once, then Stopped", async () => {
    const answer = later<HostResponse>();
    const onSaid = vi.fn();
    const { bridge, sent } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? answer.promise : { kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(<Kept bridge={bridge} first={snap({ armed: true, state: "running", holder: holderOf() })} onSaid={onSaid} />);
    await press(button(page, "Stop desktop"));
    expect(sent).toEqual([STOP]);
    // Before the host has answered.
    expect(pill(page)).toBe("Stopping…");
    const stopping = button(page, "Stopping…");
    expect(stopping?.disabled).toBe(true);
    expect(onSaid).not.toHaveBeenCalled();

    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });
    await tick();
    expect(pill(page)).toBe("Stopped");
    expect(onSaid).toHaveBeenCalledWith("Desktop control stopped on Local.");
    expect(alerts(page)).toEqual([]);
    expect(button(page, "Stop desktop")).toBeUndefined();
    expect(button(page, "Re-arm desktop")?.disabled).toBe(false);
    // Stopped is not renewed.
    await tick(5000);
    expect(sent).toEqual([STOP]);
  });

  it("says cleanup failed, and blocks arming, where the host received the Stop and did not complete it", async () => {
    const onSaid = vi.fn();
    const unfinished = snap({ controllerEpoch: 2, stateRevision: 2, state: "stoppedLatched", stopLatched: true });
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: unfinished }));
    const page = await mount(<Kept bridge={bridge} first={ARMED} onSaid={onSaid} />);
    await press(button(page, "Stop desktop"));
    expect(alerts(page)).toEqual(["Cleanup failed — desktop control blocked until reconciled on Local."]);
    expect(page.querySelector('[role="alert"]')?.getAttribute("data-tone")).toBe("danger");
    // Never said to be stopped, and not to be armed again until the host says it is reconciled.
    expect(onSaid).not.toHaveBeenCalled();
    expect(button(page, "Re-arm desktop")?.disabled).toBe(true);
  });

  it("says cleanup failed, once, where the host's answer says cleanup is pending", async () => {
    const onSaid = vi.fn();
    const pending = snap({ controllerEpoch: 2, stateRevision: 2, state: "cleanupFailed", stopLatched: true, cleanupPending: true });
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: true, snapshot: pending }));
    const page = await mount(<Kept bridge={bridge} first={snap({ armed: true, state: "running", holder: holderOf() })} onSaid={onSaid} />);
    await press(button(page, "Stop desktop"));
    expect(pill(page)).toBe("Cleanup failed");
    expect(alerts(page)).toEqual(["Cleanup failed — desktop control blocked until reconciled on Local."]);
    expect(onSaid).not.toHaveBeenCalled();
    expect(button(page, "Re-arm desktop")).toBeUndefined();
    expect(button(page, "Arm desktop")).toBeUndefined();
  });

  it.each([
    ["the request never reached the host", () => Promise.reject(new Error("the connection was lost")), "the connection was lost"],
    ["the host refused it", (): HostResponse => ({ kind: "error", code: "scope-mismatch", message: "desktop host identity mismatch: expected boot_id b1, active boot is b9" }), "desktop host identity mismatch: expected boot_id b1, active boot is b9"],
  ])("never says stopped where %s", async (_why, answers, words) => {
    const onSaid = vi.fn();
    const onSnapshot = vi.fn();
    const { bridge } = hostThat(answers);
    const page = await mount(bar({ bridge, snapshot: ARMED, onSaid, onSnapshot }));
    await press(button(page, "Stop desktop"));
    expect(alerts(page)).toEqual([`Stop was not confirmed by Local: ${words}. Desktop control may still be going on there.`]);
    expect(page.querySelector('[role="alert"]')?.getAttribute("data-tone")).toBe("danger");
    expect(onSaid).not.toHaveBeenCalled();
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(pill(page)).toBe("Armed");
    // Still there to press again.
    expect(button(page, "Stop desktop")?.disabled).toBe(false);
  });

  it.each([
    ["the host is not reached", { connected: false }],
    ["the host did not say which host it is", { hostId: undefined }],
    ["the shell has not told which connection the window is on", { requireConnectionGen: true }],
  ])("sends no Stop that could not reach or be pinned: %s", async (_why, props) => {
    const { bridge, sent } = hostThat();
    const page = await mount(bar({ bridge, snapshot: ARMED, ...props }));
    const stop = button(page, "Stop desktop");
    expect(stop?.disabled).toBe(true);
    await press(stop);
    expect(sent.filter((one) => one.op === "desktopLeaseForceStop")).toEqual([]);
  });

  it("drops a Stop's answer that lands after the window has gone to another host", async () => {
    const onSaid = vi.fn();
    const onSnapshot = vi.fn();
    const answer = later<HostResponse>();
    const { bridge } = hostThat((request) => (request.op === "desktopLeaseForceStop" ? answer.promise : REFUSED));
    const page = await mount(bar({ bridge, snapshot: ARMED, onSaid, onSnapshot }));
    await press(button(page, "Stop desktop"));
    const there = { hostId: "h2", bootId: "b2", hostLabel: "Windows Box", isRemote: true, snapshot: snap({ hostId: "h2", bootId: "b2", armed: true }) };
    await show(bar({ bridge, onSaid, onSnapshot, ...there }));
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: STOPPED });
    await tick();
    // The other host's lease is not said to be stopped by this one's answer.
    expect(onSnapshot).not.toHaveBeenCalled();
    expect(onSaid).not.toHaveBeenCalled();
    expect(pill(page)).toBe("Armed");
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
    await press(button(page, "Arm desktop"));
    await tick(1000);
    await press(button(page, "Stop desktop"));
    expect(sent).toEqual([ARM, RENEW, STOP]);
    expect(pins).toEqual([7, 7, 7]);
  });

  it("is not waited for where there is no shell to tell one: each control goes out, and names none", async () => {
    const { bridge, sent, pins } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(<Kept bridge={bridge} first={IDLE} />);
    await press(button(page, "Arm desktop"));
    await tick(1000);
    expect(sent).toEqual([ARM, RENEW]);
    expect(pins).toEqual([undefined, undefined]);
  });

  it("holds back every control while a shell is there that has not told it, says why on each button, and lets them go the moment it has", async () => {
    const { bridge, sent, pins } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(bar({ bridge, requireConnectionGen: true }));
    expect(button(page, "Arm desktop")?.disabled).toBe(true);
    expect(button(page, "Arm desktop")?.title).toBe(`${NOT_TOLD}, so it cannot be armed from here.`);
    await show(bar({ bridge, snapshot: ARMED, requireConnectionGen: true }));
    expect(button(page, "Stop desktop")?.disabled).toBe(true);
    expect(button(page, "Stop desktop")?.title).toBe(`${NOT_TOLD}, so it cannot be stopped from here.`);
    await tick(3000);
    expect(sent).toEqual([]);

    await show(bar({ bridge, snapshot: ARMED, requireConnectionGen: true, connectionGen: 7 }));
    expect(button(page, "Stop desktop")?.disabled).toBe(false);
    expect(button(page, "Stop desktop")?.title).toBe("");
    await tick(1000);
    expect(sent).toEqual([RENEW]);
    expect(pins).toEqual([7]);
  });

  it("is said apart from a host that did not say which host and boot it is", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, bootId: undefined, connectionGen: 7, requireConnectionGen: true }));
    expect(button(page, "Arm desktop")?.title).toBe("This host did not say which host and boot it is, so it cannot be armed from here.");
  });
});

describe("a host that dropped away", () => {
  it("is shown as disconnected and unconfirmed while control was live, with nothing renewed and nothing to press", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const running = snap({ armed: true, state: "running", holder: holderOf({ taskId: "T-4" }) });
    const page = await mount(bar({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: running }));
    expect(pill(page)).toBe("Running");
    await show(bar({ bridge, isRemote: true, hostLabel: "Windows Box", snapshot: running, connected: false }));
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    expect(alerts(page)).toEqual([
      "Connection to Windows Box was lost while desktop control was live. Its state is unconfirmed until Windows Box is reached again; nothing is armed again by itself.",
    ]);
    // Who held it is the last that was known, and no time is counted down on its word.
    expect(fact(page, "Last known")).toBe("pantry / @w1");
    expect(fact(page, "Holder")).toBeNull();
    expect(fact(page, "Expires in")).toBeNull();
    expect(button(page, "Stop desktop")?.disabled).toBe(true);
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("is not shown as armed again on reconnecting: it is checked, and only a fresh status says what it is", async () => {
    const { bridge, sent } = hostThat(() => ({ kind: "desktopLeaseStatus", snapshot: ARMED }));
    const page = await mount(bar({ bridge, snapshot: ARMED, connected: false }));
    // Reached again, and not yet told anything on the new connection.
    await show(bar({ bridge, snapshot: ARMED, confirmed: false }));
    expect(pill(page)).toBe("Checking…");
    await tick(5000);
    expect(sent).toEqual([]);
    // The host disarmed when the connection closed: it stays so until the person arms it.
    await show(bar({ bridge, snapshot: snap({ controllerEpoch: 2, stateRevision: 2, detail: "supervising connection closed" }) }));
    expect(pill(page)).toBe("Unarmed");
    expect(button(page, "Arm desktop")?.disabled).toBe(false);
    await tick(5000);
    expect(sent).toEqual([]);
  });

  it("is shown plainly as disconnected where nothing was under way", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, connected: false }));
    expect(pill(page)).toBe("Disconnected");
    expect(alerts(page)).toEqual([]);
    expect(button(page, "Arm desktop")?.disabled).toBe(true);
  });

  it("is being checked before the host has told its lease", async () => {
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, snapshot: null }));
    expect(target(page)).toBe("This laptop · Local");
    expect(pill(page)).toBe("Checking…");
    expect(page.querySelectorAll("button")).toHaveLength(0);
  });
});

describe("a machine left with desktop control live on it", () => {
  const CONFIRMED: PriorTargetWarning = { id: 1, target: "Desktop · Windows Box · Console", result: { stop: "confirmed" } };
  const UNCONFIRMED: PriorTargetWarning = { id: 2, target: "Desktop · Build Mac", result: { stop: "unconfirmed", why: "the host had not answered after 2 s" } };
  const BLOCKED: PriorTargetWarning = { id: 3, target: "This laptop · Local", result: { stop: "cleanupFailed" } };

  it("is named on the machine now selected, with what its Stop came to, until dismissed", async () => {
    const dismissed: number[] = [];
    const { bridge } = hostThat();
    const page = await mount(bar({ bridge, priorTargets: [CONFIRMED, UNCONFIRMED, BLOCKED], onDismissPriorTarget: (id) => dismissed.push(id) }));
    expect(alerts(page)).toEqual([
      "You left Desktop · Windows Box · Console. Desktop control was live there, and was stopped before you left.Dismiss",
      "You left Desktop · Build Mac. Its Stop was not confirmed (the host had not answered after 2 s). Desktop control may still be going on there: check on that machine.Dismiss",
      "You left This laptop · Local. Stop reached it, but cleanup failed — desktop control stays blocked there until reconciled.Dismiss",
    ]);
    const tones = [...page.querySelectorAll(".desktop-bar-prior")].map((one) => one.getAttribute("data-tone"));
    expect(tones).toEqual(["warn", "danger", "danger"]);
    // Under this machine's own line, which says of this machine only.
    expect(target(page)).toBe("This laptop · Local");
    expect(pill(page)).toBe("Unarmed");

    const dismiss = [...page.querySelectorAll<HTMLButtonElement>(".desktop-bar-prior button")];
    expect(dismiss.map((one) => one.textContent)).toEqual(["Dismiss", "Dismiss", "Dismiss"]);
    await press(dismiss[1]);
    expect(dismissed).toEqual([2]);
    await show(bar({ bridge, priorTargets: [CONFIRMED, BLOCKED] }));
    expect(alerts(page)).toHaveLength(2);
    expect(page.textContent).not.toContain("Build Mac");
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

  it("says cleanup failed where the host received it and did not complete it", async () => {
    const pending = snap({ state: "cleanupFailed", cleanupPending: true });
    const { bridge } = hostThat(() => ({ kind: "desktopStopAck", received: true, completed: false, snapshot: pending }));
    expect((await departDesktop(bridge, ARMED, true))?.first).toEqual({ stop: "cleanupFailed", snapshot: pending });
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

// ---------------------------------------------------------------------------------------------
// In the window
// ---------------------------------------------------------------------------------------------

const windowsBox: MachineProfile = { id: "win", label: "Windows Box", sshTarget: "gab@win", runMode: "user", lastHostId: "host-win", lastOs: "windows", lastArch: "x86_64", lastSeenMs: 1 };
const identity = (hostId: string, bootId: string, capabilities: string[]): HostIdentityInfo => ({ hostId, bootId, os: "macos", arch: "aarch64", hostname: hostId, homeDir: "/home/demo", pathSep: "/", capabilities });
const CAN = ["computer-use", "host-capabilities"];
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
    winCapabilities?: string[];
    winComputerUse?: "native" | "consensflow";
    arm?: Partial<Record<"local" | "win", () => Promise<HostResponse>>>;
    stop?: Partial<Record<"local" | "win", () => HostResponse | Promise<HostResponse>>>;
    start?: "local" | "win";
    removeRefused?: string;
    /** How the shell answers `machines.list()`, where not with its machines at once: given them, to tell late, changed, or never. */
    list?: (told: MachinesState) => Promise<MachinesState>;
  } = {},
) {
  const hosts = {
    local: { identity: identity("host-local", "b-loc", CAN), computerUse: "consensflow" as const, lease: snap({ hostId: "host-local", bootId: "b-loc" }) },
    win: { identity: identity("host-win", "b-win", opts.winCapabilities ?? CAN), computerUse: opts.winComputerUse ?? "native", lease: snap({ hostId: "host-win", bootId: "b-win" }) },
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
        return opts.arm?.[to]?.() ?? { kind: "desktopLeaseStatus", snapshot: next({ armed: true, stopLatched: false, state: "idle" }) };
      case "desktopSuperviseRenew":
        return host.lease.armed ? { kind: "desktopLeaseStatus", snapshot: host.lease } : REFUSED;
      case "desktopLeaseForceStop":
        if (opts.stop?.[to]) {
          return opts.stop[to]();
        }
        return { kind: "desktopStopAck", received: true, completed: true, snapshot: next({ armed: false, stopLatched: true, state: "stoppedLatched", holder: null, queue: [] }) };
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

describe("the desktop bar in the window", () => {
  it("stands first in the one stack under the command bar, and is not there for Native with nothing under way", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    const stacks = page.querySelectorAll(".shell-banners");
    expect(stacks).toHaveLength(1);
    expect(stacks[0]?.firstElementChild?.matches("section.desktop-bar")).toBe(true);
    expect(target(page)).toBe("This laptop · Local");
    expect(pill(page)).toBe("Unarmed");

    // The other machine keeps Computer Use Native, and nothing is under way on it.
    await switchTo(page, "Windows Box");
    expect(page.querySelector(".desktop-bar")).toBeNull();
    expect(page.querySelector(".shell-banners")).toBeNull();
    expect(world.controls).toEqual([]);
  });

  it("stops the desktop on the machine being left before it switches, pinned to that machine, and says so on the next", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    expect(pill(page)).toBe("Armed");
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);

    await switchTo(page, "Windows Box");
    // The Stop went to the machine left, while the shell still led to it, with that machine's own host and boot.
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local", "desktopLeaseForceStop → local", "select win"]);
    expect(world.controls.at(-1)).toEqual({ to: "local", request: { op: "desktopLeaseForceStop", expected_host_id: "host-local", expected_boot_id: "b-loc" } });
    expect(world.hosts.local.lease).toMatchObject({ armed: false, stopLatched: true, state: "stoppedLatched" });

    // On the machine now selected: the warning, and nothing of its own (Native, nothing under way).
    expect(alerts(page)).toEqual(["You left This laptop · Local. Desktop control was live there, and was stopped before you left.Dismiss"]);
    expect(target(page)).toBeNull();
    // No Arm, Renew or Stop was ever sent to it, then or after.
    await tick(5000);
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
    expect(world.hosts.win.lease).toMatchObject({ armed: false, stopLatched: false, state: "idle" });

    await press(button(page, "Dismiss"));
    expect(page.querySelector(".desktop-bar")).toBeNull();
  });

  it("keeps the warning where the machine now selected does not know Computer Use at all", async () => {
    const world = twoMachines({ winCapabilities: [] });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    await switchTo(page, "Windows Box");
    expect(alerts(page)).toHaveLength(1);
    expect(alerts(page)[0]).toContain("You left This laptop · Local.");
    // Kept on the way back too, until it is dismissed.
    await switchTo(page, "Local");
    expect(alerts(page)).toHaveLength(1);
    expect(pill(page)).toBe("Stopped");
  });

  it("switches after two seconds without an answer, says the Stop is unconfirmed, and never sends it again", async () => {
    const answer = later<HostResponse>();
    const world = twoMachines({ stop: { local: () => answer.promise } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    await switchTo(page, "Windows Box");
    // Waited for, on the machine being left, and not renewed there meanwhile: a Renew would keep armed what the Stop is to end.
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local"]);
    await tick(2000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local", "select win"]);
    expect(alerts(page)).toEqual([
      "You left This laptop · Local. Its Stop was not confirmed (the host had not answered after 2 s). Desktop control may still be going on there: check on that machine.Dismiss",
    ]);
    expect(page.querySelector(".desktop-bar-prior")?.getAttribute("data-tone")).toBe("danger");

    // Its answer, when it comes, only changes what is said of the machine left.
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ hostId: "host-local", bootId: "b-loc", controllerEpoch: 3, stateRevision: 3, state: "stoppedLatched", stopLatched: true }) });
    await tick(5000);
    expect(alerts(page)).toEqual(["You left This laptop · Local. Desktop control was live there, and was stopped before you left.Dismiss"]);
    expect(target(page)).toBeNull();
    expect(world.controls.filter((one) => one.request.op === "desktopLeaseForceStop")).toHaveLength(1);
    expect(world.controls.filter((one) => one.to === "win")).toEqual([]);
  });

  it("sends no Stop, and says none was confirmed, for a machine that is not reached when it is left", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    world.drop();
    await tick();
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "select win"]);
    expect(alerts(page).at(-1)).toContain("Its Stop was not confirmed (the host was not reached when you left it).");
  });

  it("stops the desktop on a machine before it removes it, pinned to that machine, and says so on Local", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(target(page)).toBe("Desktop · Windows Box · Console");
    expect(pill(page)).toBe("Running");
    await removeMachine(page);
    // The Stop went first, while the shell still led to the machine, with that machine's own host and boot.
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win"]);
    expect(world.controls).toEqual([{ to: "win", request: { op: "desktopLeaseForceStop", expected_host_id: "host-win", expected_boot_id: "b-win" } }]);
    expect(world.hosts.win.lease).toMatchObject({ armed: false, stopLatched: true, state: "stoppedLatched", holder: null });

    // On Local, where the window now is: the warning of the machine left, and Local's own desktop, untouched.
    expect(alerts(page)).toEqual(["You left Desktop · Windows Box · Console. Desktop control was live there, and was stopped before you left.Dismiss"]);
    expect(page.querySelector(".desktop-bar-prior")?.getAttribute("data-tone")).toBe("warn");
    expect(target(page)).toBe("This laptop · Local");
    expect(pill(page)).toBe("Unarmed");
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
    // Not renewed through the wait, though the lease still says armed: a Renew would keep armed what the Stop is to end.
    const untilRemoved = ["desktopLeaseForceStop → win", "remove win"];
    expect(world.happened).toEqual(untilRemoved);
    expect(alerts(page)).toEqual([
      "You left Desktop · Windows Box · Console. Its Stop was not confirmed (the host had not answered after 2 s). Desktop control may still be going on there: check on that machine.Dismiss",
    ]);
    expect(page.querySelector(".desktop-bar-prior")?.getAttribute("data-tone")).toBe("danger");
    // The lease last told as running was the removed machine's: nothing is renewed or stopped on its word on Local.
    await tick(5000);
    expect(world.happened).toEqual(untilRemoved);
    expect(pill(page)).toBe("Unarmed");

    // Its answer, when it comes, only changes what is said of the machine left.
    answer.give({ kind: "desktopStopAck", received: true, completed: true, snapshot: snap({ hostId: "host-win", bootId: "b-win", controllerEpoch: 3, stateRevision: 3, state: "stoppedLatched", stopLatched: true }) });
    await tick(5000);
    expect(alerts(page)).toEqual(["You left Desktop · Windows Box · Console. Desktop control was live there, and was stopped before you left.Dismiss"]);
    expect(pill(page)).toBe("Unarmed");
    // One Stop, never sent again, and nothing at all to Local.
    expect(world.happened).toEqual(untilRemoved);
    expect(world.hosts.local.lease).toMatchObject({ armed: false, stopLatched: false, state: "idle" });
  });

  it("sends no Stop for a machine that is not reached when it is removed, removes it all the same, and says none was confirmed", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    world.drop();
    await tick();
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    await removeMachine(page);
    expect(world.happened).toEqual(["remove win"]);
    expect(alerts(page).at(-1)).toBe(
      "You left Desktop · Windows Box · Console. Its Stop was not confirmed (the host was not reached when you left it). Desktop control may still be going on there: check on that machine.Dismiss",
    );
    await tick(5000);
    expect(world.controls).toEqual([]);
  });

  it("says nothing of a machine left where its removal was refused: the window is still on it, with its desktop stopped", async () => {
    const world = running({ removeRefused: "could not save machines.json: read-only file system" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await removeMachine(page);
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win"]);
    // Not left: no warning of a machine left, and the dialog says why, still open on that machine.
    expect(alerts(page)).toEqual(["could not save machines.json: read-only file system"]);
    expect(page.querySelector("#machine-settings-title")?.textContent).toBe("Machine settings · Windows Box");
    expect(target(page)).toBe("Desktop · Windows Box · Console");
    expect(pill(page)).toBe("Stopped");
    // The leaving is over: armed again there by the person, it is supervised again.
    await press(button(page, "Close"));
    await press(button(page, "Re-arm desktop"));
    expect(pill(page)).toBe("Armed");
    await tick(1000);
    expect(world.happened).toEqual(["desktopLeaseForceStop → win", "remove win", "desktopSuperviseArm → win", "desktopSuperviseRenew → win"]);
    expect(alerts(page)).toEqual([]);
  });

  it("never supervises a machine again on the arming its departing Stop was sent for, where its removal was refused with the Stop not answered", async () => {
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
    expect(pill(page)).toBe("Running");
    expect(button(page, "Stop desktop")?.disabled).toBe(false);
    // The Stop is still out: no Renew outlasts it, however long the window stays on the machine.
    await tick(5000);
    expect(world.happened).toEqual(untilRefused);

    // The host disarmed by itself when it heard no more, which arms nothing and renews nothing.
    world.leaseBecomes({ armed: false, state: "idle", holder: null, controllerEpoch: world.hosts.win.lease.controllerEpoch + 1, detail: "supervision renewal deadline expired" });
    await press(button(page, "Close"));
    await tick(5000);
    expect(pill(page)).toBe("Unarmed");
    expect(world.happened).toEqual(untilRefused);
    // Only the person arming it anew, under a new controller epoch, is renewed.
    await press(button(page, "Arm desktop"));
    await tick(1000);
    expect(world.happened).toEqual([...untilRefused, "desktopSuperviseArm → win", "desktopSuperviseRenew → win"]);
  });

  it("never renews again an arming whose Stop, pressed in the bar, failed: the host disarms by itself, and only arming anew is renewed", async () => {
    const world = twoMachines({ stop: { local: () => Promise.reject(new Error("the connection was lost")) } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    await tick(1000);
    await press(button(page, "Stop desktop"));
    const untilStop = ["desktopSuperviseArm → local", "desktopSuperviseRenew → local", "desktopLeaseForceStop → local"];
    expect(world.happened).toEqual(untilStop);
    expect(alerts(page)).toEqual(["Stop was not confirmed by Local: the connection was lost. Desktop control may still be going on there."]);
    expect(pill(page)).toBe("Armed");
    await tick(5000);
    expect(world.happened).toEqual(untilStop);

    world.leaseBecomes({ armed: false, controllerEpoch: world.hosts.local.lease.controllerEpoch + 1, detail: "supervision renewal deadline expired" });
    await tick(5000);
    expect(pill(page)).toBe("Unarmed");
    expect(alerts(page)).toEqual([]);
    expect(world.happened).toEqual(untilStop);
    await press(button(page, "Arm desktop"));
    await tick(1000);
    expect(world.happened).toEqual([...untilStop, "desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
  });

  it("supervises the machine come to once it is armed there, with nothing renewed between the Stop and the arming", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    await switchTo(page, "Local");
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win", "desktopLeaseForceStop → win", "select local"]);
    await press(button(page, "Arm desktop"));
    await tick(1000);
    expect(world.happened.slice(3)).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
  });

  it("removes a machine with nothing under way on it without a Stop or a warning", async () => {
    const world = twoMachines({ start: "win" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await removeMachine(page);
    expect(world.happened).toEqual(["remove win"]);
    expect(alerts(page)).toEqual([]);
    expect(target(page)).toBe("This laptop · Local");
  });

  it("leaves nothing to say of a machine left with nothing under way", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["select win"]);
    expect(page.querySelector(".desktop-bar")).toBeNull();
  });

  it("shows a dropped host as unconfirmed, and after it is back shows what it then says, arming nothing", async () => {
    const world = twoMachines();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    world.drop();
    await tick(5000);
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    // The host disarmed when its supervising connection closed.
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: false, controllerEpoch: 9, stateRevision: 9, detail: "supervising connection closed" };
    world.reconnect();
    await tick(5000);
    expect(pill(page)).toBe("Unarmed");
    expect(page.querySelector(".desktop-bar-detail")?.textContent).toBe(" (supervising connection closed)");
    // One Arm, the person's: nothing was armed again, and nothing renewed on the old lease's word.
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it.each([
    [
      "is still armed and supervised by this window, which is renewed again from then",
      (lease: DesktopLeaseSnapshot) => lease,
      "Running",
      ["desktopSuperviseRenew → win", "desktopSuperviseRenew → win"],
    ],
    [
      "disarmed when it heard no more, which stays so",
      (lease: DesktopLeaseSnapshot) => ({ ...lease, armed: false, state: "idle" as const, holder: null, controllerEpoch: 9, stateRevision: 9, detail: "supervision renewal deadline expired" }),
      "Unarmed",
      ["desktopSuperviseRenew → win"],
    ],
  ])("counts a host whose heartbeat is lost as not reached, though its link is open, and after it is back shows only what a fresh status says: it %s", async (_what, told, shown, sentInAll) => {
    const world = running({ winComputerUse: "consensflow" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(1000);
    expect(pill(page)).toBe("Running");
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    const asksBefore = world.statusAsks.length;

    // Heartbeats missed, and not yet lost: still reached.
    world.health("degraded");
    await tick();
    expect(pill(page)).toBe("Running");

    // Lost. The link is still "connected": nothing has closed it.
    world.health("unreachable");
    await tick();
    expect(world.link.state().kind).toBe("connected");
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    expect(alerts(page)).toEqual([
      "Connection to Windows Box was lost while desktop control was live. Its state is unconfirmed until Windows Box is reached again; nothing is armed again by itself.",
    ]);
    expect(fact(page, "Last known")).toBe("pantry / @w1");
    expect(button(page, "Stop desktop")?.disabled).toBe(true);
    // Nothing is renewed, and nothing asked, over a link that does not answer.
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    expect(world.statusAsks).toHaveLength(asksBefore);

    // Back. What was told before the loss is not shown as sure, and not renewed, until the host has told its lease anew.
    const status = later<HostResponse>();
    world.answerStatusWith(() => status.promise);
    world.health("connected");
    await tick(5000);
    expect(pill(page)).toBe("Checking…");
    expect(world.happened).toEqual(["desktopSuperviseRenew → win"]);
    expect(world.statusAsks).toHaveLength(asksBefore + 1);

    status.give({ kind: "desktopLeaseStatus", snapshot: told(world.hosts.win.lease) });
    await tick();
    expect(pill(page)).toBe(shown);
    await tick(1000);
    // No Arm, ever: the window arms nothing by itself.
    expect(world.happened).toEqual(sentInAll);
  });

  it("sends no Stop over a link whose heartbeat is lost: the machine is left with none confirmed", async () => {
    const world = running();
    const page = await mount(<App link={world.link} machines={world.machines} />);
    world.health("unreachable");
    await tick();
    expect(pill(page)).toBe("Disconnected (unconfirmed)");
    await switchTo(page, "Local");
    expect(world.happened).toEqual(["select local"]);
    expect(alerts(page).at(-1)).toBe(
      "You left Desktop · Windows Box · Console. Its Stop was not confirmed (the host was not reached when you left it). Desktop control may still be going on there: check on that machine.Dismiss",
    );
  });

  it("takes no answer on a later reach than the one it was asked on: what the host tells on the reach as it now is, is what is shown", async () => {
    const answer = later<HostResponse>();
    const world = twoMachines({ arm: { local: () => answer.promise } });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    // The host is reached anew before the Arm is answered, and tells its lease on the new reach.
    world.health("unreachable");
    await tick();
    world.health("connected");
    await tick();
    expect(pill(page)).toBe("Unarmed");
    answer.give({ kind: "desktopLeaseStatus", snapshot: { ...world.hosts.local.lease, armed: true, controllerEpoch: 5, stateRevision: 5 } });
    await tick(5000);
    // Not shown as armed on the word of an earlier reach, and nothing renewed on it.
    expect(pill(page)).toBe("Unarmed");
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it("pins every desktop control to the shell's connection too: the one it was pressed on, and for the departing Stop the one being left", async () => {
    const world = twoMachines({ winComputerUse: "consensflow" });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    await tick(1000);
    await switchTo(page, "Windows Box");
    await press(button(page, "Arm desktop"));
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
    await press(button(page, "Arm desktop"));
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
    expect(world.pins).toEqual([undefined]);
  });

  it.each<[string, () => Promise<MachinesState>]>([
    ["has not told its machines yet", () => new Promise(() => undefined)],
    ["could not tell its machines", () => Promise.reject(new Error("the machines could not be read"))],
  ])("sends no Arm, Renew or Stop while the shell %s: none is pinned to a connection it has not told", async (_why, list) => {
    // Armed, with an agent on the desktop: there is something to renew, and to stop.
    const world = twoMachines({ list });
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: true, state: "running", holder: holderOf() };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(pill(page)).toBe("Running");
    const stop = button(page, "Stop desktop");
    expect(stop?.disabled).toBe(true);
    expect(stop?.title).toBe(`${NOT_TOLD}, so it cannot be stopped from here.`);
    await press(stop);
    await tick(5000);
    expect(world.controls).toEqual([]);

    // Nor is anything armed once the desktop is free.
    world.leaseBecomes({ armed: false, state: "idle", holder: null });
    await tick();
    expect(pill(page)).toBe("Unarmed");
    const arm = button(page, "Arm desktop");
    expect(arm?.disabled).toBe(true);
    expect(arm?.title).toBe(`${NOT_TOLD}, so it cannot be armed from here.`);
    await press(arm);
    await tick(5000);
    expect(world.controls).toEqual([]);
  });

  it("renews and stops what is live the moment the shell tells its connection, pinned to that connection", async () => {
    const asked = later<void>();
    const world = twoMachines({ list: (told) => asked.promise.then(() => ({ ...told, connectionGen: 7 })) });
    world.hosts.local.lease = { ...world.hosts.local.lease, armed: true, state: "running", holder: holderOf() };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await tick(5000);
    expect(button(page, "Stop desktop")?.disabled).toBe(true);
    expect(world.controls).toEqual([]);

    asked.give();
    await tick();
    expect(pill(page)).toBe("Running");
    expect(button(page, "Stop desktop")?.disabled).toBe(false);
    await tick(1000);
    await press(button(page, "Stop desktop"));
    expect(world.happened).toEqual(["desktopSuperviseRenew → local", "desktopLeaseForceStop → local"]);
    expect(world.pins).toEqual([7, 7]);
  });

  it("arms the moment the shell tells its connection, and supervises on that connection", async () => {
    const asked = later<void>();
    const world = twoMachines({ list: (told) => asked.promise.then(() => ({ ...told, connectionGen: 7 })) });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(button(page, "Arm desktop")?.disabled).toBe(true);

    asked.give();
    await tick();
    const arm = button(page, "Arm desktop");
    expect(arm?.disabled).toBe(false);
    expect(arm?.title).toBe("");
    await press(arm);
    expect(pill(page)).toBe("Armed");
    await tick(1000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopSuperviseRenew → local"]);
    expect(world.pins).toEqual([7, 7]);
  });

  it("takes no lease that does not name the host and boot the window is on", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, hostId: "", armed: true };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(pill(page)).toBe("Checking…");
    world.leaseBecomes({ hostId: "host-win", bootId: "b-win" });
    await tick(5000);
    expect(pill(page)).toBe("Checking…");
    expect(world.controls).toEqual([]);
  });

  it("shows a desktop another host holds as that host's, sends it no Stop, and offers arming again once the host says it is free", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    expect(pill(page)).toBe("Busy on another host");
    expect(fact(page, "Owner")).toBe("Build Mac · ledger / @w3");
    expect(alerts(page)).toEqual([EXTERNAL_NOTE]);
    expect(button(page, "Stop desktop")).toBeUndefined();
    expect(button(page, "Arm desktop")).toBeUndefined();

    // The other host let go, and the host says so.
    world.leaseBecomes({ state: "idle", holder: null });
    await tick();
    expect(pill(page)).toBe("Unarmed");
    expect(alerts(page)).toEqual([]);
    await press(button(page, "Arm desktop"));
    expect(pill(page)).toBe("Armed");
    expect(world.happened).toEqual(["desktopSuperviseArm → local"]);
  });

  it("leaves a machine whose desktop another host holds without a Stop or a warning: that control is not the machine's to stop", async () => {
    const world = twoMachines();
    world.hosts.local.lease = { ...world.hosts.local.lease, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)" };
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await switchTo(page, "Windows Box");
    expect(world.happened).toEqual(["select win"]);
    expect(page.querySelector(".desktop-bar")).toBeNull();
  });

  it("never says stopped, and says whose the desktop is, where a Stop is answered that another host holds it; then offers arming once it is free", async () => {
    const world = twoMachines({
      stop: {
        // As the host answers it: disarmed here, not latched, and nothing of the other host's completed.
        local: () => {
          const lease = world.hosts.local.lease;
          world.hosts.local.lease = { ...lease, armed: false, state: "externalBusy", holder: OWNER, detail: "held by another host (Build Mac, pid 4411)", controllerEpoch: lease.controllerEpoch + 1, stateRevision: lease.stateRevision + 1 };
          return { kind: "desktopStopAck", received: true, completed: false, snapshot: world.hosts.local.lease };
        },
      },
    });
    const page = await mount(<App link={world.link} machines={world.machines} />);
    await press(button(page, "Arm desktop"));
    await press(button(page, "Stop desktop"));
    expect(pill(page)).toBe("Busy on another host");
    expect(page.querySelector(".said")?.textContent ?? "").not.toContain("stopped");
    expect(alerts(page)).toEqual([
      `Stop was not confirmed by Local: ${EXTERNAL_STOP}. Desktop control may still be going on there.`,
      EXTERNAL_NOTE,
    ]);
    expect(button(page, "Stop desktop")).toBeUndefined();
    expect(button(page, "Arm desktop")).toBeUndefined();

    world.leaseBecomes({ state: "idle", holder: null });
    await tick();
    expect(pill(page)).toBe("Unarmed");
    expect(alerts(page)).toEqual([]);
    expect(button(page, "Arm desktop")?.disabled).toBe(false);
    await tick(5000);
    expect(world.happened).toEqual(["desktopSuperviseArm → local", "desktopLeaseForceStop → local"]);
  });

  it("is there the moment Computer Use is set to ConsensFlow in Settings, by the host's own answer to the save", async () => {
    const link = fixtureLink();
    const asked = vi.spyOn(link, "request");
    const capabilityOps = () => asked.mock.calls.map(([request]) => request.op).filter((op) => op.startsWith("hostCapabilities"));
    const page = await mount(<App link={link} />);
    expect(page.querySelector(".desktop-bar")).toBeNull();
    // Read once, when the host was reached.
    expect(capabilityOps()).toEqual(["hostCapabilitiesGet"]);
    await press(page.querySelector<HTMLButtonElement>('button[aria-label="Settings"]'));
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-capabilities"));
    await press(page.querySelector<HTMLInputElement>('.capability-choice[data-capability="computerUse"] input[value="consensflow"]'));
    // Settings is still open over it.
    expect(page.querySelector("#settings-panel-capabilities")).not.toBeNull();
    expect(target(page)).toBe("This laptop · Local");
    expect(pill(page)).toBe("Unarmed");
    // And gone again with Native, while nothing is under way.
    await press(page.querySelector<HTMLInputElement>('.capability-choice[data-capability="computerUse"] input[value="native"]'));
    expect(page.querySelector(".desktop-bar")).toBeNull();
    // Settings read the capabilities when it was shown, and each save was answered with them: the window asked for none again.
    expect(capabilityOps()).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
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
    expect(pill(page)).toBe("Busy on another host");
    expect(button(page, "Stop desktop")).toBeUndefined();
    expect(button(page, "Arm desktop")).toBeUndefined();
  });
});
