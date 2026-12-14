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
import { pauseEndsMs, stoppedOrStartedBut } from "./words";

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
  const [projects, setProjects] = useState<ProjectView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    setProjects(null);
    setProblem(null);
  }, [scopeKey]);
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

/**
 * The time now, drawn again once as the board's own pause of a member or a slot ends: a model,
 * repeated-errors or unrecognised hold, or an older host's `cooldownUntilMs`. Times are shown
 * as clock times, so nothing counts down, and a usage, credit or rate limit sets no timer at
 * all. No timer while the board pauses none of them, and no view is drawn sooner than that end.
 */
export function useCooldownNow(members: readonly MemberView[], tasks: readonly TaskView[] = []): number {
  const nowMs = Date.now();
  const [tick, redraw] = useState(0);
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
  useEffect(() => {
    if (!Number.isFinite(earliest)) {
      return;
    }
    // At least 1 ms: a timer that fires a moment early waits out the rest, and does not spin.
    const wait = Math.max(1, Math.min(earliest - Date.now(), LONGEST_WAIT_MS));
    const waiting = setTimeout(() => redraw((n) => n + 1), wait);
    return () => clearTimeout(waiting);
  }, [earliest, tick]);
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
