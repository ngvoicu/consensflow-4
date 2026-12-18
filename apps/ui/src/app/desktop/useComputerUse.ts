import { useEffect, useRef, useState } from "react";
import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { Bridge } from "../../host/bridge";
import {
  autoRestoreTerminalRefusal,
  type ComputerUseAct,
  computerUseAct,
  type ComputerUseBlocker,
  computerUseBlocker,
  type ComputerUseState,
  computerUseState,
  type DesktopConnection,
  desktopConnectionKnown,
  isSnapshotOlder,
  type PriorTargetWarning,
  RECOVERY_INITIAL_MS,
  RECOVERY_MAX_MS,
  showsComputerUse,
  stopDesktop,
  SUPERVISE_RENEW_MS,
  SUPERVISE_TTL_MS,
} from "./desktopLease";

export { RECOVERY_INITIAL_MS, RECOVERY_MAX_MS };

/**
 * How long Enable and Disable wait after the control was pressed, or changed what it does: a Stop
 * pressed again and again never becomes an Enable, nor a double press on Enable a Disable. Each
 * press in that time starts the wait again. Stop waits for nothing.
 */
export const SETTLE_MS = 600;

/**
 * With the shell's connection the window is on ({@link DesktopConnection}): every control is
 * pinned to it too, and none is sent while a shell is there that has not told it.
 */
export interface ComputerUseProps extends DesktopConnection {
  bridge: Bridge;
  /** The host and boot the window is connected to: every control is pinned to both, and none is sent without them. */
  hostId?: string | undefined;
  bootId?: string | undefined;
  /** The machine as the machine selector names it: "Local", or the remote machine's name. */
  hostLabel: string;
  /** Whether the host is reached: connected, and its heartbeat not lost (`desktopReached`). */
  connected: boolean;
  /** Whether the host knows Computer Use. */
  supported: boolean;
  /** Whether the window is leaving this machine, and stops its desktop first: nothing is renewed on it meanwhile. */
  leaving?: boolean | undefined;
  /** Whether Computer Use is set to ConsensFlow on this host: its control is then there to enable it from. */
  computerUseConsensFlow: boolean;
  snapshot: DesktopLeaseSnapshot | null;
  /** Whether `snapshot` was told on the reach as it now is. One from before a drop or a lost heartbeat is not. */
  confirmed?: boolean | undefined;
  /** Machines left with Computer Use live on them, each said until it is dismissed. */
  priorTargets?: readonly PriorTargetWarning[] | undefined;
  onDismissPriorTarget?: ((id: number) => void) | undefined;
  /** Told of each snapshot the host answers a control with. It is the caller that keeps the newest. */
  onSnapshot: (next: DesktopLeaseSnapshot) => void;
  onSaid?: ((note: string) => void) | undefined;
}

/** Something out of the ordinary about Computer Use, on this host or on one that was left: a line under the command bar. */
export interface ComputerUseWarning {
  id: string;
  tone: "warn" | "danger";
  /** What happened and on which machine, said first. */
  lead: string;
  /** What follows it: why, in the host's words or the link's, and what it means for the machine. */
  words: string;
  /** Takes the line away, where it is the person's to take away: not while what it says of still stands. */
  onDismiss?: () => void;
}

/** Computer Use on the host the window is on: what its one control shows and does, and what is said under the command bar. */
export interface ComputerUse {
  /** Whether the host's control is in the command bar ({@link showsComputerUse}). */
  shown: boolean;
  state: ComputerUseState;
  /** Specific OS blocker while `state === "recovering"`, or `null` when waiting for connection/supervision. */
  blocker: ComputerUseBlocker | null;
  /** What a press does, going by the lease. */
  act: ComputerUseAct | null;
  /** The press that was sent and is not answered. */
  busy: ComputerUseAct | null;
  /** Whether a press is taken now. */
  ready: boolean;
  /** Why none is, where there is a reason to tell. */
  why: string | null;
  /** The lease as last told, for who holds the desktop and who waits. */
  snapshot: DesktopLeaseSnapshot | null;
  /** Whether the host is currently reached (`desktopReached`). */
  connected: boolean;
  /** Whether `snapshot` is the host's word on the reach as it now is: a holder it names is otherwise the last known. */
  fresh: boolean;
  /** The host's own words for why the lease is as it is, where they add something. */
  said: string | undefined;
  hostLabel: string;
  press: () => void;
  warnings: ComputerUseWarning[];
}

