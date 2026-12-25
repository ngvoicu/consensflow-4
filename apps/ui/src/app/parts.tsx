// Small pieces the screens share.

import { type ReactNode, useEffect, useRef } from "react";
import type { Lamp as LampState, Shortfall } from "./words";

/** What a tab shows, as it is tied to that tab: its own id, the tab's, and whether another is looked at. */
export interface TabPanel {
  id: string;
  labelledBy: string;
  hidden: boolean;
}

/** A member's lamp: decorative status dot paired with visible text. */
export function Lamp({ state }: { state: LampState }) {
  return <span className="lamp" data-state={state} aria-hidden="true" />;
}

/** How a task came out, said only when that was short of a success: a success has no badge. */
export function OutcomeBadge({ outcome }: { outcome: Shortfall | null }) {
  return outcome ? (
    <span className="outcome-badge" data-outcome={outcome}>
      <span className="visually-hidden">Outcome: </span>
      {outcome === "partial" ? "Partial" : "Blocked"}
    </span>
  ) : null;
}

/** Line icons, as path data on a 24-unit grid. */
export const ICONS = {
  show: ["M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12Z", "M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z"],
  hide: ["M3 3l18 18", "M10.6 5.1A10.4 10.4 0 0 1 12 5c6.4 0 10 7 10 7a17.6 17.6 0 0 1-2.2 3.2", "M6.6 6.6C3.8 8.5 2 12 2 12s3.6 7 10 7a9.7 9.7 0 0 0 5.4-1.6", "M9.9 9.9a3 3 0 0 0 4.2 4.2"],
  stack: ["M4 11h16a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1Z", "M5 7.5h14", "M7 4h10"],
  fold: ["M9 6l6 6-6 6"],
  plus: ["M12 5v14", "M5 12h14"],
  remove: ["M4 7h16", "M9 7V4h6v3", "M6 7l1 13h10l1-13", "M10 11v6", "M14 11v6"],
  // What is done with a project from its card: a stop square, a play triangle, a box, a box given back.
  close: ["M6 6h12a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1Z"],
  resume: ["M7 5l12 7-12 7V5Z"],
  archive: ["M3 4h18v4H3Z", "M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8", "M10 12h4"],
  restore: ["M3 4h18v4H3Z", "M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8", "M12 17v-6", "M9.5 13.5 12 11l2.5 2.5"],
  routine: ["M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0Z", "M12 7v5l3.5 2"],
  info: ["M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0Z", "M12 16v-4", "M12 8h.01"],
  gear: [
    "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2Z",
    "M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
  ],
} as const;

/** A line icon, hidden from assistive technology: the button it is on says what it is. */
export function Icon({ paths }: { paths: readonly string[] }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      {paths.map((d) => (
        <path key={d} d={d} />
      ))}
    </svg>
  );
}

/**
 * A button drawn as an icon: `tip` shows beside it on hover and keyboard focus. `busy` says its
 * own act is under way: it cannot be pressed again, and is announced as busy.
 */
export function IconButton({
  paths,
  tip,
  label,
  onClick,
  disabled = false,
  busy = false,
  className,
}: {
  paths: readonly string[];
  tip: string;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  busy?: boolean;
  className?: string;
}) {
  return (
    <button
      type="button"
      className={className ? `icon-button ${className}` : "icon-button"}
      data-tip={tip}
      aria-label={label}
      aria-busy={busy || undefined}
      disabled={disabled || busy}
      onClick={onClick}
    >
      <Icon paths={paths} />
    </button>
  );
}

/**
 * The arrow on a panel's fold: it points the way the panel goes. Its name says what a press
 * does ("Hide Board", "Show Board"), and only that changes: no pressed state is said besides.
 */
export function FoldButton({ pressed, what, to, onClick }: { pressed: boolean; what: string; to: "left" | "right"; onClick: () => void }) {
  const action = `${pressed ? "Hide" : "Show"} ${what}`;
  return (
    <button type="button" className="fold-icon" aria-label={action} title={action} onClick={onClick}>
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
        <path d={to === "left" ? "M10 3 5 8l5 5" : "m6 3 5 5-5 5"} />
      </svg>
    </button>
  );
}

/**
 * A dialog over the window, the browser's own: it holds the keyboard while it is open, and
 * Esc closes it. Closed too by a press on what is behind it. Where `mayClose` is given it is
 * asked first, for either: `false` keeps the dialog open, and the dialog says why itself.
 */
export function Dialog({
  kind,
  labelledBy,
  onClose,
  mayClose,
  children,
}: {
  kind?: "settings" | "wide" | "history" | "specs" | "terminal" | "app-settings";
  labelledBy: string;
  onClose: () => void;
  mayClose?: (() => boolean) | undefined;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
    }
    // Not closed here when it goes: it goes with the page that drew it, and closing it would
    // say "closed" to that page a second time.
  }, []);
  const className =
    kind === "wide"
      ? "dialog-wide"
      : kind === "history"
        ? "history-viewer"
        : kind === "specs"
          ? "specs-viewer"
          : kind === "terminal"
            ? "login-terminal"
            : kind;
  return (
    <dialog
      ref={ref}
      className={className}
      aria-labelledby={labelledBy}
      // React hands a dialog's close on to the dialogs around it: only its own closes it.
      onClose={(event) => {
        const dialog = ref.current;
        if (event.target !== dialog) {
          return;
        }
        // A browser may close a dialog at Esc whatever `cancel` answered (Chrome does, when the
        // page was not clicked since): where it may not close yet it is shown again, not taken
        // as closed.
        if (mayClose && !mayClose()) {
          if (dialog && !dialog.open) {
            dialog.showModal();
          }
          return;
        }
        onClose();
      }}
      // Esc asks to close before it closes: held here while what is unsaved is asked about.
      onCancel={(event) => {
        if (event.target === ref.current && mayClose && !mayClose()) {
          event.preventDefault();
        }
      }}
      onMouseDown={(event) => {
        if (event.target === ref.current && (!mayClose || mayClose())) {
          onClose();
        }
      }}
    >
      {children}
    </dialog>
  );
}

export function Problem({ children }: { children: ReactNode }) {
  return (
    <p className="problem" role="alert">
      {children}
    </p>
  );
}
