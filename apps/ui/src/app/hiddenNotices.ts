// Which "waits for you in its terminal" notices the person hid from For you (`m-4326`). Hiding is
// the window's own: nothing is sent to the host or typed into a terminal, and the terminal's card,
// its row and its band still say it waits. A notice is hidden for one terminal's one wait, so the
// terminal's next prompt shows again, whatever its words. Kept for the session in `sessionStorage`,
// and here as well for when that storage cannot be written (as `MemberNote` keeps its own).

import { useEffect, useMemo, useSyncExternalStore } from "react";
import type { InTerminal } from "./lanes";

const PREFIX = "cf4.foryou.hidden.";
const kept = new Map<string, string>();
const listeners = new Set<() => void>();
/** How many times what is hidden changed: all a view needs to know it must look again. */
let changes = 0;

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};
const changeCount = () => changes;
const changed = () => {
  changes += 1;
  for (const listener of listeners) listener();
};

function stored(key: string): string | null {
  try {
    const found = globalThis.sessionStorage?.getItem(key);
    if (found != null) return found;
  } catch {
    // Unavailable storage: what was hidden here is still known.
  }
  return kept.get(key) ?? null;
}

function store(key: string, wait: string): void {
  try {
    if (!globalThis.sessionStorage) throw new Error("no session storage");
    globalThis.sessionStorage.setItem(key, wait);
  } catch {
    kept.set(key, wait);
  }
}

function forget(key: string): void {
  kept.delete(key);
  try {
    globalThis.sessionStorage?.removeItem(key);
  } catch {
    // Nothing was kept there.
  }
}

function keysUnder(prefix: string): string[] {
  const keys = [...kept.keys()].filter((key) => key.startsWith(prefix));
  try {
    const session = globalThis.sessionStorage;
    for (let at = 0; session && at < session.length; at += 1) {
      const key = session.key(at);
      if (key?.startsWith(prefix)) keys.push(key);
    }
  } catch {
    // Unavailable storage holds nothing to list.
  }
  return keys;
}

/**
 * Which of a terminal's waits a notice is of: the host's own count of them (`blockedSeq`), so a
 * second prompt of the same words is another wait. An older host counts none: its prompt's kind
 * and words stand in, and the notice is forgotten once the terminal is seen not to wait.
 */
function waitOf({ member }: InTerminal): string {
  const status = member.status;
  return status?.blockedSeq != null ? `seq:${status.blockedSeq}` : `msg:${status?.kind ?? ""}:${status?.msg ?? ""}`;
}

/**
 * The terminals that wait for the person in `project`, apart: those whose notice For you shows,
 * and those whose notice the person hid. `scope` is the host connected to, so another machine's
 * terminals are never taken for these.
 *
 * What is kept of `project` is trimmed to the waits that still stand: a terminal that no longer
 * waits, or waits anew, is forgotten. Only this project's: another's stay hidden while it is away.
 */
export function useHiddenNotices(scope: string, project: string, waiting: readonly InTerminal[]) {
  useSyncExternalStore(subscribe, changeCount, changeCount);
  const under = `${PREFIX}${scope}::${project}::`;
  const notices = useMemo(
    () => waiting.map((one) => ({ one, key: `${under}${one.member.paneId ?? `@${one.member.name}:${one.task ?? ""}`}`, wait: waitOf(one) })),
    [under, waiting],
  );
  const hidden = notices.filter(({ key, wait }) => stored(key) === wait);
  useEffect(() => {
    const standing = new Map(notices.map(({ key, wait }) => [key, wait]));
    // None of these hides a notice shown now, so no view is told.
    for (const key of keysUnder(under)) {
      if (stored(key) !== standing.get(key)) forget(key);
    }
  }, [under, notices]);
  return {
    visible: notices.filter((notice) => !hidden.includes(notice)).map(({ one }) => one),
    hidden: hidden.map(({ one }) => one),
    hide(one: InTerminal) {
      const notice = notices.find((each) => each.one === one);
      if (notice) {
        store(notice.key, notice.wait);
        changed();
      }
    },
    /** Shows this project's hidden notices again. */
    showHidden() {
      for (const { key } of hidden) forget(key);
      changed();
    },
  };
}
