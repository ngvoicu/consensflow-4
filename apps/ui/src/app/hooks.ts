import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { BoardWatch } from "../state/boardWatch";
import { ProjectsWatch } from "../state/projectsWatch";
import { pauseEndsMs, stoppedOrStartedBut, taskAge } from "./words";

/** A value as last drawn, for what runs later than the drawing: an answer that comes back, a timer, a press. */
export function useLatest<T>(value: T): { readonly current: T } {
  const latest = useRef(value);
  latest.current = value;
  return latest;
}

/**
 * Reads again each time the host is reached after it was not, while nothing is `loaded`: a dialog
 * that found no host reads it once it is back. What is loaded, and what is typed over it, stays.
 */
export function useReadOnReconnect(connected: boolean, loaded: boolean, read: () => void): void {
  const latest = useLatest({ loaded, read });
  const was = useRef(connected);
  useEffect(() => {
    const back = connected && !was.current;
    was.current = connected;
    if (back && !latest.current.loaded) {
      latest.current.read();
    }
  }, [connected, latest]);
}

/** The connection as it stands, followed as it changes. */
export function useLinkState(link: Link): LinkState {
  return useSyncExternalStore(
    (changed) => link.onState(changed),
    () => link.state(),
  );
}

/** The last connection seen on one machine: what a terminal resumes from (`R1`). */
export interface LatchedConnection {
  /** Counts up each time everything shown is to be asked for again; 0 before any connection. */
  since: number;
  hostId: string | undefined;
  bootId: string | undefined;
}

const NOT_YET: LatchedConnection = { since: 0, hostId: undefined, bootId: undefined };

/**
 * The connection's `since`, `hostId` and `bootId`, kept through a brief `noHost` or
 * `connecting`: a terminal shown through the drop stays mounted, and on reconnect to the same
 * boot resumes from where it was (`since_seq`) instead of being cleared and shown afresh.
 * Starts again whenever `scope` (the machine and its connection generation) changes.
 */
export function useLatchedConnection(state: LinkState, scope: string): LatchedConnection {
  const live: LatchedConnection | null =
    state.kind === "connected" ? { since: state.since, hostId: state.host?.hostId, bootId: state.host?.bootId } : null;
  const [kept, setKept] = useState<{ scope: string; value: LatchedConnection }>(() => ({ scope, value: live ?? NOT_YET }));
  let next = kept;
  if (kept.scope !== scope) {
    next = { scope, value: live ?? NOT_YET };
  } else if (
    live !== null &&
    (live.since !== kept.value.since || live.hostId !== kept.value.hostId || live.bootId !== kept.value.bootId)
  ) {
    next = { scope, value: live };
  }
  if (next !== kept) {
    // Adjusting state while rendering, as React allows for what follows from props: no ref is
    // written, and the value returned is already the new one.
    setKept(next);
  }
  return next.value;
}

/**
 * The projects on this host, kept as the host has them: asked for when connected, and again
 * when a board is announced that is not among them (a project added while the window is
 * open).
 */
export function useProjects(link: Link, since: number | null, scopeKey = "local") {
  const [scope, setScope] = useState(scopeKey);
  const [projects, setProjects] = useState<ProjectView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  // Hide the previous host's list before starting any watches in the new session.
  // A fast reply can otherwise batch with the reset, even reusing the same list.
  if (scope !== scopeKey) {
    setScope(scopeKey);
    setProjects(null);
    setProblem(null);
  }
  useEffect(() => {
    if (since === null) {
      return;
    }
    const watching = new ProjectsWatch({
      bridge: link,
      onProjects: (list) => {
        setProjects(list);
        setProblem(null);
      },
      onProblem: setProblem,
    });
    watching.start();
    return () => watching.stop();
  }, [link, since, scopeKey]);
  return { projects, problem };
}

/** One project's board, kept as the host has it without unmounting mounted terminals across transient reconnects (`#30`). */
export function useBoard(link: Link, project: string | null, since: number | null, scopeKey = "local") {
  const [board, setBoard] = useState<BoardView | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const watch = useRef<BoardWatch | null>(null);
  // Only clear the rendered board when switching project, link, or host scope — never when `since`
  // increments on a transient reconnect for the same project.
  useEffect(() => {
    setBoard(null);
    setProblem(null);
  }, [link, project, scopeKey]);
  useEffect(() => {
    if (project === null || since === null) {
      return;
    }
    const watching = new BoardWatch({
      bridge: link,
      project,
      onBoard: (view) => {
        setBoard(view);
        setProblem(null);
      },
      onProblem: setProblem,
    });
    watch.current = watching;
    watching.start();
    return () => {
      watching.stop();
      watch.current = null;
    };
  }, [link, project, since, scopeKey]);
  return { board, problem, refresh: () => watch.current?.refresh() };
}

