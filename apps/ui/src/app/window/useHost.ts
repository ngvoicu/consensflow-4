import { useCallback, useEffect, useState } from "react";
import type { Link } from "../../host/link";
import type { MachinesApi, MachinesState } from "../../host/machines";
import { PROTOCOL_VERSION } from "../../host/protocol";
import { desktopReached } from "../desktop/desktopLease";
import { useLatchedConnection, useLatest, useLinkState } from "../hooks";

/**
 * The host as it is reached for what must be sure (desktop control, a sign-in waited for): a
 * count that is one more each time the host is reached anew (a machine or a connection come to,
 * events missed, a heartbeat back after it was lost), and `null` while it is not reached, or is
 * not to be counted as reached (`live`). What the host told on an earlier reach is unconfirmed,
 * and an answer asked for on one is not taken on the next.
 */
export function useHostReach({ state, connection }: Pick<Host, "state" | "connection">, live = true): number | null {
  const of = live && state.kind === "connected" && desktopReached(state) ? `${connection}:${state.since}` : null;
  const [kept, setKept] = useState({ of, reach: 0 });
  let next = kept;
  if (kept.of !== of) {
    next = { of, reach: kept.reach + 1 };
    // Adjusted while rendering, as `useLatchedConnection` is: what is returned is already the new one.
    setKept(next);
  }
  return of === null ? null : next.reach;
}

/**
 * What stands for the shell's machines until it has told them: Local, on a connection not yet
 * known. Its `connectionGen` only keys what is read from the host: no desktop control is pinned to it.
 */
const MACHINES_NOT_TOLD: MachinesState = {
  activeMachineId: "local",
  connectionGen: 1,
  appVersion: "",
  minProtocol: PROTOCOL_VERSION,
  maxProtocol: PROTOCOL_VERSION,
  machines: [],
};

export type Host = ReturnType<typeof useHost>;

/** The host the window is on: the machine it runs on, and the connection to it. */
export function useHost(link: Link, api: MachinesApi | undefined) {
  const state = useLinkState(link);
  const [machines, setMachines] = useState(MACHINES_NOT_TOLD);
  // Whether the window is leaving the machine it is on, by a switch or by removing it.
  const [leaving, setLeaving] = useState(false);
  const [stagedUpdates, setStagedUpdates] = useState<Record<string, boolean>>({});
  const machineId = machines.activeMachineId;
  const profile = machineId === "local" ? null : machines.machines.find((m) => m.id === machineId) ?? null;
  /** One connection to one machine: what is read from its host is read afresh on another. */
  const connection = `${machineId}:${machines.connectionGen}`;
  // Kept through a brief drop, so terminals shown through it stay mounted and resume (`R1`).
  const latched = useLatchedConnection(state, connection);
  const sessionScope = `${connection}:${latched.hostId ?? ""}`;
  const latest = useLatest({ sessionScope, leaving });

  const refreshMachines = useCallback(async () => {
    if (!api) return;
    try {
      setMachines(await api.list());
    } catch {
      // Non-fatal: the switcher keeps Local until the registry loads. The connection stays not
      // told, so desktop control stays withheld: none is pinned to a guess.
    }
  }, [api]);
  useEffect(() => {
    void refreshMachines();
  }, [refreshMachines]);

  return {
    state,
    connected: state.kind === "connected",
    /** The host's own word on itself, while it is connected. */
    info: state.kind === "connected" ? state.host : undefined,
    since: state.kind === "connected" ? state.since : null,
    latched,
    connection,
    /** One host on one connection: what is kept of it goes when this changes. */
    sessionScope,
    /** A press or a delayed reply may precede the redraw for a different host. */
    isSessionCurrent: () => {
      const live = link.state();
      return latest.current.sessionScope === sessionScope && !latest.current.leaving &&
        live.kind === "connected" && live.host?.hostId === latched.hostId;
    },
    /** Whether a shell is there to switch machines. A browser's preview has none, and no connection to name. */
    hasShell: api !== undefined,
    machines,
    /** The shell's connection, once it has told which it is. */
    connectionGen: machines === MACHINES_NOT_TOLD ? undefined : machines.connectionGen,
    machineId,
    profile,
    label: profile ? profile.label : "Local",
    isRemote: machineId !== "local",
    /** Whether an update of the host was staged on this machine from here, and not activated since. */
    stagedUpdate: Boolean(stagedUpdates[machineId]),
    setStagedUpdate: (staged: boolean) => setStagedUpdates((was) => ({ ...was, [machineId]: staged })),
    leaving,
    setLeaving,
    setMachines,
    refreshMachines,
  };
}