/** Said of something this window did, until the lease changes (or stays visible while live after an unconfirmed Stop). */
interface Note extends Pick<ComputerUseWarning, "tone" | "lead" | "words"> {
  /** The lease it was said of: a newer one takes it away unless `stickyWhileLive` holds. */
  at: string;
  /** Whether enabling is held back while it stands: a Stop the host did not complete. */
  blocksEnable?: boolean;
  /** Keeps an unconfirmed Stop/Disable warning visible on this `(hostId:bootId)` while the host still reports armed/enabled/live control. */
  stickyWhileLive?: string;
}

/** A lease at one revision: what a note said here was said of. */
const markOf = (snapshot: DesktopLeaseSnapshot | null) => (snapshot === null ? "" : `${snapshot.bootId}:${snapshot.controllerEpoch}:${snapshot.stateRevision}`);

const cleanupFailed = (hostLabel: string) => ({
  tone: "danger" as const,
  lead: `Computer Use cleanup failed on ${hostLabel}.`,
  words: "It stays blocked there until the host has reconciled it.",
});

/** What is said of a machine that was left, by what its Stop came to. */
function leftWarning(left: PriorTargetWarning): Pick<ComputerUseWarning, "tone" | "lead" | "words"> {
  const lead = `You left ${left.host}.`;
  switch (left.result.stop) {
    case "confirmed":
      return { tone: "warn", lead, words: "Computer Use was on there, and was stopped before you left." };
    case "cleanupFailed":
      return { tone: "danger", lead, words: "Stop reached it, but cleanup failed: Computer Use stays blocked there until the host has reconciled it." };
    case "persistFailed":
      return {
        tone: "warn",
        lead,
        words: `Computer Use stopped there, but the disabled setting was not saved (${left.result.why}). It may turn back on if that host restarts.`,
      };
    default:
      return { tone: "danger", lead, words: `Its Stop was not confirmed (${left.result.why}). Computer Use may still be going on there: check on that machine.` };
  }
}

/**
 * The host's Computer Use, as the window supervises it (`[BCU-09]`): the state its one control
 * shows, the press that enables, disables or stops it, and what is out of the ordinary. It is the
 * same across all projects of a host.
 *
 * While Computer Use is enabled, the window renews its supervision every second: the host
 * disables it by itself when it stops hearing from the window. Nothing is renewed, and nothing
 * shown as enabled, on a snapshot from before a dropped connection or a lost heartbeat, and
 * nothing is ever enabled again without the person. Once a Stop was sent for it, pressed here or
 * sent as the window leaves the machine, what was enabled is never renewed again, whatever the
 * Stop came to: one that is late, lost or refused is not outlasted by a Renew, and the host
 * disables it by itself. Only enabling anew is renewed again.
 *
 * A desktop another host holds is that host's: no Stop is offered for it, and nothing is renewed
 * meanwhile, so what was enabled here lapses at the host and is the person's to enable again once
 * the desktop is free.
 *
 * Every control carries the host and boot it was pressed for, and the shell's connection it was
 * pressed on. None is sent before all three are known. An answer that comes after the window has
 * gone to another machine is dropped.
 */
