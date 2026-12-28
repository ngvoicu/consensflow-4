import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import type { SaveState } from "./CapabilitiesSection";

export interface SettingsTab<Id extends string> {
  id: Id;
  title: string;
  /** How much is typed there and not sent. */
  unsaved?: number | undefined;
}

/** The sections of a settings dialog, as tabs. A section's panel is `<prefix>-panel-<id>`, named by its tab `<prefix>-tab-<id>`. */
export function SettingsTabs<Id extends string>({
  prefix,
  label,
  tabs,
  current,
  onPick,
}: {
  prefix: string;
  label: string;
  tabs: ReadonlyArray<SettingsTab<Id>>;
  current: Id;
  onPick: (id: Id) => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const at = tabs.findIndex((one) => one.id === current);
    const to = { ArrowLeft: at + tabs.length - 1, ArrowRight: at + 1, Home: 0, End: tabs.length - 1 }[event.key];
    const tab = to === undefined ? undefined : tabs[to % tabs.length];
    if (tab) {
      event.preventDefault();
      onPick(tab.id);
      list.current?.querySelector<HTMLButtonElement>(`#${prefix}-tab-${tab.id}`)?.focus();
    }
  };
  return (
    <div className="settings-tabs" role="tablist" aria-label={label} ref={list} onKeyDown={onKeyDown}>
      {tabs.map(({ id, title, unsaved }) => (
        <button
          key={id}
          type="button"
          role="tab"
          id={`${prefix}-tab-${id}`}
          className="settings-tab"
          aria-selected={current === id}
          aria-controls={`${prefix}-panel-${id}`}
          tabIndex={current === id ? 0 : -1}
          onClick={() => onPick(id)}
        >
          {title}
          {unsaved ? <span className="settings-tab-flag">{unsaved} unsaved</span> : null}
        </button>
      ))}
    </div>
  );
}

/**
 * Closing a settings dialog asks first, in the dialog itself. A save already sent is waited for,
 * never offered for discarding: it closes when the host has saved, and stays, on that section with
 * the host's words, when the host refused. What is typed and not sent is asked about once.
 */
export function useLeaving<Id extends string>({
  unsaved,
  saves,
  onRefused,
  onClose,
}: {
  /** How much is typed and not sent. */
  unsaved: number;
  saves: Readonly<Record<Id, SaveState>>;
  /** The save waited for was refused: its section is to be shown. */
  onRefused: (id: Id) => void;
  onClose: () => void;
}) {
  const ids = Object.keys(saves) as Id[];
  const saving = ids.filter((id) => saves[id] === "saving");
  const pending = saving.length > 0;
  // "ask": something is typed and not sent, discard it? "wait": a save is sent, close after it.
  const [leaving, setLeaving] = useState<"ask" | "wait" | null>(null);
  /** The sections whose saves the close is waiting for. */
  const waited = useRef(new Set<Id>());
  const now = useRef({ unsaved, pending, onClose });
  now.current = { unsaved, pending, onClose };
  const mayClose = () => {
    if (now.current.pending) {
      // Sent already: not to be discarded, and not left before the host has answered.
      setLeaving("wait");
      return false;
    }
    if (now.current.unsaved > 0) {
      setLeaving("ask");
      return false;
    }
    return true;
  };
  useEffect(() => {
    if (leaving === "ask" && (pending || unsaved === 0)) {
      // Being saved, or saved: nothing is left to ask about until Close is pressed again.
      setLeaving(null);
      return;
    }
    if (leaving !== "wait") {
      return;
    }
    for (const id of saving) {
      waited.current.add(id);
    }
    if (pending) {
      return;
    }
    // Answered. Refused: back to editing it, with what was typed and the host's words. Saved:
    // the close goes on as any close does, so what is still only typed is asked about first.
    const refused = ids.find((id) => waited.current.has(id) && saves[id] === "refused");
    waited.current.clear();
    setLeaving(refused === undefined && unsaved > 0 ? "ask" : null);
    if (refused !== undefined) {
      onRefused(refused);
    } else if (unsaved === 0) {
      now.current.onClose();
    }
  });
  return {
    leaving: leaving === "wait" && pending ? ("wait" as const) : leaving === "ask" && unsaved > 0 && !pending ? ("ask" as const) : null,
    saving,
    mayClose,
    close: () => {
      if (mayClose()) {
        onClose();
      }
    },
    stay: () => setLeaving(null),
    // Only what was not sent can be discarded: a save on its way is waited for.
    discard: () => {
      if (now.current.pending) {
        setLeaving("wait");
      } else {
        onClose();
      }
    },
  };
}

/** The question `useLeaving` asks, or what it waits for, under the dialog's head. */
export function LeaveStrip({
  leave,
  waits,
  asks,
  discard = "Discard and close",
  onStay,
}: {
  leave: Pick<ReturnType<typeof useLeaving>, "leaving" | "stay" | "discard">;
  /** What is waited for. */
  waits: string;
  /** What is not saved. */
  asks: string;
  /** What letting it go is called, where that does not close the dialog. */
  discard?: string | undefined;
  onStay?: (() => void) | undefined;
}) {
  if (leave.leaving === null) {
    return null;
  }
  return leave.leaving === "wait" ? (
    <div className="settings-leave" data-saving="true" role="status">
      <span>{waits}</span>
    </div>
  ) : (
    <div className="settings-leave" role="alert">
      <span>{asks}</span>
      <button
        type="button"
        className="quiet-button"
        autoFocus
        onClick={() => {
          leave.stay();
          onStay?.();
        }}
      >
        Keep editing
      </button>
      <button type="button" className="danger-button" onClick={leave.discard}>
        {discard}
      </button>
    </div>
  );
}
