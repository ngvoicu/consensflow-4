import { useRef, useState } from "react";
import type { Bridge } from "../../host/bridge";
import { InboxRead, type InboxShown } from "../../state/inboxRead";
import { useLatest } from "../hooks";

/** The person's Inbox, read as it is opened (`InboxRead`). `onRead`: the board's counts are no longer what they were. */
export function useInbox(bridge: Bridge, onRead: () => void) {
  const [shown, setShown] = useState<InboxShown>(null);
  const onReadNow = useLatest(onRead);
  // What the dialog was last told to show, at once: `open` may show another project's.
  const shownNow = useRef<InboxShown>(null);
  const read = useRef<InboxRead | null>(null);
  read.current ??= new InboxRead({
    bridge,
    onShown: (next) => {
      shownNow.current = next;
      setShown(next);
    },
    onRead: () => onReadNow.current(),
  });
  return {
    shown,
    /** Opens the Inbox of `project`, and answers whose is shown: a read of another's still under way is shown instead. */
    open: (project: string): string => {
      read.current?.open(project);
      return shownNow.current?.project ?? project;
    },
    shut: () => read.current?.shut(),
  };
}
