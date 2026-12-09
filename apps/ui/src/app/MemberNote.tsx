import { useSyncExternalStore } from "react";
import type { MemberView } from "../bindings/MemberView";

// Which notes were dismissed this session, shared by every place a note is shown: dismissed on
// the board's row, it goes from the terminal card's head in the same moment (`R5`). Kept in
// `sessionStorage` per pane, and here as well for when that storage cannot be written.
const dismissed = new Map<string, string>();
const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

const keyOf = (member: MemberView) => `cf4.note.dismissed.${member.paneId ?? `@${member.name}`}`;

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
  for (const listener of listeners) listener();
}

/**
 * Subtle dismissible callout for a running terminal (e.g. session resumed fresh or child
 * commands stopped before restart). A dismissal holds for that pane and that note (`CCB-22`).
 */
export function MemberNote({ member }: { member: MemberView }) {
  const key = keyOf(member);
  const gone = useSyncExternalStore(subscribe, () => dismissedNote(key), () => dismissedNote(key));
  const note = member.note;
  if (!note || gone === note) {
    return null;
  }
  return (
    <span className="row-note" role="note">
      <span className="row-note-text">{note}</span>
      <button type="button" className="note-dismiss" aria-label={`Dismiss note for @${member.name}`} title="Dismiss note" onClick={() => dismiss(key, note)}>
        ×
      </button>
    </span>
  );
}