/** The longest wait a timer takes: a longer one overflows 32 bits and fires at once. */
const LONGEST_WAIT_MS = 2_147_483_647;

/** Draws its view again once, at `atMs`: one timer, and none while that is never (`Infinity`). */
function useRedrawAt(atMs: number): void {
  const [tick, redraw] = useState(0);
  useEffect(() => {
    if (!Number.isFinite(atMs)) {
      return;
    }
    // At least 1 ms: a timer that fires a moment early waits out the rest, and does not spin.
    const wait = Math.max(1, Math.min(atMs - Date.now(), LONGEST_WAIT_MS));
    const waiting = setTimeout(() => redraw((n) => n + 1), wait);
    return () => clearTimeout(waiting);
  }, [atMs, tick]);
}

/** When the board's own pause of a member or a slot next ends: never, while it pauses none. */
function nextPauseEndMs(members: readonly MemberView[], tasks: readonly TaskView[], nowMs: number): number {
  let earliest = Infinity;
  for (const member of members) {
    const ends = pauseEndsMs(member);
    if (ends !== undefined && ends > nowMs) earliest = Math.min(earliest, ends);
  }
  for (const task of tasks) {
    const wait = task.slotWait;
    if (task.state === "lined" && wait?.reason === "resting" && wait.until_ms !== undefined && wait.until_ms > nowMs) {
      earliest = Math.min(earliest, wait.until_ms);
    }
  }
  return earliest;
}

/**
 * The time now, drawn again once as the board's own pause of a member or a slot ends: a model,
 * repeated-errors or unrecognised hold, or an older host's `cooldownUntilMs`. A limit's times are
 * shown as clock times, so none counts down, and a usage, credit or rate limit sets no timer at
 * all. No timer while the board pauses none of them, and no view is drawn sooner than that end.
 */
export function useCooldownNow(members: readonly MemberView[], tasks: readonly TaskView[] = []): number {
  const nowMs = Date.now();
  useRedrawAt(nextPauseEndMs(members, tasks, nowMs));
  return nowMs;
}

const onVisibilityChange = (changed: () => void) => {
  document.addEventListener("visibilitychange", changed);
  return () => document.removeEventListener("visibilitychange", changed);
};

/** Whether the page is hidden (its window minimised or covered, another tab shown), followed as it changes. */
function usePageHidden(): boolean {
  return useSyncExternalStore(
    onVisibilityChange,
    () => document.visibilityState === "hidden",
    // Drawn to a string, there is no page to hide.
    () => false,
  );
}

/**
 * The time now where task cards are drawn. As {@link useCooldownNow}, and drawn again as the age
 * on any of the cards next reads differently: a minute on for a task under a day in its state, an
 * hour on for an older one. One timer for all of them, and nothing counted each second. An age is
 * for the eye: none is timed while the page is hidden, and all are drawn again as it is shown.
 */
export function useCardsNow(members: readonly MemberView[], tasks: readonly TaskView[]): number {
  const nowMs = Date.now();
  const hidden = usePageHidden();
  let next = nextPauseEndMs(members, tasks, nowMs);
  if (!hidden) {
    for (const task of tasks) {
      next = Math.min(next, taskAge(task, nowMs)?.changesAtMs ?? Infinity);
    }
  }
  useRedrawAt(next);
  return nowMs;
}

/**
 * Stopping and starting a member, and what came of it when it is not simply done: a start that
 * failed, a stop that could not end everything.
 */
export function useStopStart(bridge: Bridge, project: string, member: string, onChanged: () => void) {
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const stopOrStart = async (call: "memberStop" | "memberStart") => {
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, project, { call, name: member });
    setBusy(false);
    setProblem(answer.ok ? stoppedOrStartedBut(answer.reply) : answer.why);
    onChanged();
  };
  return { problem, busy, stopOrStart };
}

/** How long a word on what was done stays before it goes by itself. */
const STATUS_MS = 6000;

/** The one line said at the foot of the window of what was just done, until it is dismissed or its time is up. */
export function useStatus() {
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => {
    if (said === null) {
      return;
    }
    const timer = window.setTimeout(() => setSaid(null), STATUS_MS);
    return () => window.clearTimeout(timer);
  }, [said]);
  return [said, setSaid] as const;
}
