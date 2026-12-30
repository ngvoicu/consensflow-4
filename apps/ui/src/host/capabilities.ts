import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { Bridge } from "./bridge";

type CapabilitiesRequest = Extract<HostRequest, { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" | "hostBrowserProvision" }>;
type CapabilitiesAnswer = { ok: true; view: HostCapabilitiesView } | { ok: false; why: string };

/** One capability request: the view the host answers all four with, or why there is none. */
export async function requestCapabilities(bridge: Bridge, request: CapabilitiesRequest): Promise<CapabilitiesAnswer> {
  try {
    const answer = await bridge.request(request);
    if (answer.kind === "hostCapabilities") {
      return { ok: true, view: answer.view };
    }
    return { ok: false, why: answer.kind === "error" ? answer.message : `the host answered ${answer.kind}` };
  } catch (error) {
    return { ok: false, why: error instanceof Error ? error.message : String(error) };
  }
}

type Reader = (pending: Promise<CapabilitiesAnswer>) => void;
const watches = new WeakMap<Bridge, { readers: Set<Reader>; joining: Set<Reader>; off: () => void }>();

/** Share one host scan per change event or group of views mounted together. Memory
 * changes do not advance the mode revision. */
export function watchCapabilities(bridge: Bridge, receive: (answer: CapabilitiesAnswer) => void) {
  const read = (readers: Set<Reader>) => {
    if (readers.size === 0) return;
    const pending = requestCapabilities(bridge, { op: "hostCapabilitiesGet" });
    for (const reader of readers) reader(pending);
  };
  let watch = watches.get(bridge);
  if (!watch) {
    const readers = new Set<Reader>();
    const joining = new Set<Reader>();
    const off = bridge.onEvent((event) => {
      if (event.event !== "hostCapabilitiesChanged") return;
      joining.clear();
      read(readers);
    });
    watch = { readers, joining, off };
    watches.set(bridge, watch);
  }
  // Ignore superseded reads and answers that arrive after leaving a machine.
  let latest: Promise<CapabilitiesAnswer> | null = null;
  const follow: Reader = (pending) => {
    latest = pending;
    void pending.then((answer) => {
      if (latest !== pending) return;
      latest = null;
      receive(answer);
    });
  };
  watch.readers.add(follow);
  // On reconnect or lag, Settings and the command bar subscribe in the same commit.
  const { joining } = watch;
  if (joining.size === 0) {
    queueMicrotask(() => {
      read(joining);
      joining.clear();
    });
  }
  joining.add(follow);
  return () => {
    latest = null;
    joining.delete(follow);
    watch.readers.delete(follow);
    if (watch.readers.size === 0) {
      watch.off();
      watches.delete(bridge);
    }
  };
}
