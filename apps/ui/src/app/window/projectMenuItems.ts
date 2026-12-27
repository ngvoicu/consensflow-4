import type { ProjectView } from "../../bindings/ProjectView";
import { parentLabel, type ParentProject, projectGroup, projectSaid, selectParentThreads } from "../projectForms";
import type { ProjectMenuItem } from "../ProjectMenu";
import type { ParentSection } from "./useOverlays";

/** Every thread, including a sole Main, has the same menu for its current state. */
export function threadMenu(projects: readonly ProjectView[], slug: string) {
  const one = projects.find((candidate) => candidate.slug === slug);
  if (!one) return null;
  const name = projectSaid(projects, one);
  const items: ProjectMenuItem[] = [{ action: "settings", label: "Thread settings…" }];
  if (!one.archived) items.push({ action: "fork", label: "Fork…" });
  items.push({ action: "rename", label: "Rename thread…" }, { action: "describe", label: "Description…" });
  const [first, ...rest] = threadActs(one);
  if (first) items.push({ ...first, separate: true }, ...rest);
  items.push({ action: "remove", label: "Remove thread…", danger: true });
  return { name, items };
}

function threadActs(one: ProjectView): ProjectMenuItem[] {
  switch (projectGroup(one)) {
    case "active":
      return [{ action: "close", label: "Close" }];
    case "paused":
      return [
        { action: "close", label: "Close" },
        { action: "resume", label: "Resume" },
      ];
    case "closed":
      return [
        { action: "resume", label: "Resume" },
        { action: "archive", label: "Archive" },
      ];
    case "archived":
      return [{ action: "restore", label: "Restore" }];
  }
}

/** What the menu of a parent project's head offers, over all its threads in that section of the list. */
export function parentMenu(projects: readonly ProjectView[], parent: ParentProject, section: ParentSection): { name: string; items: ProjectMenuItem[] } {
  const { open, closable } = selectParentThreads(parent.threads);
  const items: ProjectMenuItem[] = [];
  if (section === "open" && open.length > 0) {
    items.push({ action: "newThread", label: "New thread…" });
  }
  items.push({ action: "renameParent", label: "Rename project…" });
  if (section === "archived") {
    items.push({ action: "restoreParent", label: "Restore", separate: true });
  } else {
    items.push(closable.length > 0 ? { action: "closeAll", label: "Close all", separate: true } : { action: "archiveParent", label: "Archive", separate: true });
  }
  items.push({ action: "removeParent", label: "Remove project…", danger: true });
  return { name: parentLabel(projects, parent), items };
}
