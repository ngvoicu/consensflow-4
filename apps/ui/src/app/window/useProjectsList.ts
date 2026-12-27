import { useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { parentsOf, type ProjectGroups, projectGroup, selectParentThreads } from "../projectForms";
import type { ParentButton } from "../ProjectsSidebar";
import { useRailPeek } from "../useRailPeek";
import type { Host } from "./useHost";
import type { ParentSection } from "./useOverlays";

/** Pending keyboard focus target after a project or parent move settles in the sidebar. */
type FocusMove =
  | { kind: "project"; slug: string; to: keyof ProjectGroups }
  | { kind: "parent"; parentKey: string; slugs: string[]; to: keyof ProjectGroups };

const cardOf = (slug: string) => `.project[data-slug="${CSS.escape(slug)}"]`;

function parentHeadOf(parentKey: string, section?: ParentSection): string {
  const base = `.project-parent[data-parent="${CSS.escape(parentKey)}"] .project-parent-head`;
  if (section === "archived") return `.project-group[data-group="archived"] ${base}`;
  if (section === "open") return `.project-group:not([data-group="archived"]) ${base}`;
  return base;
}

/** Whether the keyboard is nowhere on the page, and may be put somewhere. */
const keyboardIsFree = () => document.activeElement === null || document.activeElement === document.body;

export type ProjectsList = ReturnType<typeof useProjectsList>;

/** The list of projects on the left as it is looked at: peeked at from its rail, its archive open, and where the keyboard is in it. */
export function useProjectsList({
  projects,
  folded,
  foldedParents,
  can,
}: {
  projects: readonly ProjectView[] | null;
  folded: boolean;
  foldedParents: ReadonlySet<string>;
  can: Host["can"];
}) {
  // A folded panel is peeked at from its rail (`useRailPeek`), by a pointer that stays there: one
  // that crosses the window's edge, or a rail between open columns, opens nothing. ProjectMenu
  // lives outside the Projects rail and keeps the list up until it closes.
  const peek = useRailPeek({ folded, panel: ".projects" });
  // Archived projects stay folded under their count until asked for, anew on each host.
  const [archivedOpen, setArchivedOpen] = useState(false);
  // An act on a project or parent moves its card to another group. Where the keyboard was on that
  // card/head: the group it follows it to, once the list shows the move.
  const following = useRef<FocusMove | null>(null);

  /** The keyboard, to `selector` in the list of projects: to the rail's arrow while the list is folded away. */
  const focus = (selector: string) => document.querySelector<HTMLElement>(folded && !peek.open ? ".sidebar .fold-icon" : selector)?.focus();
  const focusProject = (slug: string) => focus(`${cardOf(slug)} .project-select`);
  // Restore the invoking control after a move. An archived parent has no New thread button.
  const parentButton = useRef<ParentButton>("select");
  const focusParent = (parentKey: string, section?: ParentSection) => {
    const button = section === "archived" && parentButton.current === "add" ? "select" : parentButton.current;
    focus(`${parentHeadOf(parentKey, section)} .project-parent-${button}`);
  };

  // Once the list shows a card or parent moved to its new group, the keyboard that was on it follows:
  // to the card/head, or to the fold it went under. A closed thread may remain visible inside its
  // active parent card, so locate it within its parent's effective group as well.
  useEffect(() => {
    const moved = following.current;
    if (!moved || !projects) {
      return;
    }
    const inGroup = (one: ProjectView | undefined) => one !== undefined && projectGroup(one, can.routines) === moved.to;
    const toArchiveFold = moved.to === "archived" && !archivedOpen;
    if (moved.kind === "parent") {
      const parent = parentsOf(projects).find((each) => each.key === moved.parentKey);
      const allMoved =
        parent !== undefined && moved.slugs.length > 0 && moved.slugs.every((slug) => inGroup(parent.threads.find((each) => each.slug === slug)));
      if (!allMoved) {
        return;
      }
      following.current = null;
      if (!keyboardIsFree()) {
        return;
      }
      if (toArchiveFold) focus(".projects-archive-toggle");
      else focusParent(moved.parentKey, moved.to === "archived" ? "archived" : "open");
      return;
    }
    const one = projects.find((each) => each.slug === moved.slug);
    if (!one || !inGroup(one)) {
      return;
    }
    following.current = null;
    if (!keyboardIsFree()) {
      return;
    }
    if (toArchiveFold) {
      focus(".projects-archive-toggle");
    } else if (can.threads && one.workspace !== undefined && foldedParents.has(String(one.workspace.id))) {
      const { id } = one.workspace;
      const group = moved.to === "archived" ? "archived" : selectParentThreads(projects, { tellsClosed: can.routines, workspaceId: id }).openGroup;
      focus(`.project-group[data-group="${group}"] ${parentHeadOf(`ws:${id}`)} .project-parent-select`);
    } else {
      focusProject(moved.slug);
    }
    // Only a change of the list moves a card.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projects]);

  return {
    peek,
    archivedOpen,
    setArchivedOpen,
    focusProject,
    focusParent,
    rememberParentButton: (button: ParentButton) => {
      parentButton.current = button;
    },
    /** The move of a project's card, where the keyboard is on it: `null` where there is none to follow. */
    moveOfProject: (slug: string, to: keyof ProjectGroups): FocusMove | null =>
      document.querySelector(cardOf(slug))?.contains(document.activeElement) ? { kind: "project", slug, to } : null,
    /** The move of a parent project's threads `slugs`, where the keyboard is on that parent. */
    moveOfParent: (parentKey: string, section: ParentSection, slugs: string[], to: keyof ProjectGroups): FocusMove | null =>
      document.querySelector(parentHeadOf(parentKey, section))?.closest(".project-parent")?.contains(document.activeElement)
        ? { kind: "parent", parentKey, slugs, to }
        : null,
    follow: (move: FocusMove | null) => {
      if (move) following.current = move;
    },
    /** `move` did not come about. Another's, asked for since, is still followed. */
    unfollow: (move: FocusMove | null) => {
      if (following.current === move) following.current = null;
    },
    reset: () => {
      setArchivedOpen(false);
      parentButton.current = "select";
      following.current = null;
    },
  };
}
