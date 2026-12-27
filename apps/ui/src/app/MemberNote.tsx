import { useSyncExternalStore } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { MoveWords } from "./words";

// Which notes were dismissed this session, shared by every place a note is shown: dismissed on
// the board's row, it goes from the terminal card's head in the same moment (`R5`). Kept in
// `sessionStorage` per pane, and here as well for when that storage cannot be written.
const dismissed = new Map<string, string>();
const listeners = new Set<() => void>();
let dismissals = 0;

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

/** A note is dismissed for the pane it is of: the next one shows it again. */
const keyOf = (what: "note" | "launchWarning", member: MemberView) => `cf4.${what}.dismissed.${member.paneId ?? `@${member.name}`}`;

function dismissedNote(key: string): string | null {
  try {
    if (globalThis.sessionStorage) {
      const stored = globalThis.sessionStorage.getItem(key);
      if (stored !== null) return stored;
    }
  } catch {
    // Unavailable storage: what was dismissed here is still known.
  }
  return dismissed.get(key) ?? null;
}

function dismiss(key: string, note: string): void {
  try {
    if (!globalThis.sessionStorage) throw new Error("no session storage");
    globalThis.sessionStorage.setItem(key, note);
  } catch {
    dismissed.set(key, note);
  }
  dismissals += 1;
  for (const listener of listeners) listener();
}

/** What was dismissed under a key, told again as any note is dismissed. */
function useDismissedNote(): typeof dismissedNote {
  const count = () => dismissals;
  useSyncExternalStore(subscribe, count, count);
  return dismissedNote;
}

/** A note the person can dismiss, on a board row or in a terminal card's head. */
export function DismissibleNote({ text, tone, label, onDismiss }: { text: string; tone?: MoveWords["tone"] | "warn"; label: string; onDismiss: () => void }) {
  const bad = tone === "bad";
  return (
    <span className={bad ? "row-note terminal-note" : "row-note"} role={bad ? "alert" : "note"} data-tone={tone}>
      <span className="row-note-text">{text}</span>
      <button type="button" className="note-dismiss" aria-label={label} title="Dismiss note" onClick={onDismiss}>
        ×
      </button>
    </span>
  );
}

/**
 * Subtle dismissible callout for a running terminal (e.g. session resumed fresh or child
 * commands stopped before restart). A dismissal holds for that pane and that note (`CCB-22`).
 */
export function MemberNote({ member }: { member: MemberView }) {
  const key = keyOf("note", member);
  const note = member.note;
  if (useDismissedNote()(key) === note || !note) {
    return null;
  }
  return <DismissibleNote text={note} label={`Dismiss note for @${member.name}`} onDismiss={() => dismiss(key, note)} />;
}

/** Tells of a member whether its terminal has a launch warning the person did not dismiss. */
export function useUnreadLaunchWarning(): (member: MemberView) => boolean {
  const dismissedAt = useDismissedNote();
  return (member) => member.launchWarning !== undefined && dismissedAt(keyOf("launchWarning", member)) !== member.launchWarning;
}

/**
 * In a terminal's head, the host's own words on what that terminal was launched without and what to
 * do about it. The terminal stays so until it is restarted: dismissed, the words leave the mark.
 */
export function LaunchWarning({ member, title }: { member: MemberView; title: string }) {
  const unread = useUnreadLaunchWarning();
  const warning = member.launchWarning;
  if (warning === undefined) {
    return null;
  }
  return unread(member) ? (
    <DismissibleNote text={warning} tone="warn" label={`Dismiss launch warning for ${title}`} onDismiss={() => dismiss(keyOf("launchWarning", member), warning)} />
  ) : (
    <LaunchWarningMark warning={warning} className="terminal-note" />
  );
}

/** A launch warning in two words where there is no room for it whole: that is in its tip, and read out. */
export function LaunchWarningMark({ warning, className }: { warning: string | undefined; className: string }) {
  if (warning === undefined) {
    return null;
  }
  return (
    <span className={className}>
      <span className="launch-warning" title={warning}>
        Launch warning
      </span>
      <span className="visually-hidden">: {warning}</span>
    </span>
  );
}
