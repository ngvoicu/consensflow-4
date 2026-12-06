import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { ProjectView } from "../bindings/ProjectView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { BoardWatch } from "../state/boardWatch";
import { ProjectsWatch } from "../state/projectsWatch";
import { stoppedOrStartedBut } from "./words";

/** The connection as it stands, followed as it changes. */
export function useLinkState(link: Link): LinkState {
  return useSyncExternalStore(
    (changed) => link.onState(changed),
    () => link.state(),
  );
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
