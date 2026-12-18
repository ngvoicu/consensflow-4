// What the window knows of a host's Desktop Lease (`[BCU-09]`), apart from how it is drawn: when
// the Computer Use control shows, in which state and what a press on it does, which of two
// snapshots is the newer, and the Stop sent to a machine before the window leaves it.
//
// The host's words are its own: Computer Use is "armed" there while it is enabled here, and a
// Stop "latches" until the person enables it again. The person is told neither word.
//
// Every control (Arm, Renew, Stop) is pinned to the host and boot it was meant for, and to the
// shell's connection it was pressed on. The host refuses one that names another host or boot, and
// the shell one that names another connection or none, so none can land on a machine selected since.

import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { Bridge } from "../../host/bridge";
import type { LinkState } from "../../host/link";

/** How long the host keeps Computer Use enabled without hearing from the window, and how often the window renews it. */
export const SUPERVISE_TTL_MS = 3000;
export const SUPERVISE_RENEW_MS = 1000;
/** How long leaving a machine waits for the Stop it sends first: a host that does not answer does not hold the window there. */
export const DEPARTING_STOP_WAIT_MS = 2000;

/** The shell's connection a desktop control goes out on, as far as the window was told it. */
export interface DesktopConnection {
  /** The shell's `connectionGen` for the connection the window is on, once the shell has told it. */
  connectionGen?: number | undefined;
  /** Whether a shell is there to tell it. None is in a browser's preview, where a control names no connection. */
  requireConnectionGen?: boolean | undefined;
}

/**
 * Whether a control can be pinned to the shell's connection: the shell has told which the window
 * is on, or there is no shell to tell. Until then none is sent: not on a connection only guessed
 * at, and not on whichever the shell happens to be on.
 */
export function desktopConnectionKnown({ connectionGen, requireConnectionGen }: DesktopConnection): boolean {
  return connectionGen !== undefined || !requireConnectionGen;
}

/** Whether anything of the lease is under way or left over: enabled, held, queued for, stopped, or not cleaned up. */
export function desktopLeaseActive(snapshot: DesktopLeaseSnapshot | null): boolean {
  return (
    snapshot !== null &&
    (snapshot.state !== "idle" || snapshot.armed || snapshot.stopLatched || snapshot.cleanupPending || snapshot.holder !== null || snapshot.queue.length > 0)
  );
}

/**
 * Whether the host is reached for desktop control: connected, and its heartbeat not lost. A host
 * that stopped answering stays "connected" until its link closes, and nothing is renewed, sent or
 * shown as sure over such a link.
 */
export function desktopReached(state: LinkState): boolean {
  return state.kind === "connected" && state.health?.status !== "unreachable";
}

/**
 * Why a desktop is not this host's to take (`externalBusy`), in the host's own words: who holds
 * it, or what keeps the host from telling. Said as an unknown owner where the host has no words.
 */
export function externalOwner(snapshot: DesktopLeaseSnapshot): string {
  return snapshot.detail || "another ConsensFlow host holds it, owner unknown";
}

/**
 * Whether control could be going on, or about to, on this host: what a Stop sent to it is for.
 * Never while another host holds the desktop (`externalBusy`), whatever else the snapshot says:
 * the holder it names is that host's, and this one cannot stop it.
 */
export function desktopControlLive(snapshot: DesktopLeaseSnapshot | null): boolean {
  return (
    snapshot !== null &&
    snapshot.state !== "externalBusy" &&
    (snapshot.armed ||
      snapshot.holder !== null ||
      snapshot.queue.length > 0 ||
      snapshot.state === "held" ||
      snapshot.state === "running" ||
      snapshot.state === "stopping")
  );
}

/**
 * A host's lease as it last told it, and the reach it told it on: the window counts one more each
 * time the host is reached anew (a connection, events missed, a heartbeat back after it was lost).
 */
export interface DesktopLeaseTold {
  snapshot: DesktopLeaseSnapshot;
  reach: number;
}

