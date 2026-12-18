import { useEffect, useRef, useState } from "react";
import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { Bridge } from "../../host/bridge";
import { Icon } from "../parts";
import {
  type DesktopBarState,
  desktopBarState,
  type DesktopConnection,
  desktopConnectionKnown,
  desktopControlLive,
  desktopLeaseActive,
  desktopTargetLabel,
  externalOwner,
  type PriorTargetWarning,
  showsDesktopControlBar,
  stopDesktop,
  SUPERVISE_RENEW_MS,
  SUPERVISE_TTL_MS,
} from "./desktopLease";
import "../../styles/capabilities.css";
import "../../styles/desktop.css";

/**
 * With the shell's connection the window is on ({@link DesktopConnection}): every control is
 * pinned to it too, and none is sent while a shell is there that has not told it.
 */
export interface DesktopControlBarProps extends DesktopConnection {
  bridge: Bridge;
  /** The host and boot the window is connected to: every control is pinned to both, and none is sent without them. */
  hostId?: string | undefined;
  bootId?: string | undefined;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  isRemote: boolean;
  /** Whether the host is reached: connected, and its heartbeat not lost (`desktopReached`). */
  connected: boolean;
  /** Whether the host knows Computer Use. */
  supported: boolean;
  /** Whether the window is leaving this machine, and stops its desktop first: nothing is renewed on it meanwhile. */
  leaving?: boolean | undefined;
  /** Whether Computer Use is set to ConsensFlow on this host: the bar is then there to arm from. */
  computerUseConsensFlow: boolean;
  snapshot: DesktopLeaseSnapshot | null;
  /** Whether `snapshot` was told on the reach as it now is. One from before a drop or a lost heartbeat is not. */
  confirmed?: boolean | undefined;
  /** Machines left with desktop control live on them, each said until it is dismissed. */
  priorTargets?: readonly PriorTargetWarning[] | undefined;
  onDismissPriorTarget?: ((id: number) => void) | undefined;
  /** Told of each snapshot the host answers a control with. It is the caller that keeps the newest. */
  onSnapshot: (next: DesktopLeaseSnapshot) => void;
  onSaid?: ((note: string) => void) | undefined;
}

type Tone = "armed" | "live" | "warn" | "danger";

/** Each state's word, its colour, and the mark that tells it from the others without colour. */
const STATES: Record<DesktopBarState, { label: string; tone?: Tone; glyph: readonly string[] }> = {
  checking: { label: "Checking…", glyph: ["M4.5 8h.01", "M8 8h.01", "M11.5 8h.01"] },
  disconnected: { label: "Disconnected", glyph: ["M4 8h8"] },
  unconfirmed: { label: "Disconnected (unconfirmed)", tone: "warn", glyph: ["M5.9 6.1a2.1 2.1 0 1 1 3.3 1.7c-.8.6-1.2 1-1.2 1.9", "M8 12.3h.01"] },
  cleanupFailed: { label: "Cleanup failed", tone: "danger", glyph: ["M4.5 4.5l7 7", "M11.5 4.5l-7 7"] },
  externalBusy: { label: "Busy on another host", tone: "warn", glyph: ["M8 3.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 0 0 0-9Z", "M4.9 11.1l6.2-6.2"] },
  stopping: { label: "Stopping…", tone: "warn", glyph: ["M4.5 8h.01", "M8 8h.01", "M11.5 8h.01"] },
  running: { label: "Running", tone: "live", glyph: ["M6 4.5l5.5 3.5L6 11.5Z"] },
  held: { label: "Held", tone: "live", glyph: ["M5 7.5h6v4.5H5Z", "M6.2 7.5V6a1.8 1.8 0 0 1 3.6 0v1.5"] },
  stopped: { label: "Stopped", glyph: ["M5 5h6v6H5Z"] },
  armed: { label: "Armed", tone: "armed", glyph: ["M8 3.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 0 0 0-9Z", "M8 7.2a.8.8 0 1 0 0 1.6a.8.8 0 0 0 0-1.6Z"] },
  unarmed: { label: "Unarmed", glyph: ["M8 3.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 0 0 0-9Z"] },
};

