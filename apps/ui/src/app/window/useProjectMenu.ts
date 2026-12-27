import { useMemo } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { Back, ProjectAction } from "../ProjectMenu";
import { type ParentProject, parentsOf, selectParentThreads } from "../projectForms";
import { parentMenu, threadMenu } from "./projectMenuItems";
import type { ProjectMoves } from "./projectMoves";
import type { Host } from "./useHost";
import type { Overlays, ParentSection } from "./useOverlays";
import type { ProjectsList } from "./useProjectsList";
import type { ShownProject } from "./useShownProject";

/** The menu open in the list on the left: what it offers, and what each choice does. */
export function useProjectMenu({
  projects,
  can,
  overlays,
  shown,
  list,
  moves,
}: {
  projects: readonly ProjectView[] | null;
  can: Host["can"];
  overlays: Overlays;
  shown: ShownProject;
  list: ProjectsList;
  moves: ProjectMoves;
}) {
  const { menu, setMenu, setDialog } = overlays;
  const parents = useMemo(() => parentsOf(projects ?? []), [projects]);
  const parentOf = (key: string) => parents.find((one) => one.key === key);

  const contents = () => {
    if (!menu) return null;
    if (menu.kind === "thread") return threadMenu(projects ?? [], menu.slug, can);
    const parent = parentOf(menu.parentKey);
    return parent ? parentMenu(parent, menu.section, can) : null;
  };

  const chooseOnParent = (parent: ParentProject, section: ParentSection, action: ProjectAction) => {
    const { open } = selectParentThreads(parent.threads);
    const source = open.find((one) => one.slug === shown.project) ?? open[0] ?? parent.threads[0];
    if (!source) return;
    const from = { fromMenu: true, parentKey: parent.key, parentSection: section };
    const move = (act: "close" | "archive" | "restore") => {
      list.focusParent(parent.key, section);
      void moves.moveParent(parent, section, act);
    };
    switch (action) {
      case "newThread":
        return setDialog({ kind: "thread", mode: "new", sourceSlug: source.slug, ...from });
      case "renameParent":
        return setDialog({ kind: "rename", slug: source.slug, workspace: true, ...from });
      case "closeAll":
        return move("close");
      case "archiveParent":
        return move("archive");
      case "restoreParent":
        return move("restore");
      case "removeParent":
        return setDialog({ kind: "remove", slug: source.slug, parentName: parent.name, targets: parent.threads.map((one) => ({ ...one })), ...from });
      default:
        return;
    }
  };

  const chooseOnThread = (slug: string, action: ProjectAction) => {
    switch (action) {
      case "newThread":
        return setDialog({ kind: "thread", mode: "new", sourceSlug: slug, fromMenu: true });
      case "fork":
        return setDialog({ kind: "thread", mode: "fork", sourceSlug: slug, fromMenu: true });
      case "close":
      case "resume":
      case "archive":
      case "restore":
        list.focusProject(slug);
        void moves.moveProject(slug, action);
        return;
      case "settings":
        shown.goTo(slug);
        return setDialog({ kind: "settings", slug, fromMenu: true });
      case "rename":
      case "describe":
        return setDialog({ kind: action, slug, fromMenu: true });
      case "remove":
        return overlays.openRemove(slug, true);
      default:
        return;
    }
  };

  return {
    /** The menu's name and items, and where it is open: `null` where none is. */
    contents: contents(),
    choose: (action: ProjectAction) => {
      setMenu(null);
      if (menu?.kind === "thread") {
        chooseOnThread(menu.slug, action);
      } else if (menu) {
        const parent = parentOf(menu.parentKey);
        if (parent) chooseOnParent(parent, menu.section, action);
      }
    },
    /** The menu shuts with nothing chosen: the keyboard goes back to what it is of, at once or unless it went elsewhere. */
    close: (back: Back) => {
      setMenu(null);
      if (!menu) return;
      const restore = () => (menu.kind === "parent" ? list.focusParent(menu.parentKey, menu.section) : list.focusProject(menu.slug));
      if (back === "now") {
        restore();
        return;
      }
      setTimeout(() => {
        const focused = document.activeElement;
        if (focused === null || focused === document.body) {
          restore();
        }
      });
    },
  };
}