/**
 * The lease once the host has told `next` on the reach `reach`. One older than what is held
 * (the same boot, an earlier controller epoch or state revision) changes nothing: a late answer
 * never undoes a newer event. The same one told again on the same reach changes nothing either.
 */
export function desktopLeaseTold(was: DesktopLeaseTold | null, next: DesktopLeaseSnapshot, reach: number): DesktopLeaseTold {
  if (was !== null && was.snapshot.hostId === next.hostId && was.snapshot.bootId === next.bootId) {
    const older =
      next.controllerEpoch < was.snapshot.controllerEpoch ||
      (next.controllerEpoch === was.snapshot.controllerEpoch && next.stateRevision < was.snapshot.stateRevision);
    const same = next.controllerEpoch === was.snapshot.controllerEpoch && next.stateRevision === was.snapshot.stateRevision;
    if (older || (same && was.reach === reach)) {
      return was;
    }
  }
  return { snapshot: next, reach };
}

/** The states of Computer Use on a host that the window tells apart. */
export type ComputerUseState =
  | "checking"
  | "disconnected"
  | "unconfirmed"
  | "cleanupFailed"
  | "externalBusy"
  | "stopping"
  | "running"
  | "held"
  | "stopped"
  | "enabled"
  | "off";

/**
 * The state of a lease. `connected` is whether the host is reached ({@link desktopReached}), and
 * `confirmed` whether the snapshot was told on the reach as it now is: one from before a drop or
 * a lost heartbeat says nothing sure of the host now, so it is never shown as enabled, held or
 * running, and nothing is renewed on its word.
 */
export function computerUseState(snapshot: DesktopLeaseSnapshot | null, connected: boolean, confirmed: boolean): ComputerUseState {
  if (!connected) {
    return desktopLeaseActive(snapshot) ? "unconfirmed" : "disconnected";
  }
  if (snapshot === null || !confirmed) {
    return "checking";
  }
  if (snapshot.cleanupPending || snapshot.state === "cleanupFailed") {
    return "cleanupFailed";
  }
  switch (snapshot.state) {
    case "externalBusy":
    case "stopping":
    case "running":
    case "held":
      return snapshot.state;
    default:
      return snapshot.stopLatched || snapshot.state === "stoppedLatched" ? "stopped" : snapshot.armed ? "enabled" : "off";
  }
}

/** What a press on the one Computer Use control does. */
export type ComputerUseAct = "enable" | "disable" | "stop";

/**
 * What the lease leaves to do about it, ending what is live first: Stop while an agent has the
 * desktop, waits for it, or is being stopped; Disable while it is only enabled; Enable while
 * nothing stands in its way. Nothing while another host holds the desktop or its cleanup failed
 * with nothing live: neither is this window's to change.
 */
export function computerUseAct(snapshot: DesktopLeaseSnapshot | null): ComputerUseAct | null {
  if (snapshot === null) {
    return null;
  }
  if (desktopControlLive(snapshot)) {
    const inUse = snapshot.holder !== null || snapshot.queue.length > 0 || snapshot.state === "held" || snapshot.state === "running" || snapshot.state === "stopping";
    return inUse ? "stop" : "disable";
  }
  const blocked = snapshot.cleanupPending || snapshot.state === "stopping" || snapshot.state === "externalBusy" || snapshot.state === "cleanupFailed";
  return blocked ? null : "enable";
}

/** What a Stop came to. */
export interface DesktopStopResult {
  /**
   * `confirmed`: the host stopped and cleaned up. `cleanupFailed`: it received the Stop, and control
   * stays blocked there until it is reconciled. `unconfirmed`: nothing says either, or the desktop
   * is held by another host, which this one cannot stop.
   */
  stop: "confirmed" | "cleanupFailed" | "unconfirmed";
  /** Why it is unconfirmed, in the host's words or the link's. */
  why?: string;
  /** The lease as the host answered it. */
  snapshot?: DesktopLeaseSnapshot;
}

/**
 * One Stop, pinned to the host and boot it is for and to the shell's connection it goes out on,
 * and never sent without them. Never rejects: what could not be confirmed is said as that, never
 * as stopped.
 */
