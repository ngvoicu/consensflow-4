// What the host's CF4 browser waits for its owner to do, and the way to it: said and named the
// same in For You and in the browser's own panel.

import { type ReactNode, useEffect, useState } from "react";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";

/** The states in which the window is open, but agents cannot use it until its owner does something. */
export type OwnerStep = Extract<BrowserAuthState, "awaitingSetup" | "awaitingAllow" | "disconnected">;

const STEPS: Record<OwnerStep, { lead: (hostLabel: string) => string; words: ReactNode }> = {
  awaitingSetup: {
    lead: (hostLabel) => `Set up the CF4 browser on ${hostLabel}, once.`,
    words: "Follow the four steps in the window with the violet frame. Change this setting only there, never in your own Chrome.",
  },
  awaitingAllow: {
    lead: (hostLabel) => `Let agents use the CF4 browser on ${hostLabel}.`,
    words: (
      <>
        Chrome asks “Allow remote debugging?” in the window with the violet frame. Click <strong>Allow</strong>. It asks once each time this browser starts, and again when you choose Connect. Refuse it at any other time.
      </>
    ),
  },
  disconnected: {
    lead: (hostLabel) => `The CF4 browser on ${hostLabel} is open, but agents cannot use it.`,
    words: "Connect makes Chrome ask once more.",
  },
};

/** What the owner has to do in this state, or `null` where it is nothing. */
export function ownerStepOf(state: BrowserAuthState | null | undefined): OwnerStep | null {
  return state === "awaitingSetup" || state === "awaitingAllow" || state === "disconnected" ? state : null;
}

export function OwnerStepWords({ step, hostLabel }: { step: OwnerStep; hostLabel: string }) {
  const { lead, words } = STEPS[step];
  return (
    <>
      <strong>{lead(hostLabel)}</strong> {words}
    </>
  );
}

/** What pressing `browserAuthOpen`'s button does in each state, and what it says meanwhile. */
const OPENS: Record<BrowserAuthState, { label: string; busy: string }> = {
  idle: { label: "Open browser", busy: "Opening…" },
  stopped: { label: "Open browser", busy: "Opening…" },
  starting: { label: "Show browser", busy: "Opening…" },
  awaitingSetup: { label: "Show browser", busy: "Opening…" },
  awaitingAllow: { label: "Show browser", busy: "Opening…" },
  ready: { label: "Show browser", busy: "Opening…" },
  disconnected: { label: "Connect", busy: "Connecting…" },
};

export function openLabel(state: BrowserAuthState | null | undefined, busy: boolean): string {
  const { label, busy: meanwhile } = OPENS[state ?? "idle"];
  return busy ? meanwhile : label;
}

/** Where Chrome keeps the switch that setup turns on. A page cannot link to it: the address is pasted. */
const SETUP_ADDRESS = "chrome://inspect/#remote-debugging";
const COPIED_MS = 2000;

/** Copies the address of the first setup step, and says that it did. */
export function CopySetupAddress() {
  const [outcome, setOutcome] = useState<"copied" | "failed" | null>(null);
  useEffect(() => {
    if (outcome !== "copied") {
      return;
    }
    const timer = window.setTimeout(() => setOutcome(null), COPIED_MS);
    return () => window.clearTimeout(timer);
  }, [outcome]);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(SETUP_ADDRESS);
      setOutcome("copied");
    } catch {
      setOutcome("failed");
    }
  };
  return (
    <>
      <button type="button" className="quiet-button" title={SETUP_ADDRESS} onClick={() => void copy()}>
        {outcome === "copied" ? "Copied" : "Copy address"}
      </button>
      <span className="visually-hidden" role="status">
        {outcome === "copied" ? "Address copied" : ""}
      </span>
      {outcome === "failed" ? (
        <span className="owner-step-uncopied" role="alert">
          Could not copy to the clipboard. Select the address to copy it yourself: <code>{SETUP_ADDRESS}</code>
        </span>
      ) : null}
    </>
  );
}
