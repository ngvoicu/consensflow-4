// Top command-bar machine switcher showing active host (Local or saved remote SSH machine),
// OS badge, and honest connection status (`RM-14`).

import { useEffect, useRef, useState } from "react";
import type { LinkState } from "../host/link";
import { type MachineProfile, osBadge } from "../host/machines";

function formatLastSeen(lastSeenMs: number | null | undefined): string {
  if (!lastSeenMs) {
    return "";
  }
  const ageSec = Math.max(0, Math.round((Date.now() - lastSeenMs) / 1000));
  if (ageSec < 60) {
    return `${ageSec}s ago`;
  }
  const ageMin = Math.round(ageSec / 60);
  if (ageMin < 60) {
    return `${ageMin}m ago`;
  }
  return `${Math.round(ageMin / 60)}h ago`;
}

export interface MachineStatusBadge {
  tone: "ok" | "waiting" | "warn" | "bad";
  label: string;
}

export function deriveMachineStatus(
  state: LinkState,
  appVersion: string,
  stagedUpdate: boolean,
  isLocal = false,
): MachineStatusBadge {
  if (state.kind === "connecting") {
    return { tone: "waiting", label: "Connecting…" };
  }
  if (state.kind === "noHost") {
    if (state.reason === "terminal" && state.terminalCode === "protocolIncompatible") {
      return { tone: "bad", label: "Incompatible" };
    }
    if (state.reason === "terminal") {
      return { tone: "bad", label: "Auth / key needed" };
    }
    return { tone: "bad", label: "Offline" };
  }
  if (state.health?.status === "unreachable") {
    const ago = formatLastSeen(state.health.lastSeenMs);
    return { tone: "bad", label: ago ? `Unreachable (${ago})` : "Unreachable" };
  }
  if (state.health?.status === "degraded") {
    return { tone: "warn", label: "Degraded" };
  }
  if (stagedUpdate) {
    return { tone: "warn", label: "Update staged" };
  }
  if (appVersion && state.hostVersion && state.hostVersion !== appVersion) {
    return { tone: "warn", label: isLocal ? "Restart host" : "Update available" };
  }
  return { tone: "ok", label: "Connected" };
}

export function MachineSwitcher({
  activeMachineId,
  machines,
  linkState,
  appVersion,
  stagedUpdate,
  switching,
  onSelect,
  onAddMachine,
  onOpenSettings,
  onOpenUpdates,
  updateBadge,
}: {
  activeMachineId: string;
  machines: MachineProfile[];
  linkState: LinkState;
  appVersion: string;
  stagedUpdate?: boolean | undefined;
  switching?: boolean | undefined;
  onSelect: (machineId: string) => void;
  onAddMachine: () => void;
  onOpenSettings: () => void;
  /** Opens the window's Updates dialog; without it the menu has no "Check for updates…". */
  onOpenUpdates?: (() => void) | undefined;
  /** The Updates button's state (`available`, `ready`, `error`, `notice`), shown as a dot. */
  updateBadge?: string | null | undefined;
}) {
  const [open, setOpen] = useState(false);
  const boxRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onDown = (event: MouseEvent) => {
      if (boxRef.current && !boxRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const activeProfile = activeMachineId === "local" ? null : machines.find((m) => m.id === activeMachineId) ?? null;
  const label = activeProfile ? activeProfile.label : "Local";
  const detectedOs =
    linkState.kind === "connected" && linkState.host?.os
      ? osBadge(linkState.host.os)
      : activeProfile
        ? osBadge(activeProfile.lastOs)
        : "";
  const status = deriveMachineStatus(linkState, appVersion, Boolean(stagedUpdate), activeMachineId === "local");

  return (
    <div className="machine-switcher" ref={boxRef}>
      <button
        type="button"
        className="machine-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Active machine: ${label}`}
        // Its name and state in full: either is cut short where the bar has no room for it.
        title={`${label} · ${status.label}`}
        disabled={switching}
        onClick={() => setOpen((was) => !was)}
      >
        <span className="machine-dot" data-tone={status.tone} aria-hidden="true" />
        <span className="machine-label">{label}</span>
        {detectedOs ? <span className="machine-os">{detectedOs}</span> : null}
        <span className="machine-status" data-tone={status.tone}>
          {status.label}
        </span>
      </button>
      {open ? (
        <div className="machine-menu" role="menu" aria-label="Switch machine">
          <button
            type="button"
            role="menuitemradio"
            aria-checked={activeMachineId === "local"}
            className="machine-option"
            data-active={activeMachineId === "local" ? "true" : undefined}
            onClick={() => {
              setOpen(false);
              if (activeMachineId !== "local") {
                onSelect("local");
              }
            }}
          >
            <span className="machine-option-name">Local</span>
            <span className="machine-option-meta">This computer</span>
          </button>
          {machines.map((machine) => {
            const isActive = activeMachineId === machine.id;
            const os = osBadge(machine.lastOs);
            return (
              <button
                key={machine.id}
                type="button"
                role="menuitemradio"
                aria-checked={isActive}
                className="machine-option"
                data-active={isActive ? "true" : undefined}
                onClick={() => {
                  setOpen(false);
                  if (!isActive) {
                    onSelect(machine.id);
                  }
                }}
              >
                <span className="machine-option-name">
                  {machine.label}
                  {os ? <span className="machine-os">{os}</span> : null}
                </span>
                <span className="machine-option-meta">{machine.sshTarget}</span>
              </button>
            );
          })}
          <hr className="machine-menu-sep" />
          <button
            type="button"
            role="menuitem"
            className="machine-option"
            onClick={() => {
              setOpen(false);
              onAddMachine();
            }}
          >
            <span className="machine-option-name">+ Add machine…</span>
          </button>
          <button
            type="button"
            role="menuitem"
            className="machine-option"
            onClick={() => {
              setOpen(false);
              onOpenSettings();
            }}
          >
            <span className="machine-option-name">Machine settings…</span>
          </button>
          {onOpenUpdates ? (
            <button
              type="button"
              role="menuitem"
              className="machine-option"
              onClick={() => {
                setOpen(false);
                onOpenUpdates();
              }}
            >
              <span className="machine-option-name">
                Check for updates…
                {updateBadge ? <span className="updates-dot" data-update-state={updateBadge} aria-hidden="true" /> : null}
              </span>
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
