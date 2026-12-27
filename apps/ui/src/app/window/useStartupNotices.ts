import { useCallback, useEffect, useState } from "react";
import type { NoticesApi, NoticesSnapshot } from "../../host/notices";
import { errorText } from "../../host/updates";
import type { NoticeActionHandler } from "../NoticesBanner";

export type StartupNotices = ReturnType<typeof useStartupNotices>;

/** What the shell has to say as the app starts: on banners, or in a dialog of its own. */
export function useStartupNotices(notices: NoticesApi | undefined) {
  const [snapshot, setSnapshot] = useState<NoticesSnapshot | null>(null);
  const [closed, setClosed] = useState(false);
  const [failures, setFailures] = useState<Array<{ id: string; text: string; inlineIfPresent: boolean }>>([]);
  const accept = useCallback((next: NoticesSnapshot) => {
    // Events, reads and command replies can arrive in any order, even after the last row is gone.
    setSnapshot((current) => !current || next.revision > current.revision ? next : current);
  }, []);
  useEffect(() => {
    if (!notices) return;
    let live = true;
    let unsubscribe: (() => void) | undefined;
    const receive = (next: NoticesSnapshot) => {
      if (live) accept(next);
    };
    // Listen first. If registration fails, still try the one-time read.
    notices
      .onChanged(receive)
      .catch(() => undefined)
      .then(async (stop) => {
        if (!live) {
          stop?.();
          return;
        }
        unsubscribe = stop;
        receive(await notices.snapshot());
      })
      .catch(() => undefined);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [notices, accept]);

  // Settings may fail to open, or open successfully and fail to save the dismissal.
  // Use the latest snapshot to place the error regardless of which message arrived first.
  const startup = notices ? snapshot?.notices ?? [] : [];
  const visible = startup.map((notice) => {
    const failure = failures.find((one) => one.inlineIfPresent && one.id === notice.id);
    return failure ? { ...notice, error: failure.text } : notice;
  });
  const clearFailure = (id: string) => {
    if (failures.length) setFailures((current) => current.filter((failure) => failure.id !== id));
  };
  const run: NoticeActionHandler = async (id, kind) => {
    if (!notices) return;
    const dismiss = kind === "dismiss" || kind === "dismissForever";
    clearFailure(id);
    try {
      const next = dismiss ? await notices.dismiss(id, kind === "dismissForever") : await notices.runAction(id, kind);
      accept(next);
    } catch (error) {
      if (!dismiss && kind !== "openLocalNetworkSettings") throw error;
      const failure = { id, text: errorText(error), inlineIfPresent: kind === "openLocalNetworkSettings" };
      setFailures((current) => [...current, failure]);
    }
  };

  return {
    banners: visible.filter((notice) => notice.surface === "banner"),
    /** Those for the dialog, until it is closed. */
    modal: closed ? [] : visible.filter((notice) => notice.surface === "modal"),
    /** What failed and has no notice of its own to be said in. */
    warnings: failures.filter((failure) => !failure.inlineIfPresent || !startup.some((notice) => notice.id === failure.id)),
    clearFailure,
    run,
    close: () => setClosed(true),
  };
}