export async function stopDesktop(
  bridge: Bridge,
  hostId: string | undefined,
  bootId: string | undefined,
  connection: DesktopConnection = {},
): Promise<DesktopStopResult> {
  if (!hostId || !bootId) {
    return { stop: "unconfirmed", why: "the host did not say which host and boot it is, so Stop could not be pinned to it" };
  }
  if (!desktopConnectionKnown(connection)) {
    return { stop: "unconfirmed", why: "this window was not told which connection it is on, so Stop could not be pinned to it" };
  }
  try {
    const answer = await bridge.request({ op: "desktopLeaseForceStop", expected_host_id: hostId, expected_boot_id: bootId }, connection.connectionGen);
    if (answer.kind === "desktopStopAck") {
      if (answer.snapshot.state === "externalBusy") {
        // Whatever this host says it completed: the control going on is not its own, and was not stopped.
        return { stop: "unconfirmed", why: `the desktop is not this host's to stop — ${externalOwner(answer.snapshot)}`, snapshot: answer.snapshot };
      }
      return { stop: answer.completed && !answer.snapshot.cleanupPending ? "confirmed" : "cleanupFailed", snapshot: answer.snapshot };
    }
    return { stop: "unconfirmed", why: answer.kind === "error" ? answer.message : `the host answered ${answer.kind}` };
  } catch (error) {
    return { stop: "unconfirmed", why: error instanceof Error ? error.message : String(error) };
  }
}

/** Said after a machine was left with Computer Use live on it, until the person dismisses it. */
export interface PriorTargetWarning {
  id: number;
  /** The machine left, as the machine selector named it when it was left. */
  host: string;
  /** What the Stop sent to it came to. */
  result: Pick<DesktopStopResult, "stop" | "why">;
}

/** The Stop sent to a machine as the window leaves it. */
export interface DesktopDeparture {
  /** What the Stop had come to when the wait for it ended: unconfirmed where the host had not answered yet. */
  first: DesktopStopResult;
  /** The Stop's own end, where the wait ended before it: for whoever still shows the warning. */
  late: Promise<DesktopStopResult> | null;
}

/**
 * Before the window leaves a machine, by a switch or by removing it: one Stop to it, where desktop
 * control could be going on there, waited for no longer than {@link DEPARTING_STOP_WAIT_MS}. Sent
 * while the link still leads to that machine, and pinned to the host and boot the lease is of and
 * to the `connection` being left, so it can reach no other. Nothing is sent to a host that is not
 * reached, or on a connection the shell has not told: its Stop is unconfirmed.
 *
 * Resolves with `null` where there is nothing to stop.
 */
export async function departDesktop(
  bridge: Bridge,
  snapshot: DesktopLeaseSnapshot | null,
  connected: boolean,
  connection: DesktopConnection = {},
): Promise<DesktopDeparture | null> {
  if (snapshot === null || !desktopControlLive(snapshot)) {
    return null;
  }
  if (!connected) {
    return { first: { stop: "unconfirmed", why: "the host was not reached when you left it" }, late: null };
  }
  const stopping = stopDesktop(bridge, snapshot.hostId, snapshot.bootId, connection);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const waited = new Promise<null>((done) => {
    timer = setTimeout(() => done(null), DEPARTING_STOP_WAIT_MS);
  });
  const first = await Promise.race([stopping, waited]);
  clearTimeout(timer);
  return first === null
    ? { first: { stop: "unconfirmed", why: `the host had not answered after ${DEPARTING_STOP_WAIT_MS / 1000} s` }, late: stopping }
    : { first, late: null };
}

/**
 * Whether the host's Computer Use control is in the command bar: the host knows Computer Use, and
 * it is set to ConsensFlow there or something of its lease is under way. Left at Native with
 * nothing under way there is nothing to enable, and nothing is drawn.
 */
export function showsComputerUse(of: { supported: boolean; computerUseConsensFlow: boolean; snapshot: DesktopLeaseSnapshot | null }): boolean {
  return of.supported && (of.computerUseConsensFlow || desktopLeaseActive(of.snapshot));
}
