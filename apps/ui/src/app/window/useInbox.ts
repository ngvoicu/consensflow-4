import { useRef, useState } from "react";
import type { Bridge } from "../../host/bridge";
import { InboxRead, type InboxShown } from "../../state/inboxRead";
import { useLatest } from "../hooks";
import type { Host } from "./useHost";

/** The person's Inbox, read as it is opened (`InboxRead`). `onRead`: the board's counts are no longer what they were. */
export function useInbox(bridge: Bridge, { sessionScope, isSessionCurrent }: Host, onRead: () => void) {
  const [shown, setShown] = useState<InboxShown>(null);
  const onReadNow = useLatest(onRead);
  // What the dialog was last told to show, at once: `open` may show another project's.
  const shownNow = useRef<InboxShown>(null);
  // Shutting a reader deliberately allows a pending nonempty read to reopen it. Replace it
  // on host changes instead, so even returning to the same host cannot revive an earlier read.
  const session = useRef<{ scope: string; reader: InboxRead } | null>(null);
  if (session.current?.scope !== sessionScope) {
    const reader = new InboxRead({
      bridge,
      onShown: (next) => {
        if (session.current?.reader !== reader) return;
        shownNow.current = next;
        setShown(next);
      },
      onRead: () => {
        if (session.current?.reader === reader) onReadNow.current();
      },
    });
    session.current = { scope: sessionScope, reader };
    shownNow.current = null;
    if (shown) setShown(null);
  }
  const { reader } = session.current;
  const active = () => session.current?.reader === reader && isSessionCurrent();
  const actions: Bridge = {
    request: (request) => active() ? bridge.request(request) : Promise.reject(new Error("The inbox host is no longer connected.")),
    onEvent: (listener) => bridge.onEvent(listener),
  };
  return {
    shown,
    actions,
    onChanged: () => {
      if (active()) onReadNow.current();
    },
    /** Opens the Inbox of `project`, and answers whose is shown: a read of another's still under way is shown instead. */
    open: (project: string): string => {
      if (active()) reader.open(project);
      return shownNow.current?.project ?? project;
    },
    shut: () => reader.shut(),
  };
}
