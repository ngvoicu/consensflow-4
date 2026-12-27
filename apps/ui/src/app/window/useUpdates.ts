import { useEffect, useRef, useState } from "react";
import { dismissVersion, FIRST_QUIET_CHECK_MS, nextQuietDelay, updateBadge, type UpdateSnapshot, type UpdatesApi } from "../../host/updates";
import { showsUpdateBanner } from "../UpdatesBanner";

export type Updates = ReturnType<typeof useUpdates>;

/**
 * The app's own updates, as the shell tells of them, and the quiet checks for one. `updates` is
 * absent in a browser and in tests. `onOpen` and `onSaid` are taken as they are when it is first there.
 */
export function useUpdates({ updates, onOpen, onSaid }: { updates: UpdatesApi | undefined; onOpen: () => void; onSaid: (words: string) => void }) {
  const [snapshot, setSnapshot] = useState<UpdateSnapshot | null>(null);
  // The version whose banner was dismissed here, for when session storage cannot keep it.
  const [dismissed, setDismissed] = useState<string | null>(null);
  useEffect(() => {
    if (!updates) {
      return;
    }
    let live = true;
    const offChanged = updates.onChanged(setSnapshot);
    const offOpen = updates.onOpenDialog(onOpen);
    const offResume = updates.onResumeNotice((notice) => onSaid(notice.text));
    updates
      .snapshot()
      // An event that came first is as new as this answer, or newer.
      .then((first) => live && setSnapshot((was) => was ?? first))
      .catch(() => undefined);
    updates
      .takeResumeNotice()
      .then((notice) => {
        if (live && notice) {
          onSaid(notice.text);
        }
      })
      .catch(() => undefined);
    return () => {
      live = false;
      offChanged();
      offOpen();
      offResume();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [updates]);

  // Quiet checks: 10 s after the window starts, then about every 6 h (±10%), never before the
  // feed's backoff ends. The shell skips any that would be pointless (a download running...).
  const polling = snapshot !== null && snapshot.pollingEnabled && snapshot.autoPoll !== false && !snapshot.swapped;
  const backoffUntil = useRef<number | null>(null);
  backoffUntil.current = snapshot?.backoffUntilMs ?? null;
  const firstCheckDone = useRef(false);
  useEffect(() => {
    if (!updates || !polling) {
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (delay: number) => {
      timer = setTimeout(() => {
        firstCheckDone.current = true;
        let pending: Promise<unknown>;
        try {
          pending = updates.check(false).then((next) => {
            if (!stopped) {
              setSnapshot(next);
              backoffUntil.current = next.backoffUntilMs;
            }
          });
        } catch {
          pending = Promise.resolve();
        }
        void pending
          .catch(() => undefined)
          .then(() => {
            if (!stopped) {
              schedule(nextQuietDelay(Date.now(), backoffUntil.current));
            }
          });
      }, delay);
    };
    schedule(firstCheckDone.current ? nextQuietDelay(Date.now(), backoffUntil.current) : FIRST_QUIET_CHECK_MS);
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [updates, polling]);

  return {
    snapshot,
    setSnapshot,
    badge: updates ? updateBadge(snapshot) : null,
    /** The snapshot the banner is of, while there is a banner to show. */
    banner: updates && showsUpdateBanner(snapshot, dismissed) ? snapshot : null,
    dismissBanner: (version: string) => {
      dismissVersion(version);
      setDismissed(version);
    },
  };
}