export function useComputerUse({
  bridge,
  hostId,
  bootId,
  connectionGen,
  requireConnectionGen,
  hostLabel,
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
}: ComputerUseProps): ComputerUse {
  const [busy, setBusy] = useState<ComputerUseAct | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  /**
   * What was enabled (host, boot and controller epoch) that this window renews no more: the host
   * refused to, or a Stop was sent for it. Enabling anew is a new controller epoch, so another.
   */
  const [renewEnded, setRenewEnded] = useState<string | null>(null);
  /** Snapshot mark on which `auto_restore: true` hit a non-retryable refusal and must stop retrying. */
  const [haltedAt, setHaltedAt] = useState<string | null>(null);
  /** Latest retryable `auto_restore: true` refusal recorded for blocker/tooltip display until recovered or snapshot changes. */
  const [recoveryNote, setRecoveryNote] = useState<{ at: string; why: string; fromHost: boolean } | null>(null);

  // What an answer is checked against when it lands: the window may be on another machine by then.
  const now = useRef({ hostId, bootId, leaving, snapshot, onSnapshot, here: true });
  now.current = { ...now.current, hostId, bootId, leaving, snapshot, onSnapshot };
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
  const target = hostId && bootId ? `${hostId}:${bootId}` : null;

  // Counts each confirmed reach on a pinned connection so late answers from an earlier reach/connection are dropped.
  const reachKey = connected && confirmed && pinned ? `${hostId}:${bootId}:${connectionGen ?? ""}` : null;
  const prevReachKey = useRef<string | null>(null);
  const reachSeq = useRef(0);
  if (reachKey !== prevReachKey.current) {
    prevReachKey.current = reachKey;
    if (reachKey !== null) {
      reachSeq.current += 1;
    }
  }

  // Manual Stop/Disable (or departing the machine) immediately suppresses auto-restore and renewal
  // on the current `(hostId, bootId)`. Suppression is NEVER lifted merely because a newer armed
  // epoch arrives (which can come from a pre-Stop in-flight `auto_restore: true` after a Disable
  // transport failure!): only an explicit `enable()` press in this window or switching to another
  // `(hostId, bootId)` clears suppression.
  const [suppressedTarget, setSuppressedTarget] = useState<string | null>(null);
  const suppressedTargetRef = useRef<string | null>(null);
  const stopSeq = useRef(0);
  const prevTarget = useRef<string | null>(target);
  if (prevTarget.current !== target) {
    prevTarget.current = target;
    suppressedTargetRef.current = null;
    if (suppressedTarget !== null) {
      setSuppressedTarget(null);
    }
  }
  const isSuppressed = target !== null && suppressedTarget === target;
  const isTargetSuppressedNow = (atTarget: string) => suppressedTargetRef.current === atTarget;

  /** Re-reads authoritative lease state from the host, dropping the reply if host/boot/reach changed or Stop ran. */
  const refreshStatus = (forHost: string, forBoot: string, atReach: number, atStop: number, tell: (next: DesktopLeaseSnapshot) => void) => {
    void bridge
      .request({ op: "desktopLeaseStatus" })
      .then((answer) => {
        if (
          answer.kind === "desktopLeaseStatus" &&
          stillOn(forHost, forBoot) &&
          reachSeq.current === atReach &&
          stopSeq.current === atStop &&
          !isTargetSuppressedNow(`${forHost}:${forBoot}`) &&
          !now.current.leaving
        ) {
          tell(answer.snapshot);
        }
      })
      .catch(() => undefined);
  };

  // Held by another host: the holder named is that host's, and so is how long it keeps the desktop.
  const external = snapshot?.state === "externalBusy";
  /** What is enabled on the host the window is on, by the lease: its host, boot and controller epoch. */
  const supervision =
    pinned && snapshot !== null && snapshot.armed && snapshot.hostId === hostId && snapshot.bootId === bootId ? `${hostId}:${bootId}:${snapshot.controllerEpoch}` : null;
  /** A Stop of this control's is on its way, pressed as Stop or as Disable. */
  const ending = busy === "stop" || busy === "disable";
  // Not while a Stop is on its way, this control's or the one sent as the window leaves: a Renew
  // after it would keep enabled what the Stop is to end, should the Stop be late or lost. Nor while
  // another host holds the desktop: no Stop here could end what a Renew would keep enabled.
  const renewing = fresh && supervision !== null && supervision !== renewEnded && !external && !ending && !leaving && !isSuppressed;
  // Nor after it: leaving sends its Stop from outside this control, and counts as one pressed here.
  useEffect(() => {
    if (leaving && target !== null && (supervision !== null || snapshot?.enabled)) {
      stopSeq.current += 1;
      suppressedTargetRef.current = target;
      setSuppressedTarget(target);
      if (supervision !== null) {
        setRenewEnded(supervision);
      }
    }
  }, [leaving, target, supervision, snapshot?.enabled]);
  // Keyed by what is renewed, not by the snapshot: the host's events change the snapshot many
  // times a second, and a timer started again each time would never fire.
  useEffect(() => {
    if (!renewing || !hostId || !bootId) {
      return;
    }
    let live = true;
    let inFlight = false;
    const atReach = reachSeq.current;
    const atStop = stopSeq.current;
    const atTarget = `${hostId}:${bootId}`;

    const sendRenew = () => {
      if (!live || inFlight || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving) {
        return;
      }
      inFlight = true;
      const tell = now.current.onSnapshot;
      const persistedEnabled = now.current.snapshot?.enabled === true;
      bridge.request({ op: "desktopSuperviseRenew", expected_host_id: hostId, expected_boot_id: bootId, ttl_ms: SUPERVISE_TTL_MS }, connectionGen).then(
        (answer) => {
          inFlight = false;
          // Disabled, disconnected, on another host or gone meanwhile: a late answer is dropped.
          if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || reachSeq.current !== atReach || !stillOn(hostId, bootId)) {
            return;
          }
          if (answer.kind === "desktopLeaseStatus") {
            tell(answer.snapshot);
          } else {
            // Stopped, lapsed, or enabled from another window: stop renewing this epoch, and when
            // Computer Use is persisted-enabled, re-read authoritative lease state to enter recovery.
            setRenewEnded(supervision);
            if (persistedEnabled || now.current.snapshot?.enabled === true) {
              refreshStatus(hostId, bootId, atReach, atStop, tell);
            }
          }
        },
        // Not reached: when persisted-enabled, check lease status so a missed broadcast after backgrounding transitions cleanly.
        () => {
          inFlight = false;
          if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || reachSeq.current !== atReach || !stillOn(hostId, bootId)) {
            return;
          }
          if (persistedEnabled || now.current.snapshot?.enabled === true) {
            refreshStatus(hostId, bootId, atReach, atStop, tell);
          }
        },
      );
    };

    const timer = setInterval(sendRenew, SUPERVISE_RENEW_MS);
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        sendRenew();
      }
    };
    const onFocus = () => sendRenew();
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onFocus);
    return () => {
      live = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onFocus);
    };
  }, [bridge, renewing, supervision, hostId, bootId, connectionGen]);

  const snapshotMark = markOf(snapshot);
  const canRecover =
    fresh &&
    pinned &&
    snapshot.hostId === hostId &&
    snapshot.bootId === bootId &&
    snapshot.enabled === true &&
    !snapshot.armed &&
    !snapshot.stopLatched &&
    snapshot.state !== "stoppedLatched" &&
    !snapshot.cleanupPending &&
    snapshot.state !== "cleanupFailed" &&
    snapshot.state !== "externalBusy" &&
    snapshot.state !== "stopping" &&
    busy === null &&
    !leaving &&
    !isSuppressed &&
    haltedAt !== snapshotMark;

  const recoverKey = canRecover && hostId && bootId ? `${hostId}:${bootId}:${connectionGen ?? ""}:${reachSeq.current}` : null;
  const wakeRecoveryRef = useRef<(() => void) | null>(null);
  const lastWakeMarkRef = useRef<string | null>(null);

  useEffect(() => {
    if (!recoverKey || !hostId || !bootId) {
      wakeRecoveryRef.current = null;
      lastWakeMarkRef.current = null;
      return;
    }
    let live = true;
    let inFlight = false;
    let wakeQueued = false;
    let failures = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const atReach = reachSeq.current;
    const atStop = stopSeq.current;
    const atTarget = `${hostId}:${bootId}`;

    if (now.current.snapshot?.recoveryNeeded) {
      lastWakeMarkRef.current = markOf(now.current.snapshot);
    }

    const scheduleNext = () => {
      if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving) {
        return;
      }
      if (wakeQueued) {
        wakeQueued = false;
        failures = 0;
        attempt();
        return;
      }
      failures += 1;
      const delay = Math.min(RECOVERY_INITIAL_MS * 2 ** (failures - 1), RECOVERY_MAX_MS);
      clearTimeout(timer);
      timer = setTimeout(attempt, delay);
    };

    const attempt = () => {
      clearTimeout(timer);
      timer = undefined;
      if (!live || inFlight || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving || reachSeq.current !== atReach || !stillOn(hostId, bootId)) {
        return;
      }
      inFlight = true;
      wakeQueued = false;
      const tell = now.current.onSnapshot;
      const askedAt = markOf(now.current.snapshot);

      bridge
        .request(
          {
            op: "desktopSuperviseArm",
            expected_host_id: hostId,
            expected_boot_id: bootId,
            ttl_ms: SUPERVISE_TTL_MS,
            auto_restore: true,
          },
          connectionGen,
        )
        .then(
          (answer) => {
            inFlight = false;
            if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving || reachSeq.current !== atReach || !stillOn(hostId, bootId)) {
              return;
            }
            if (answer.kind === "desktopLeaseStatus") {
              const stale = isSnapshotOlder(now.current.snapshot, answer.snapshot);
              if (!stale) {
                if (answer.snapshot.armed) {
                  failures = 0;
                }
                setRecoveryNote(null);
                tell(answer.snapshot);
              }
              // Keep a fallback retry scheduled until React commits a non-recovering state (which
              // flips `canRecover` to `false` and cancels this timer in effect cleanup). Even if
              // a newer disarmed epoch and a stale armed response land in the same React batch
              // before `now.current.snapshot` updates, recovery cannot stall — and any queued wake
              // dispatches immediately inside `scheduleNext()`.
              scheduleNext();
              return;
            }
            const code = answer.kind === "error" ? answer.code : undefined;
            const message = answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
            if (autoRestoreTerminalRefusal(code, message)) {
              setRecoveryNote(null);
              setHaltedAt(markOf(now.current.snapshot) || askedAt);
              refreshStatus(hostId, bootId, atReach, atStop, tell);
              return;
            }
            if (answer.kind === "error") {
              setRecoveryNote({ at: markOf(now.current.snapshot) || askedAt, why: message, fromHost: true });
            }
            scheduleNext();
          },
          (error) => {
            inFlight = false;
            if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving || reachSeq.current !== atReach || !stillOn(hostId, bootId)) {
              return;
            }
            const message = error instanceof Error ? error.message : String(error);
            if (computerUseBlocker(message) !== null) {
              setRecoveryNote({ at: markOf(now.current.snapshot) || askedAt, why: message, fromHost: false });
            }
            scheduleNext();
          },
        );
    };

    const wake = () => {
      if (!live || stopSeq.current !== atStop || isTargetSuppressedNow(atTarget) || now.current.leaving) {
        return;
      }
      failures = 0;
      if (inFlight) {
        wakeQueued = true;
        return;
      }
      attempt();
    };

    wakeRecoveryRef.current = wake;
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        wake();
      }
    };
    const onWakeEvent = () => wake();

    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onWakeEvent);
    window.addEventListener("online", onWakeEvent);

    attempt();

    return () => {
      live = false;
      wakeRecoveryRef.current = null;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onWakeEvent);
      window.removeEventListener("online", onWakeEvent);
    };
  }, [bridge, recoverKey, hostId, bootId, connectionGen]);

  useEffect(() => {
    if (!recoverKey || !snapshot) {
      return;
    }
    if (!snapshot.recoveryNeeded) {
      lastWakeMarkRef.current = null;
      return;
    }
    const mark = markOf(snapshot);
    if (lastWakeMarkRef.current !== mark) {
      lastWakeMarkRef.current = mark;
      wakeRecoveryRef.current?.();
    }
  }, [recoverKey, snapshot]);

  const act = computerUseAct(snapshot);
  // Enable and Disable wait out a control that was just pressed, or just flipped between enabling and ending control.
  const [settling, setSettling] = useState(false);
  const settleTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const settle = () => {
    setSettling(true);
    clearTimeout(settleTimer.current);
    settleTimer.current = setTimeout(() => setSettling(false), SETTLE_MS);
  };
  useEffect(() => () => clearTimeout(settleTimer.current), []);
  const actWas = useRef(act);
  useEffect(() => {
    if (actWas.current !== null && act !== null && (actWas.current === "enable") !== (act === "enable")) {
      settle();
    }
    actWas.current = act;
  }, [act]);

  const enable = async () => {
    if (!hostId || !bootId) {
      return;
    }
    const atReach = reachSeq.current;
    const atStop = stopSeq.current;
    const tell = onSnapshot;
    suppressedTargetRef.current = null;
    setSuppressedTarget(null);
    setHaltedAt(null);
    setRecoveryNote(null);
    setBusy("enable");
    setNote(null);
    let refusal: string | null = null;
    try {
      const answer = await bridge.request({ op: "desktopSuperviseArm", expected_host_id: hostId, expected_boot_id: bootId, ttl_ms: SUPERVISE_TTL_MS }, connectionGen);
      if (!stillOn(hostId, bootId) || reachSeq.current !== atReach || stopSeq.current !== atStop) {
        return;
      }
      if (answer.kind === "desktopLeaseStatus") {
        tell(answer.snapshot);
      } else {
        refusal = answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
      }
    } catch (error) {
      refusal = error instanceof Error ? error.message : String(error);
    } finally {
      if (now.current.here) {
        setBusy(null);
      }
    }
    if (refusal !== null && stillOn(hostId, bootId) && reachSeq.current === atReach && stopSeq.current === atStop) {
      setNote({ tone: "warn", lead: `Computer Use was not enabled on ${hostLabel}:`, words: refusal, at: markOf(now.current.snapshot) });
    }
  };

  /** One Stop: what Disable sends while Computer Use is only enabled, and Stop while an agent has the desktop. */
  const end = async (how: "stop" | "disable") => {
    if (!hostId || !bootId) {
      return;
    }
    ++stopSeq.current;
    const atTarget = `${hostId}:${bootId}`;
    suppressedTargetRef.current = atTarget;
    setSuppressedTarget(atTarget);
    setRecoveryNote(null);
    setBusy(how);
    setNote(null);
    // Before the Stop goes out, and whatever it comes to.
    if (supervision !== null) {
      setRenewEnded(supervision);
    }
    const result = await stopDesktop(bridge, hostId, bootId, { connectionGen, requireConnectionGen });
    if (now.current.here) {
      setBusy(null);
    }
    // The window is on another machine now: what is shown there is not this answer's.
    if (!stillOn(hostId, bootId)) {
      return;
    }
    if (result.snapshot) {
      onSnapshot(result.snapshot);
    }
    if (result.stop === "confirmed") {
      onSaid?.(`Computer Use ${how === "stop" ? "stopped" : "disabled"} on ${hostLabel}.`);
    } else if (result.stop === "cleanupFailed") {
      setNote({ ...cleanupFailed(hostLabel), at: markOf(result.snapshot ?? null), blocksEnable: true });
    } else if (result.stop === "persistFailed") {
      setNote({
        tone: "warn",
        lead: `Computer Use stopped on ${hostLabel}, but the disabled setting was not saved:`,
        words: `${result.why}. Control is off now, but it may revert to enabled if ${hostLabel} restarts.`,
        at: markOf(result.snapshot ?? now.current.snapshot),
      });
    } else {
      setNote({
        tone: "danger",
        lead: `${how === "stop" ? "Stop" : "Disable"} was not confirmed by ${hostLabel}:`,
        words: `${result.why}. Computer Use may still be going on there.`,
        at: markOf(result.snapshot ?? now.current.snapshot),
        stickyWhileLive: atTarget,
      });
    }
  };

  const shown = showsComputerUse({ supported, computerUseConsensFlow, snapshot });
  const state: ComputerUseState = ending ? "stopping" : computerUseState(snapshot, connected, confirmed);
  const recoveryNoteNow = recoveryNote !== null && recoveryNote.at === snapshotMark ? recoveryNote : null;
  const blocker: ComputerUseBlocker | null =
    state === "recovering" ? (computerUseBlocker(recoveryNoteNow?.why) ?? computerUseBlocker(snapshot?.detail)) : null;
  const noteNow =
    note !== null &&
    (note.at === snapshotMark ||
      (note.stickyWhileLive !== undefined &&
        note.stickyWhileLive === target &&
        snapshot !== null &&
        (snapshot.armed ||
          Boolean(snapshot.enabled) ||
          snapshot.holder !== null ||
          snapshot.state === "held" ||
          snapshot.state === "running" ||
          snapshot.state === "stopping")))
      ? note
      : null;
  // Why nothing can be sent from here, said on the control that would send it.
  const unpinned = pinned ? null : identified ? "This window has not been told which connection it is on" : "This host did not say which host and boot it is";
  const blocked = "It cannot be enabled until the host has reconciled its cleanup.";
  /** Why no press is taken now. What ends control waits for less than what enables it: only for a host that is reached, and a control that can be pinned. */
  const why = (() => {
    if (busy !== null) {
      return "Waiting for the host to answer.";
    }
    if (!connected) {
      return `Not connected to ${hostLabel}.`;
    }
    if (act === "stop" || act === "disable") {
      return unpinned === null ? null : `${unpinned}, so it cannot be stopped from here.`;
    }
    if (!fresh) {
      return `Checking Computer Use on ${hostLabel}.`;
    }
    if (act === null) {
      return external ? "It cannot be enabled or stopped from here until the desktop is free." : blocked;
    }
    if (unpinned !== null) {
      return `${unpinned}, so it cannot be enabled from here.`;
    }
    return noteNow?.blocksEnable ? blocked : null;
  })();

  const press = () => {
    if (act === null || why !== null) {
      return;
    }
    if (act === "stop") {
      void end("stop");
      return;
    }
    const hurried = settling;
    settle();
    if (!hurried) {
      void (act === "enable" ? enable() : end("disable"));
    }
  };

  // The host's own words for the lease, where they add something: while an agent has the desktop
  // they only say again what the control does ("running semantic"), and of another host they are the warning.
  const detail = state === "recovering" && recoveryNoteNow?.fromHost ? recoveryNoteNow.why : snapshot?.detail;
  const said = fresh && !external && state !== "running" && state !== "held" ? detail : undefined;
  const hostSaid = said ? ` The host says: ${said}.` : "";

  const warnings: ComputerUseWarning[] = [];
  // Of this host: not said where only a machine that was left is.
  if (shown) {
    if (noteNow) {
      // A Stop the host did not complete stands until the lease changes: enabling waits for that.
      warnings.push({ id: "said", tone: noteNow.tone, lead: noteNow.lead, words: noteNow.words, ...(noteNow.blocksEnable ? {} : { onDismiss: () => setNote(null) }) });
    }
    // Said by the lease itself, for as long as it is so: not again where a Stop just said it.
    if (state === "cleanupFailed" && !noteNow?.blocksEnable) {
      const failed = cleanupFailed(hostLabel);
      warnings.push({ id: "cleanupFailed", ...failed, words: `${failed.words}${hostSaid}` });
    }
    if (state === "unconfirmed") {
      warnings.push({
        id: "unconfirmed",
        tone: "warn",
        lead: `Connection to ${hostLabel} was lost while Computer Use was on.`,
        words: snapshot?.enabled
          ? `Its state is unconfirmed until ${hostLabel} is reached again; active control pauses while disconnected and never replays interrupted input.`
          : `Its state is unconfirmed until ${hostLabel} is reached again; nothing is enabled again by itself.`,
      });
    }
    if (state === "externalBusy" && snapshot !== null) {
      // The holder the host names is the other host's: its owner, never this host's to stop.
      const { holder, detail } = snapshot;
      const owner = holder ? `Owner: ${holder.hostLabel} · ${holder.projectSlug} / @${holder.member}. ` : "";
      const told = detail ? `The host says: ${detail}. ` : holder ? "" : "Its owner is unknown. ";
      warnings.push({
        id: "externalBusy",
        tone: "warn",
        lead: `Another host holds the desktop of ${hostLabel}.`,
        words: `${owner}${told}Computer Use cannot be enabled or stopped from here until it is free.`,
      });
    }
  }
  // Of a machine that was left: said whatever the one now selected can do, reached or not.
  for (const left of priorTargets) {
    warnings.push({ id: `left-${left.id}`, ...leftWarning(left), onDismiss: () => onDismissPriorTarget?.(left.id) });
  }

  return {
    shown,
    state,
    blocker,
    act,
    busy,
    ready: why === null && act !== null && !(settling && act !== "stop"),
    why,
    snapshot,
    connected,
    fresh,
    said,
    hostLabel,
    press,
    warnings,
  };
}