/** A screen on its stand: the bar is of a desktop. */
const SCREEN = ["M4 5h16a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1Z", "M9 20h6", "M12 16v4"] as const;

/** What a state means for the person, where no holder is there to say it. */
const MEANS: Partial<Record<DesktopBarState, string>> = {
  unarmed: "Agents cannot control this desktop until you arm it.",
  armed: "Agents may take control while this stays armed.",
  stopped: "Nothing controls this desktop until you re-arm it.",
};

/** A lease at one revision: what a note said here was said of. */
const markOf = (snapshot: DesktopLeaseSnapshot | null) => (snapshot === null ? "" : `${snapshot.bootId}:${snapshot.controllerEpoch}:${snapshot.stateRevision}`);

/** "42s", "1m 05s": what is left of a lease, never under zero (the host's clock is not this window's). */
function remaining(expiresAtMs: number, now: number): string {
  const seconds = Math.max(0, Math.ceil((expiresAtMs - now) / 1000));
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
}

/** The time, a second at a time while `ticking`. */
function useNow(ticking: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!ticking) {
      return;
    }
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [ticking]);
  return now;
}

function StatePill({ state }: { state: DesktopBarState }) {
  const { label, tone, glyph } = STATES[state];
  return (
    <span className="capability-state desktop-state" data-state={state} data-tone={tone}>
      <svg className="capability-glyph" viewBox="0 0 16 16" aria-hidden="true">
        {glyph.map((d) => (
          <path key={d} d={d} />
        ))}
      </svg>
      {label}
    </span>
  );
}

/** Said under the bar's line of something this window did, until the lease changes. */
interface Note {
  tone: "warn" | "danger";
  words: string;
  /** The lease it was said of: a newer one takes it away. */
  at: string;
  /** Whether arming is held back while it stands: a Stop the host did not complete. */
  blocksArm?: boolean;
}

/**
 * The host's desktop control, in a line under the command bar (`[BCU-09]`): which desktop is
 * acted on, in what state, who holds it, and the two things the person does about it. Arm lets
 * agents take control; Stop ends it at once. It is the same across all projects of a host, and
 * stands in the window's `.shell-banners` stack.
 *
 * While armed, the window renews its supervision every second: the host disarms by itself when
 * it stops hearing from it. Nothing is renewed, and nothing shown as armed, on a snapshot from
 * before a dropped connection or a lost heartbeat, and nothing is ever armed again without the
 * person. An arming a Stop was sent for, pressed here or sent as the window leaves the machine,
 * is never renewed again, whatever the Stop came to: one that is late, lost or refused is not
 * outlasted by a Renew, and the host disarms by itself. Only arming anew is renewed again.
 *
 * A desktop another host holds is that host's: its owner is said, no Stop is offered for it, and
 * nothing is renewed meanwhile, so an arming made here lapses at the host and is the person's to
 * make again once the desktop is free.
 *
 * Every control carries the host and boot it was pressed for, and the shell's connection it was
 * pressed on. None is sent, and none can be pressed, before all three are known. An answer that
 * comes after the window has gone to another machine is dropped.
 *
 * Draws nothing while there is nothing to show ({@link showsDesktopControlBar}).
 */
