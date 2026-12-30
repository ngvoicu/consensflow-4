import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { Bridge } from "./bridge";

export type CapabilitiesRequest = Extract<
  HostRequest,
  { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" | "hostBrowserProvision" }
>;
export type CapabilitiesAnswer = { ok: true; view: HostCapabilitiesView } | { ok: false; why: string };
export type CapabilitiesReceiver = (answer: CapabilitiesAnswer) => void;

export interface RequestCapabilitiesOptions {
  /** Caller's own watchCapabilities listener, so it does not receive its own direct answer twice. */
  skip?: CapabilitiesReceiver | undefined;
  /** Advance the shared sequence and broadcast for a direct hostCapabilitiesGet (e.g., error recovery). */
  commit?: boolean | undefined;
}

interface Reader {
  receive: CapabilitiesReceiver;
  follow: (pending: Promise<CapabilitiesAnswer>, seq: number) => void;
  push: (view: HostCapabilitiesView) => void;
  supersede: () => void;
}

interface BridgeCapabilitiesState {
  /** Shared monotonic sequence across watch GETs and direct mutations on this host bridge. */
  seq: number;
  /** Highest sequence committed by a direct mutation/recovery view; older watch GETs are discarded. */
  committedSeq: number;
  /** Increments on every external (non-echo) hostCapabilitiesChanged event. */
  externalEventGen: number;
  /** In-flight hostCapabilitiesSet calls started from this window on this bridge. */
  setsInFlight: number;
  /** hostCapabilitiesChanged events suppressed as echoes of in-flight hostCapabilitiesSet calls. */
  suppressedSetEvents: number;
  /** Whether an extra or unmatched hostCapabilitiesChanged arrived while a set was in flight. */
  refreshAfterSet: boolean;
  readers: Set<Reader>;
  joining: Set<Reader>;
  joiningScheduled: boolean;
  off: (() => void) | null;
}

const states = new WeakMap<Bridge, BridgeCapabilitiesState>();

function stateOf(bridge: Bridge): BridgeCapabilitiesState {
  let state = states.get(bridge);
  if (!state) {
    state = {
      seq: 0,
      committedSeq: 0,
      externalEventGen: 0,
      setsInFlight: 0,
      suppressedSetEvents: 0,
      refreshAfterSet: false,
      readers: new Set(),
      joining: new Set(),
      joiningScheduled: false,
      off: null,
    };
    states.set(bridge, state);
  }
  return state;
}

async function fetchCapabilities(bridge: Bridge, request: CapabilitiesRequest): Promise<CapabilitiesAnswer> {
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

function readReaders(bridge: Bridge, state: BridgeCapabilitiesState, targets: Iterable<Reader>): void {
  const list = [...targets];
  if (list.length === 0) return;
  const seq = ++state.seq;
  const pending = fetchCapabilities(bridge, { op: "hostCapabilitiesGet" });
  for (const reader of list) reader.follow(pending, seq);
}

/**
 * One capability request: the view the host answers all four with, or why there is none.
 * Direct mutations (`hostCapabilitiesSet`, `hostCapabilitiesVerify`, `hostBrowserProvision`) and
 * `commit: true` reads advance the shared per-host sequence so older in-flight watch GETs cannot
 * overwrite them, deliver the fresher view to other watchers on the same bridge, and avoid a
 * redundant same-window GET for this window's own `hostCapabilitiesSet` echo.
 */
export async function requestCapabilities(
  bridge: Bridge,
  request: CapabilitiesRequest,
  options?: RequestCapabilitiesOptions,
): Promise<CapabilitiesAnswer> {
  const state = stateOf(bridge);
  const isSet = request.op === "hostCapabilitiesSet";
  const shouldCommit = isSet || request.op === "hostCapabilitiesVerify" || request.op === "hostBrowserProvision" || options?.commit === true;
  const eventGenAtStart = state.externalEventGen;
  if (isSet) {
    state.setsInFlight += 1;
  }
  let answer: CapabilitiesAnswer;
  try {
    answer = await fetchCapabilities(bridge, request);
  } finally {
    if (isSet) {
      state.setsInFlight -= 1;
    }
  }
  let shouldRefresh = false;
  if (isSet) {
    if (answer.ok) {
      if (state.suppressedSetEvents > 0) {
        state.suppressedSetEvents -= 1;
      }
    } else if (state.suppressedSetEvents > state.setsInFlight) {
      state.suppressedSetEvents = state.setsInFlight;
      state.refreshAfterSet = true;
    }
    if (state.setsInFlight === 0) {
      state.suppressedSetEvents = 0;
      if (state.refreshAfterSet) {
        state.refreshAfterSet = false;
        shouldRefresh = true;
      }
    }
  }
  if (shouldCommit && answer.ok) {
    state.committedSeq = ++state.seq;
    for (const reader of [...state.readers]) {
      if (reader.receive === options?.skip) {
        reader.supersede();
      } else {
        reader.push(answer.view);
      }
    }
    if (!isSet && state.externalEventGen !== eventGenAtStart) {
      shouldRefresh = true;
    }
  }
  if (shouldRefresh) {
    state.joining.clear();
    readReaders(bridge, state, state.readers);
  }
  return answer;
}

/** Share one host scan per change event or group of views mounted together. Memory
 * changes do not advance the mode revision. */
export function watchCapabilities(bridge: Bridge, receive: CapabilitiesReceiver) {
  const state = stateOf(bridge);
  if (!state.off) {
    state.off = bridge.onEvent((event) => {
      if (event.event !== "hostCapabilitiesChanged") return;
      if (state.setsInFlight > 0) {
        if (state.suppressedSetEvents < state.setsInFlight) {
          state.suppressedSetEvents += 1;
          return;
        }
        state.externalEventGen += 1;
        state.refreshAfterSet = true;
        return;
      }
      state.externalEventGen += 1;
      state.joining.clear();
      readReaders(bridge, state, state.readers);
    });
  }
  // Ignore superseded reads, older reads overtaken by a direct mutation, and answers after leaving a machine.
  let latest: Promise<CapabilitiesAnswer> | null = null;
  let alive = true;
  const reader: Reader = {
    receive,
    follow(pending, seq) {
      latest = pending;
      void pending.then((answer) => {
        if (!alive || latest !== pending) return;
        latest = null;
        if (seq < state.committedSeq) return;
        receive(answer);
      });
    },
    push(view) {
      if (!alive) return;
      latest = null;
      receive({ ok: true, view });
    },
    supersede() {
      latest = null;
    },
  };
  state.readers.add(reader);
  // On reconnect or lag, Settings and the command bar subscribe in the same commit.
  state.joining.add(reader);
  if (!state.joiningScheduled) {
    state.joiningScheduled = true;
    queueMicrotask(() => {
      state.joiningScheduled = false;
      const targets = new Set(state.joining);
      state.joining.clear();
      readReaders(bridge, state, targets);
    });
  }
  return () => {
    alive = false;
    latest = null;
    state.joining.delete(reader);
    state.readers.delete(reader);
    if (state.readers.size === 0 && state.off) {
      state.off();
      state.off = null;
    }
  };
}
