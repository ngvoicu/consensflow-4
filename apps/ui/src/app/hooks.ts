import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { ProjectView } from "../bindings/ProjectView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { BoardWatch } from "../state/boardWatch";
import { stoppedOrStartedBut } from "./words";

/** The connection as it stands, followed as it changes. */
export function useLinkState(link: Link): LinkState {
  return useSyncExternalStore(
    (changed) => link.onState(changed),
    () => link.state(),
  );
}

/** The projects on this host. Asked for when connected, and again when asked to. */
export function useProjects(link: Link, since: number | null) {
  const [projects, setProjects] = useState<ProjectView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  useEffect(() => {
    if (since === null) {
      return;
    }
    let current = true;
    void ask(link, null, { call: "projectList" }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "projects") {
        setProjects(answer.reply.projects);
        setProblem(null);
      } else {
        setProblem(answer.ok ? "the host answered something else" : answer.why);
      }
    });
    return () => {
      current = false;
    };
  }, [link, since, asked]);
  return { projects, problem, again: () => setAsked((n) => n + 1) };
}

/** One project's board, kept as the host has it. */
export function useBoard(link: Link, project: string | null, since: number | null) {
  const [board, setBoard] = useState<BoardView | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const watch = useRef<BoardWatch | null>(null);
  useEffect(() => {
    setBoard(null);
    setProblem(null);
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
  }, [link, project, since]);
  return { board, problem, refresh: () => watch.current?.refresh() };
}

/**
 * Stopping and starting a seat, and what came of it when it is not simply done: a start that
 * failed, a stop that could not end everything.
 */
export function useStopStart(bridge: Bridge, project: string, seat: string, onChanged: () => void) {
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const stopOrStart = async (call: "seatStop" | "seatStart") => {
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, project, { call, name: seat });
    setBusy(false);
    setProblem(answer.ok ? stoppedOrStartedBut(answer.reply) : answer.why);
    onChanged();
  };
  return { problem, busy, stopOrStart };
}
