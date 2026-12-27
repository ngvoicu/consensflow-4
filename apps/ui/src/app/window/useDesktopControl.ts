import { useCallback, useEffect, useRef, useState } from "react";
import type { CapabilityMode } from "../../bindings/CapabilityMode";
import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { Link } from "../../host/link";
import { departDesktop, type DesktopLeaseTold, desktopLeaseTold, desktopReached, type PriorTargetWarning, useComputerUse } from "../desktop";
import { useLatest } from "../hooks";
import { type Host, useHostReach } from "./useHost";

export type DesktopControl = ReturnType<typeof useDesktopControl>;

/** Desktop control of the host the window is on: its Desktop Lease, its Computer Use, and the Stop sent as it is left. */
export function useDesktopControl({ link, host, onSaid }: { link: Link; host: Host; onSaid: (words: string) => void }) {
  const { sessionScope, since, info } = host;
  const canComputerUse = host.can.computerUse;
  const canHostCapabilities = host.can.hostCapabilities;
  // The host's Desktop Lease, and the reach it was told on: one from before a drop or a lost heartbeat is unconfirmed.
  const reach = useHostReach(host);
  const reachNow = useLatest(reach);
  // Desktop control goes out pinned to the shell's connection it was pressed on, as to its host
  // and boot. Where a shell is there, none goes out before it has told which connection that is.
  const connection = { connectionGen: host.connectionGen, requireConnectionGen: host.hasShell };
  const [lease, setLease] = useState<DesktopLeaseTold | null>(null);
  useEffect(() => {
    setLease(null);
  }, [sessionScope]);
  const hostId = info?.hostId;
  const bootId = info?.bootId;
  /**
   * Takes a snapshot the host told on the reach it was asked for, or listened for, on: never one
   * that lands on a later reach or while the host is not reached, never one that does not name
   * the host and boot the window is on, and never one older than what is held.
   */
  const tell = useCallback(
    (next: DesktopLeaseSnapshot) => {
      if (reach === null || reach !== reachNow.current || !hostId || !bootId || next.hostId !== hostId || next.bootId !== bootId) {
        return;
      }
      setLease((was) => desktopLeaseTold(was, next, reach));
    },
    [reach, reachNow, hostId, bootId],
  );
  // Asked for on each reach: a connection, events missed, a heartbeat back after it was lost.
  useEffect(() => {
    const off = link.onEvent((event) => {
      if (event.event === "desktopLeaseChanged") {
        tell(event.snapshot);
      }
    });
    let live = true;
    if (reach !== null && canComputerUse) {
      void link
        .request({ op: "desktopLeaseStatus" })
        .then((answer) => {
          if (live && answer.kind === "desktopLeaseStatus") {
            tell(answer.snapshot);
          }
        })
        .catch(() => undefined);
    }
    return () => {
      live = false;
      off();
    };
  }, [link, sessionScope, reach, canComputerUse, tell]);

  // What Computer Use is set to on this host: ConsensFlow puts its control in the command bar, to enable it from.
  // Read once the host is reached. Settings tells of each answer the host gives it there after.
  const [mode, setMode] = useState<CapabilityMode | null>(null);
  useEffect(() => {
    setMode(null);
  }, [sessionScope]);
  useEffect(() => {
    if (since === null || !canComputerUse || !canHostCapabilities) {
      return;
    }
    let live = true;
    void link
      .request({ op: "hostCapabilitiesGet" })
      .then((answer) => {
        if (live && answer.kind === "hostCapabilities") {
          setMode(answer.view.settings.computerUse);
        }
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [link, sessionScope, since, canComputerUse, canHostCapabilities]);

  // Machines left with Computer Use live on them. Kept on the machine come to, until dismissed.
  const [priorTargets, setPriorTargets] = useState<PriorTargetWarning[]>([]);
  const priorTargetIds = useRef(0);
  const snapshot = lease?.snapshot ?? null;
  // The host's Computer Use: its control in the command bar, and under the bar only what is out of the ordinary.
  const computerUse = useComputerUse({
    bridge: link,
    hostId: info?.hostId ?? host.latched.hostId,
    bootId: info?.bootId ?? host.latched.bootId,
    ...connection,
    hostLabel: host.label,
    connected: reach !== null,
    supported: canComputerUse,
    leaving: host.leaving,
    computerUseConsensFlow: mode === "consensflow",
    snapshot,
    confirmed: lease !== null && lease.reach === reach,
    priorTargets,
    onDismissPriorTarget: (id) => setPriorTargets((list) => list.filter((one) => one.id !== id)),
    onSnapshot: tell,
    onSaid,
  });

  // The desktop this window is on, as it is at a press: a machine may be left from a dialog drawn earlier.
  const here = useLatest({ connection, snapshot, host: host.label, tell });
  /** Stops desktop control live on the machine about to be left (`departDesktop`). `null` where there was nothing to stop. */
  const depart = async () => {
    const at = here.current;
    const departure = await departDesktop(link, at.snapshot, desktopReached(link.state()), at.connection);
    if (departure?.first.snapshot) {
      at.tell(departure.first.snapshot);
    }
    return departure && { ...departure, host: at.host };
  };
  /** The machine is left: its lease is no longer held here, and what its Stop came to is said until dismissed. */
  const departed = (departure: Awaited<ReturnType<typeof depart>>) => {
    setLease(null);
    if (!departure) return;
    const id = ++priorTargetIds.current;
    setPriorTargets((list) => [...list, { id, host: departure.host, result: departure.first }]);
    // An answer that comes after the machine is left only changes what is said of it.
    void departure.late?.then((result) => setPriorTargets((list) => list.map((one) => (one.id === id ? { ...one, result } : one))));
  };

  return { computerUse, setMode, depart, departed };
}
