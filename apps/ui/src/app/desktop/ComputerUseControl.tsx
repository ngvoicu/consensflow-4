import { useEffect, useId, useState } from "react";
import { Icon } from "../parts";
import type { ComputerUseAct } from "./desktopLease";
import type { ComputerUse } from "./useComputerUse";
import "../../styles/desktop.css";

/** What a press does, in a word, and the same while it is under way. */
const VERBS: Record<ComputerUseAct, string> = { enable: "Enable", disable: "Disable", stop: "Stop" };
const UNDER_WAY: Record<ComputerUseAct, string> = { enable: "Enabling…", disable: "Disabling…", stop: "Stopping…" };

/** A screen on its stand, a pointer on it once agents may use it, and a square for Stop: told apart by shape, not by colour alone. */
const SCREEN = ["M4 5h16a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1Z", "M9 20h6", "M12 16v4"] as const;
const GLYPHS: Record<ComputerUseAct, readonly string[]> = {
  enable: SCREEN,
  disable: [...SCREEN, "M10 8l4.6 2-1.9.7-.7 1.9Z"],
  stop: ["M7 7h10v10H7Z"],
};

/** The state in a few words: read out when it changes, and the first line of what the control explains. */
function statusOf({ state, fresh }: ComputerUse, holder: string | null): string {
  switch (state) {
    case "checking":
      return "Checking Computer Use";
    case "disconnected":
      return "Computer Use is not reached";
    case "unconfirmed":
      return holder ? `Computer Use is unconfirmed, last in use by ${holder}` : "Computer Use is unconfirmed";
    case "cleanupFailed":
      return "Computer Use is blocked";
    case "externalBusy":
      return "Another host holds this desktop";
    case "stopping":
      return "Computer Use is stopping";
    case "running":
    case "held":
      return holder && fresh ? `Computer Use is in use by ${holder}` : "Computer Use is in use";
    case "enabled":
      return "Computer Use is on";
    case "stopped":
    case "off":
      return "Computer Use is off";
  }
}

/**
 * What Computer Use lets agents do on the machine, and what a press on the control does about it.
 * Without an `act` only the first: the host has not said how things stand, or nothing is the window's to do.
 */
function meaningOf(act: ComputerUseAct | null, where: string, holder: string | null): string {
  switch (act) {
    case "enable":
      return `Enabling lets agents in every project on ${where} control its apps, mouse and keyboard. It turns off by itself when this window closes or loses the host.`;
    case "disable":
      return `Agents in every project on ${where} can control its apps, mouse and keyboard. Disable turns that off.`;
    case "stop":
      return `${holder ?? "An agent"} can control the apps, mouse and keyboard of ${where}. Stop ends that at once, and turns Computer Use off for every project.`;
    case null:
      return `Computer Use lets agents in every project on ${where} control its apps, mouse and keyboard.`;
  }
}

/**
 * The host's Computer Use in the command bar, beside the machine selector that says which host
 * (`[BCU-09]`): one button, named for what a press does. Enable lets agents take control of the
 * machine, Disable ends that while none has, and Stop ends it at once while one does, with who
 * that is beside it. What it means for the machine is explained on hover and on keyboard focus.
 *
 * The button stays in reach of the keyboard while a press is not taken, so the explanation, and
 * why nothing can be pressed, can still be read.
 *
 * Draws nothing while the host has nothing to enable ({@link ComputerUse.shown}).
 */
export function ComputerUseControl({ use, isRemote }: { use: ComputerUse; isRemote: boolean }) {
  const tipId = useId();
  // The explanation is put away by Escape (whether focused or only hovered) and by a press,
  // until the pointer or the keyboard comes back to the control.
  const [hushed, setHushed] = useState(false);
  const [hovered, setHovered] = useState(false);
  useEffect(() => {
    if (!use.shown || !hovered || hushed) {
      return;
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setHushed(true);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [hovered, hushed]);
  if (!use.shown) {
    return null;
  }

  const { act, busy, snapshot, state } = use;
  const where = isRemote ? use.hostLabel : "this computer";
  const ending = act === "stop" || act === "disable";
  // Another host's holder is never said as this host's.
  const held = state === "externalBusy" ? null : (snapshot?.holder ?? null);
  const holder = held ? `${held.projectSlug} / @${held.member}` : null;
  const queue = snapshot?.queue ?? [];
  // What the host is already stopping is said as that, and can still be pressed to stop.
  const stopping = busy === null && act === "stop" && snapshot?.state === "stopping";
  const [verb, what] = busy ? [UNDER_WAY[busy]] : stopping ? [UNDER_WAY.stop] : ending ? [VERBS[act], " Computer Use"] : state === "checking" ? ["Checking…"] : [VERBS.enable, " Computer Use"];
  // Lit only on the host's word as it now stands: what was told before a drop is not shown as on or in use.
  const look = !use.fresh ? "off" : act === "stop" ? "active" : act === "disable" ? "on" : "off";
  const tone = state === "cleanupFailed" ? "danger" : state === "unconfirmed" || state === "externalBusy" ? "warn" : undefined;
  const status = statusOf(use, holder);
  const facts = [held?.taskId ? `Task ${held.taskId}` : null, held?.actionMode ?? null, queue.length > 0 ? `${queue.length} waiting: ${queue.map((one) => `${one.projectSlug} / @${one.member}`).join(", ")}` : null].filter(Boolean);

  return (
    <div
      className="computer-use"
      data-state={state}
      data-look={look}
      data-tone={tone}
      data-tip={hushed ? "hushed" : undefined}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => {
        setHovered(false);
        setHushed(false);
      }}
      onBlur={() => setHushed(false)}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          setHushed(true);
        }
      }}
    >
      <button
        type="button"
        className="quiet-button computer-use-button"
        aria-describedby={tipId}
        aria-disabled={use.ready ? undefined : "true"}
        aria-busy={busy ? "true" : undefined}
        onClick={() => {
          setHushed(true);
          use.press();
        }}
      >
        <Icon paths={GLYPHS[act ?? "enable"]} />
        <span className="computer-use-label">
          {verb}
          {what ? <span className="computer-use-what">{what}</span> : null}
        </span>
        {act === "stop" && holder && use.fresh ? <span className="computer-use-holder">{holder}</span> : null}
      </button>
      {/* Read out when the state changes: the explanation is only read on the button. */}
      <span className="visually-hidden" role="status">
        {status}
      </span>
      <div className="computer-use-tip" id={tipId} role="tooltip">
        <strong>{status}</strong>
        <span>{meaningOf(use.fresh ? act : null, where, holder)}</span>
        {facts.length > 0 ? <span className="computer-use-tip-facts">{facts.join(" · ")}</span> : null}
        {use.why && !busy ? <span className="computer-use-tip-why">{use.why}</span> : null}
        {use.said ? <span className="computer-use-tip-said">The host says: {use.said}</span> : null}
      </div>
    </div>
  );
}
