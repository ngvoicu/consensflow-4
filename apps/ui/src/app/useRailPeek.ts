import { type PointerEvent as ReactPointerEvent, useCallback, useEffect, useRef, useState } from "react";

/** How long the pointer stays on a rail before its panel is peeked at: crossing the rail opens nothing. */
export const PEEK_DWELL_MS = 200;
/** Drawn over any peek, and closed by Escape before one is. */
const OVER_A_PEEK = 'dialog[open], [role="menu"]';
/** Where words are typed or chosen. A button or a checkbox keeps the keyboard after a press, and holds no peek. */
const FIELDS = 'textarea, select, input:not([type="checkbox"], [type="radio"])';

/** Whether a floating panel is in use with the pointer gone from it: a dialog is open, or words are being typed in the panel. */
export function inUse(panel: Element): boolean {
  const focused = document.activeElement;
  return document.querySelector("dialog[open]") !== null || (focused !== null && panel.contains(focused) && focused.matches(FIELDS));
}

/**
 * A peek at a folded panel from its rail: the panel floats beside the rail while the pointer is
 * over either, and the fold, the widths and what is kept of them stay as they are. Only a press
 * on the rail changes the fold.
 *
 * A peek opens when the pointer arrives on the rail, moves there and has stayed a moment
 * (`PEEK_DWELL_MS`): never by a touch, with a button held, or for a rail that came under a pointer
 * at rest. Ended by Escape, or with the panel folded under the pointer, it waits for the pointer
 * to leave the rail before it opens again.
 */
export function useRailPeek({
  folded,
  panel,
  holds,
  under,
}: {
  folded: boolean;
  /** Selects the floating panel inside the rail's element. */
  panel: string;
  /** Whether the open panel stays while the pointer is away from it. */
  holds?: (panel: Element) => boolean;
  /** Selects what is drawn over this peek and closes at Escape itself, while it has the keyboard. */
  under?: string;
}) {
  const rail = useRef<HTMLElement>(null);
  const [shown, setShown] = useState(false);
  const open = folded && shown;
  /** Where the pointer last moved. The rail and its floating panel are one element's. */
  const pointer = useRef<"rail" | "panel" | "away">("away");
  const dwell = useRef<number | undefined>(undefined);

  const stopDwell = useCallback(() => {
    window.clearTimeout(dwell.current);
    dwell.current = undefined;
  }, []);
  const hide = useCallback(() => {
    stopDwell();
    setShown(false);
  }, [stopDwell]);
  useEffect(() => stopDwell, [stopDwell]);
  useEffect(() => {
    if (!folded) hide();
  }, [folded, hide]);

  /** Whether the open panel is in use, and so stays with the pointer away. */
  const held = useCallback(() => {
    const floating = rail.current?.querySelector(panel);
    return Boolean(floating && holds?.(floating));
  }, [panel, holds]);
  /** Ends the peek until the pointer has left the rail. What is hidden cannot keep the keyboard: the rail's arrow takes it. */
  const dismiss = useCallback(() => {
    if (rail.current?.querySelector(panel)?.contains(document.activeElement)) {
      rail.current.querySelector<HTMLElement>(".fold-icon")?.focus();
    }
    hide();
  }, [panel, hide]);

  useEffect(() => {
    if (!open) return;
    const leftAlone = () => {
      if (pointer.current === "away" && !held()) hide();
    };
    // A leave is not always said: what was under the pointer may be gone from the page.
    const moved = (event: PointerEvent) => {
      if (event.buttons !== 0 || rail.current?.contains(event.target as Node)) return;
      pointer.current = "away";
      leftAlone();
    };
    // The keyboard has settled once it arrives somewhere, or leaves for nowhere.
    const refocused = (event: FocusEvent) => {
      if (event.type === "focusin" || event.relatedTarget === null) leftAlone();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || document.querySelector(OVER_A_PEEK)) return;
      if (under && event.target instanceof Element && event.target.closest(under)) return;
      // Hover leaves the keyboard where it was. Escape is not also sent there.
      event.preventDefault();
      event.stopPropagation();
      dismiss();
    };
    document.addEventListener("pointermove", moved, true);
    document.addEventListener("focusin", refocused);
    document.addEventListener("focusout", refocused);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointermove", moved, true);
      document.removeEventListener("focusin", refocused);
      document.removeEventListener("focusout", refocused);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open, under, held, hide, dismiss]);

  return {
    open,
    dismiss,
    /** For the element the rail and its floating panel share. */
    rail: {
      ref: rail,
      onPointerMove: (event: ReactPointerEvent) => {
        if (event.pointerType === "touch" || event.buttons !== 0) return;
        const arrived = pointer.current !== "rail";
        pointer.current = (event.target as Element).closest(panel) ? "panel" : "rail";
        if (!folded || shown || !arrived || pointer.current !== "rail" || dwell.current !== undefined) return;
        dwell.current = window.setTimeout(() => {
          dwell.current = undefined;
          setShown(true);
        }, PEEK_DWELL_MS);
      },
      onPointerLeave: (event: ReactPointerEvent) => {
        pointer.current = "away";
        // A drag, or the panel in use: the peek stays. One still waited for is called off.
        if (event.buttons !== 0 || (open && held())) {
          stopDwell();
        } else {
          hide();
        }
      },
    },
  };
}