export function DesktopControlBar({
  bridge,
  hostId,
  bootId,
  connectionGen,
  requireConnectionGen,
  hostLabel,
  isRemote,
  connected,
  supported,
  leaving = false,
  computerUseConsensFlow,
  snapshot,
  confirmed = true,
  priorTargets = [],
  onDismissPriorTarget,
  onSnapshot,
  onSaid,
}: DesktopControlBarProps) {
  const [arming, setArming] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [note, setNote] = useState<Note | null>(null);
  /**
   * The arming (host, boot and controller epoch) this window renews no more: the host refused to,
   * or a Stop was sent for it. Arming anew is a new controller epoch, so another arming.
   */
  const [renewEnded, setRenewEnded] = useState<string | null>(null);

  // What an answer is checked against when it lands: the window may be on another machine by then.
  const now = useRef({ hostId, bootId, snapshot, onSnapshot, here: true });
  now.current = { ...now.current, hostId, bootId, snapshot, onSnapshot };
  useEffect(() => {
    now.current.here = true;
    return () => {
      now.current.here = false;
    };
  }, []);
  /** Whether the window is still on the host a control was pressed for. */
  const stillOn = (host: string, boot: string) => now.current.here && now.current.hostId === host && now.current.bootId === boot;

  const fresh = connected && confirmed && snapshot !== null;
  const identified = Boolean(hostId && bootId);
  // What every control waits for: the host and boot it is for, and the shell's connection it goes out on.
  const pinned = identified && desktopConnectionKnown({ connectionGen, requireConnectionGen });
  // Held by another host: the holder named is that host's, and so is how long it keeps the desktop.
  const external = snapshot?.state === "externalBusy";
  /** The arming the lease is of, on the host the window is on: its host, boot and controller epoch. */
  const supervision =
    pinned && snapshot !== null && snapshot.armed && snapshot.hostId === hostId && snapshot.bootId === bootId ? `${hostId}:${bootId}:${snapshot.controllerEpoch}` : null;
  // Not while a Stop is on its way, this bar's or the one sent as the window leaves: a Renew
  // after it would keep armed what the Stop is to end, should the Stop be late or lost. Nor while
  // another host holds the desktop: no Stop here could end what a Renew would keep armed.
  const renewing = fresh && supervision !== null && supervision !== renewEnded && !external && !stopping && !leaving;
  // Nor after it: leaving sends its Stop from outside this bar, and counts as one pressed here.
  useEffect(() => {
    if (leaving && supervision !== null) {
      setRenewEnded(supervision);
    }
  }, [leaving, supervision]);
  // Keyed by what is renewed, not by the snapshot: the host's events change the snapshot many
  // times a second, and a timer started again each time would never fire.
  useEffect(() => {
    if (!renewing || !hostId || !bootId) {
      return;
    }
    let live = true;
    const timer = setInterval(() => {
      bridge.request({ op: "desktopSuperviseRenew", expected_host_id: hostId, expected_boot_id: bootId, ttl_ms: SUPERVISE_TTL_MS }, connectionGen).then(
        (answer) => {
          // Disarmed, disconnected, on another host or gone meanwhile: a late answer is dropped.
          if (!live) {
            return;
          }
          if (answer.kind === "desktopLeaseStatus") {
            now.current.onSnapshot(answer.snapshot);
          } else {
            // Stopped, lapsed, or armed from another window: the host says which in its events, and is not asked again.
            setRenewEnded(supervision);
          }
        },
        // Not reached: the link says so itself, and the host disarms when it hears nothing.
        () => undefined,
      );
    }, SUPERVISE_RENEW_MS);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [bridge, renewing, supervision, hostId, bootId, connectionGen]);

  const holder = snapshot?.holder ?? null;
  const clock = useNow(fresh && holder !== null && !external);

  if (!showsDesktopControlBar({ supported, computerUseConsensFlow, snapshot, priorTargets })) {
    return null;
  }

  const arm = async () => {
    if (!pinned || !hostId || !bootId) {
      return;
    }
    setArming(true);
    setNote(null);
    let refusal: string | null = null;
    try {
      const answer = await bridge.request({ op: "desktopSuperviseArm", expected_host_id: hostId, expected_boot_id: bootId, ttl_ms: SUPERVISE_TTL_MS }, connectionGen);
      if (!stillOn(hostId, bootId)) {
        return;
      }
      if (answer.kind === "desktopLeaseStatus") {
        onSnapshot(answer.snapshot);
      } else {
        refusal = answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
      }
    } catch (error) {
      refusal = error instanceof Error ? error.message : String(error);
    } finally {
      if (now.current.here) {
        setArming(false);
      }
    }
    if (refusal !== null && stillOn(hostId, bootId)) {
      setNote({ tone: "warn", words: `Not armed: ${refusal}`, at: markOf(now.current.snapshot) });
    }
  };

  const stop = async () => {
    if (!pinned || !hostId || !bootId) {
      return;
    }
    setStopping(true);
    setNote(null);
    // Before the Stop goes out, and whatever it comes to.
    if (supervision !== null) {
      setRenewEnded(supervision);
    }
    const result = await stopDesktop(bridge, hostId, bootId, { connectionGen, requireConnectionGen });
    if (now.current.here) {
      setStopping(false);
    }
    // The window is on another machine now: what is shown there is not this answer's.
    if (!stillOn(hostId, bootId)) {
      return;
    }
    if (result.snapshot) {
      onSnapshot(result.snapshot);
    }
    if (result.stop === "confirmed") {
      onSaid?.(`Desktop control stopped on ${hostLabel}.`);
    } else if (result.stop === "cleanupFailed") {
      setNote({ tone: "danger", words: `Cleanup failed — desktop control blocked until reconciled on ${hostLabel}.`, at: markOf(result.snapshot ?? null), blocksArm: true });
    } else {
      setNote({
        tone: "danger",
        words: `Stop was not confirmed by ${hostLabel}: ${result.why}. Desktop control may still be going on there.`,
        at: markOf(result.snapshot ?? now.current.snapshot),
      });
    }
  };

  const state: DesktopBarState = stopping ? "stopping" : desktopBarState(snapshot, connected, confirmed);
  const noteNow = note !== null && note.at === markOf(snapshot) ? note : null;
  const blocked = state === "cleanupFailed";
  const canArm =
    snapshot !== null && !snapshot.armed && !snapshot.cleanupPending && snapshot.state !== "stopping" && snapshot.state !== "externalBusy" && snapshot.state !== "cleanupFailed";
  const canStop = desktopControlLive(snapshot);
  // Why nothing can be sent from here, said on the button that would send it.
  const unpinned = pinned ? null : identified ? "This window has not been told which connection it is on" : "This host did not say which host and boot it is";
  // The host's own words for the lease, where they add something: while an agent has the desktop
  // they only say again what the line does ("running semantic"), and of another host they are the note.
  const detail = fresh && !external && state !== "running" && state !== "held" ? snapshot.detail : undefined;
  const means = holder === null ? MEANS[state] : undefined;
  // This host's own line: not drawn where the bar is only there for a machine that was left.
  const ownLine = supported && (computerUseConsensFlow || desktopLeaseActive(snapshot));

  const notes: Array<Pick<Note, "tone" | "words">> = [
    ...(noteNow ? [noteNow] : []),
    // Said by the lease itself, for as long as it is so: not again where a Stop just said it.
    ...(blocked && !noteNow?.blocksArm ? [{ tone: "danger" as const, words: `Cleanup failed — desktop control blocked until reconciled on ${hostLabel}.` }] : []),
    ...(state === "unconfirmed"
      ? [{ tone: "warn" as const, words: `Connection to ${hostLabel} was lost while desktop control was live. Its state is unconfirmed until ${hostLabel} is reached again; nothing is armed again by itself.` }]
      : []),
    ...(state === "externalBusy" && snapshot !== null
      ? [{ tone: "warn" as const, words: `This host cannot take the desktop: ${externalOwner(snapshot)}. Nothing can be armed or stopped from here until it is free.` }]
      : []),
  ];

  return (
    <section className="desktop-bar" aria-label="Desktop control">
      {ownLine ? (
        <div className="desktop-bar-line" data-state={state} data-tone={STATES[state].tone}>
          {/* What is said wraps under itself; the buttons keep the end of the line. */}
          <div className="desktop-bar-said">
            <strong className="desktop-bar-target">
              <Icon paths={SCREEN} />
              {desktopTargetLabel(isRemote, hostLabel, snapshot?.sessionLabel)}
            </strong>
            <span role="status">
              <StatePill state={state} />
            </span>
            {holder && external ? (
              // Never drawn as this host's holder: no task, mode or time left that a Stop here could end.
              <dl className="desktop-bar-facts" aria-label="Owner on another host">
                <div>
                  <dt>Owner</dt>
                  <dd>
                    {holder.hostLabel} · {holder.projectSlug} / @{holder.member}
                  </dd>
                </div>
              </dl>
            ) : holder ? (
              <dl className="desktop-bar-facts" aria-label={fresh ? "Holder" : "Last known holder"}>
                <div>
                  <dt>{fresh ? "Holder" : "Last known"}</dt>
                  <dd>
                    {holder.projectSlug} / @{holder.member}
                  </dd>
                </div>
                {holder.taskId ? (
                  <div>
                    <dt>Task</dt>
                    <dd>{holder.taskId}</dd>
                  </div>
                ) : null}
                {holder.actionMode ? (
                  <div>
                    <dt>Mode</dt>
                    <dd>{holder.actionMode}</dd>
                  </div>
                ) : null}
                {/* Counted here, and not announced: it changes every second. */}
                {fresh ? (
                  <div aria-live="off">
                    <dt>Expires in</dt>
                    <dd className="desktop-bar-expiry">{remaining(holder.expiresAtMs, clock)}</dd>
                  </div>
                ) : null}
              </dl>
            ) : null}
            {snapshot !== null && snapshot.queue.length > 0 ? (
              <span className="desktop-bar-queue" title={snapshot.queue.map((one) => `${one.projectSlug} / @${one.member}${one.taskId ? ` (${one.taskId})` : ""}`).join("\n")}>
                +{snapshot.queue.length} queued
              </span>
            ) : null}
            {means || detail ? (
              <span className="desktop-bar-means">
                {means}
                {detail ? <span className="desktop-bar-detail"> ({detail})</span> : null}
              </span>
            ) : null}
          </div>
          <span className="desktop-bar-actions">
            {canArm ? (
              <button
                type="button"
                className="quiet-button desktop-bar-arm"
                disabled={!fresh || !pinned || arming || stopping || noteNow?.blocksArm === true}
                title={unpinned === null ? undefined : `${unpinned}, so it cannot be armed from here.`}
                onClick={() => void arm()}
              >
                {arming ? "Arming…" : snapshot?.stopLatched ? "Re-arm desktop" : "Arm desktop"}
              </button>
            ) : null}
            {canStop ? (
              <button
                type="button"
                className="danger-button desktop-bar-stop"
                disabled={!connected || !pinned || stopping}
                title={unpinned === null ? undefined : `${unpinned}, so it cannot be stopped from here.`}
                onClick={() => void stop()}
              >
                {stopping ? "Stopping…" : "Stop desktop"}
              </button>
            ) : null}
          </span>
        </div>
      ) : null}
      {(ownLine ? notes : []).map((one) => (
        <p key={one.words} className="desktop-bar-note" data-tone={one.tone} role="alert">
          {one.words}
        </p>
      ))}
      {priorTargets.map((left) => (
        <p key={left.id} className="desktop-bar-note desktop-bar-prior" data-tone={left.result.stop === "confirmed" ? "warn" : "danger"} role="alert">
          <span>
            <strong>You left {left.target}.</strong>{" "}
            {left.result.stop === "confirmed"
              ? "Desktop control was live there, and was stopped before you left."
              : left.result.stop === "cleanupFailed"
                ? "Stop reached it, but cleanup failed — desktop control stays blocked there until reconciled."
                : `Its Stop was not confirmed (${left.result.why}). Desktop control may still be going on there: check on that machine.`}
          </span>
          <button type="button" className="quiet-button" onClick={() => onDismissPriorTarget?.(left.id)}>
            Dismiss
          </button>
        </p>
      ))}
    </section>
  );
}
