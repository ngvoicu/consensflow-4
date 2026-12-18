import { useState } from "react";
import type { DesktopLeaseSnapshot } from "../../bindings/DesktopLeaseSnapshot";
import type { Bridge } from "../../host/bridge";

export interface DesktopControlBarProps {
  bridge: Bridge;
  hostId?: string | undefined;
  bootId?: string | undefined;
  hostLabel: string;
  isRemote: boolean;
  connected: boolean;
  supported: boolean;
  snapshot: DesktopLeaseSnapshot | null;
  onSnapshot: (next: DesktopLeaseSnapshot | null) => void;
  onSaid?: ((note: string) => void) | undefined;
}

/**
 * Top-level host Desktop Control supervision & immediate Stop bar (`[BCU-09]` — Stream A seam).
 *
 * Returns `null` whenever the active host has no Computer Use capability or the lease is idle and
 * unarmed, keeping the workspace chrome completely untouched until desktop control is active.
 */
export function DesktopControlBar({
  bridge,
  hostId,
  bootId,
  hostLabel,
  connected,
  supported,
  snapshot,
  onSnapshot,
  onSaid,
}: DesktopControlBarProps) {
  const [stopping, setStopping] = useState(false);

  const isQuiet =
    !supported ||
    snapshot === null ||
    (snapshot.state === "idle" &&
      !snapshot.armed &&
      !snapshot.stopLatched &&
      !snapshot.cleanupPending &&
      snapshot.holder === null &&
      snapshot.queue.length === 0);

  if (isQuiet) {
    return null;
  }

  const target = snapshot.sessionLabel ? `Desktop · ${hostLabel} · ${snapshot.sessionLabel}` : `Desktop · ${hostLabel}`;

  const stopNow = async () => {
    setStopping(true);
    try {
      const answer = await bridge.request({
        op: "desktopLeaseForceStop",
        ...(hostId ? { expected_host_id: hostId } : {}),
        ...(bootId ? { expected_boot_id: bootId } : {}),
      });
      if (answer.kind === "desktopStopAck") {
        onSnapshot(answer.snapshot);
        onSaid?.(
          answer.completed
            ? `Desktop control stopped on ${hostLabel}.`
            : `Stop received on ${hostLabel}; awaiting cleanup confirmation.`,
        );
      } else if (answer.kind === "error") {
        onSaid?.(answer.message);
      }
    } catch (err) {
      onSaid?.(err instanceof Error ? err.message : String(err));
    } finally {
      setStopping(false);
    }
  };

  return (
    <div className="shell-banners" role="region" aria-label="Desktop control">
      <div className="desktop-control-bar">
        <strong>{target}</strong>
        <span>State: {snapshot.state}</span>
        {snapshot.holder ? (
          <span>
            Holder: {snapshot.holder.projectSlug} / @{snapshot.holder.member}
            {snapshot.holder.taskId ? ` (${snapshot.holder.taskId})` : ""}
          </span>
        ) : null}
        {snapshot.queue.length > 0 ? <span>Queue: {snapshot.queue.length}</span> : null}
        <button type="button" className="quiet-button" disabled={!connected || stopping} onClick={() => void stopNow()}>
          {stopping ? "Stopping…" : "Stop desktop"}
        </button>
      </div>
    </div>
  );
}
