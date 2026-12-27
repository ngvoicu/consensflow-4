// The made-up host's desktop: its Desktop Lease, and the person's control of it.

import type { DesktopLeaseHolder } from "../bindings/DesktopLeaseHolder";
import type { DesktopLeaseSnapshot } from "../bindings/DesktopLeaseSnapshot";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";

/** The made-up host's identity: what it says in its Hello, and what every desktop control is pinned to. */
export const HOST_ID = "made-up";
export const BOOT_ID = "made-up";
type DesktopControl = Extract<HostRequest, { op: "desktopSuperviseArm" | "desktopSuperviseRenew" | "desktopLeaseForceStop" }>;
const leaseRefused = (message: string): HostResponse => ({ kind: "error", code: "lease-failed", message });

/** An agent of the made-up project on the host's desktop, a task in hand. */
export const DESKTOP_HOLDER: DesktopLeaseHolder = {
  hostId: HOST_ID,
  hostLabel: "demo",
  projectId: 1,
  projectSlug: "pantry",
  member: "w1",
  taskId: "T-4",
  actionMode: "semantic",
  acquiredAtMs: Date.now(),
  expiresAtMs: Date.now() + 60_000,
};

export interface DesktopSeed {
  /** What its Desktop Lease says from the start: another host on its desktop, say. */
  desktopLease?: Partial<DesktopLeaseSnapshot>;
  /** Optional refusal returned for automatic `auto_restore: true` attempts so recovering/locked previews stay visible. */
  autoRestoreRefusal?: string;
}

export class FixtureDesktop {
  private lease: DesktopLeaseSnapshot;
  private readonly autoRestoreRefusal: string | undefined;

  constructor(
    seed: DesktopSeed,
    private readonly tell: (event: HostEvent) => void,
  ) {
    this.autoRestoreRefusal = seed.autoRestoreRefusal;
    const seeded = seed.desktopLease ?? {};
    this.lease = {
      hostId: HOST_ID,
      bootId: BOOT_ID,
      controllerEpoch: 0,
      stateRevision: 0,
      state: "idle",
      enabled: seeded.enabled ?? Boolean(seeded.armed && !seeded.stopLatched && seeded.state !== "externalBusy" && !seeded.cleanupPending),
      armed: false,
      stopLatched: false,
      cleanupPending: false,
      holder: null,
      queue: [],
      ...seeded,
    };
  }

  answer(request: DesktopControl | Extract<HostRequest, { op: "desktopLeaseStatus" }>): HostResponse {
    switch (request.op) {
      case "desktopLeaseStatus":
        return { kind: "desktopLeaseStatus", snapshot: this.lease };
      case "desktopSuperviseArm": {
        const refused = this.unpinned(request);
        if (refused) {
          return refused;
        }
        if (this.lease.cleanupPending || this.lease.state === "cleanupFailed") {
          return leaseRefused("desktop cleanup is still pending; control is blocked until reconciled");
        }
        if (this.lease.state === "externalBusy") {
          return leaseRefused("desktop is held by another host on this physical session");
        }
        if (this.lease.state === "stopping") {
          return leaseRefused("desktop teardown is currently in progress");
        }
        if (request.auto_restore) {
          if (this.lease.stopLatched || this.lease.state === "stoppedLatched") {
            return leaseRefused("desktop control is stop-latched until explicitly re-armed by the person");
          }
          if (!this.lease.enabled) {
            return leaseRefused("desktop control is not enabled on this host");
          }
          if (this.autoRestoreRefusal !== undefined) {
            return leaseRefused(this.autoRestoreRefusal);
          }
          return {
            kind: "desktopLeaseStatus",
            snapshot: this.become({ state: this.lease.holder ? this.lease.state : "idle", enabled: true, armed: true }),
          };
        }
        // Explicit Enable persists `enabled: true` and clears a Stop's latch: only the person does either.
        return { kind: "desktopLeaseStatus", snapshot: this.become({ state: "idle", enabled: true, armed: true, stopLatched: false }) };
      }
      case "desktopSuperviseRenew":
        // Renewing never arms: what was stopped, or never armed, stays so.
        return (
          this.unpinned(request) ??
          (this.lease.stopLatched
            ? leaseRefused("desktop control is stop-latched until explicitly re-armed by the person")
            : this.lease.armed
              ? { kind: "desktopLeaseStatus", snapshot: this.lease }
              : leaseRefused("desktop supervision is not armed on this host"))
        );
      case "desktopLeaseForceStop": {
        const refused = this.unpinned(request);
        if (refused) {
          return refused;
        }
        if (this.lease.state === "externalBusy") {
          // Another host's desktop: this one disarms and clears local `enabled`, and neither latches nor says it stopped what is not its own.
          const { detail } = this.lease;
          const snapshot = this.become({ enabled: false, armed: false, queue: [], ...(detail === undefined ? {} : { detail }) });
          return { kind: "desktopStopAck", received: true, completed: false, snapshot };
        }
        const snapshot = this.become({ state: "stoppedLatched", enabled: false, armed: false, stopLatched: true, holder: null, queue: [], detail: "stopped by person" });
        return { kind: "desktopStopAck", received: true, completed: true, snapshot };
      }
    }
  }

  /**
   * Why a desktop control is refused before it is looked at: it names another host or boot, or
   * none. The host itself lets one that names none through; the made-up one does not, so a
   * window that forgets to pin is told at once.
   */
  private unpinned(request: DesktopControl): HostResponse | null {
    const { hostId, bootId } = this.lease;
    const why =
      !request.expected_host_id || !request.expected_boot_id
        ? "the control names no host and boot"
        : request.expected_host_id !== hostId
          ? `expected host_id ${request.expected_host_id}, active host is ${hostId}`
          : request.expected_boot_id !== bootId
            ? `expected boot_id ${request.expected_boot_id}, active boot is ${bootId}`
            : null;
    return why === null ? null : { kind: "error", code: "scope-mismatch", message: `desktop host identity mismatch: ${why}` };
  }

  /** The lease as it becomes, one revision on and under a new controller epoch, said to every listener as the host says it. */
  private become(change: Partial<DesktopLeaseSnapshot>): DesktopLeaseSnapshot {
    // What the last change was for is not said of this one.
    const { detail: _, recoveryNeeded: __, ...was } = this.lease;
    const snapshot: DesktopLeaseSnapshot = { ...was, ...change, controllerEpoch: was.controllerEpoch + 1, stateRevision: was.stateRevision + 1 };
    this.lease = snapshot;
    this.tell({ event: "desktopLeaseChanged", snapshot });
    return snapshot;
  }
}
