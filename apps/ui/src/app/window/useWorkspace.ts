import { useEffect, useMemo, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { MemberView } from "../../bindings/MemberView";
import { peekPlacement } from "../layout";
import { takesTasks } from "../projectForms";
import { cardAsked, cardsOf } from "../TerminalCard";
import { inUse, useRailPeek } from "../useRailPeek";
import { useWorkspaceLayout } from "../useWorkspaceLayout";

export type Workspace = ReturnType<typeof useWorkspace>;

/** The columns of the board shown, and the terminals in them: which workers' are open, and which one was gone to. */
export function useWorkspace({ board, project, openTask }: { board: BoardView | null; project: string | null; openTask: string | null }) {
  // Shown worker terminals per project: persists across project switching.
  const [shownIn, setShownIn] = useState<Record<string, string[]>>({});
  const [reveal, setReveal] = useState<{ member: string; task: string | null; n: number } | null>(null);
  const [lit, setLit] = useState<string | null>(null);
  // What is lit and what was gone to are one project's: its members' names are another's too.
  useEffect(() => {
    setLit(null);
    setReveal(null);
  }, [project]);

  const chief = useMemo(() => board?.members.find((m) => m.role === "chief") ?? null, [board]);
  const counsels = useMemo(() => board?.members.filter((m) => m.role === "counsel") ?? [], [board]);
  const shown = (project && shownIn[project]) || [];
  const workers = useMemo<MemberView[]>(
    () =>
      board
        ? shown
            .map((name) => board.members.find((m) => m.name === name && takesTasks(m.role)))
            .filter((m): m is MemberView => m !== undefined)
        : [],
    [board, shown],
  );

  const layout = useWorkspaceLayout({ hasBoard: board !== null, hasCounsel: counsels.length > 0, hasShownTerminals: workers.length > 0 });
  const { resolved, unfoldColumn } = layout;
  const boardCol = resolved.find((c) => c.id === "board");
  // The Board, peeked at from its rail, floats under the task drawer, and stays up while it is typed in or asked about.
  const boardPeek = useRailPeek({ folded: boardCol?.collapsed ?? false, panel: ".col-body", holds: inUse, under: ".drawer" });
  // A task opened from the floating Board has its drawer in the Board's place.
  const dismissBoardPeek = boardPeek.dismiss;
  useEffect(() => {
    if (openTask !== null) dismissBoardPeek();
  }, [openTask, dismissBoardPeek]);

  const changeShown = (slug: string, change: (names: string[]) => string[]) => setShownIn((was) => ({ ...was, [slug]: change(was[slug] ?? []) }));

  return {
    layout,
    boardCol,
    terminalsCol: resolved.find((c) => c.id === "terminals"),
    boardPeek,
    boardPeekAt: boardPeek.open ? peekPlacement(resolved, "board") : null,
    chief,
    counsels,
    shown,
    workers,
    reveal,
    lit,
    setLit,
    /** Brings a member's terminal into view: its task's, when a task is named. */
    showTerminal: (name: string, taskId: string | null = null) => {
      if (!board) return;
      const member = board.members.find((one) => one.name === name);
      if (member?.role === "chief" || member?.role === "counsel") {
        unfoldColumn(member.role);
        setLit(name);
      } else if (member && takesTasks(member.role)) {
        if (!shown.includes(name)) {
          changeShown(board.project.slug, (names) => [...names, name]);
        }
        unfoldColumn("terminals");
        setLit(cardAsked(cardsOf([member]), name, taskId));
      }
      setReveal((was) => ({ member: name, task: taskId, n: (was?.n ?? 0) + 1 }));
    },
    hideTerminal: (name: string) => {
      if (board) changeShown(board.project.slug, (names) => names.filter((one) => one !== name));
    },
    /** A member of the project `slug` goes by another name: its terminal stays shown. */
    renamed: (slug: string, from: string, to: string) =>
      setShownIn((was) => (was[slug]?.includes(from) ? { ...was, [slug]: was[slug].map((one) => (one === from ? to : one)) } : was)),
    /** The projects `slugs` are removed, and what was shown of them with them. */
    removed: (slugs: readonly string[]) =>
      setShownIn((was) =>
        slugs.some((slug) => slug in was) ? Object.fromEntries(Object.entries(was).filter(([slug]) => !slugs.includes(slug))) : was,
      ),
    reset: () => {
      setShownIn({});
      setReveal(null);
    },
  };
}
