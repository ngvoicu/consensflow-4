import type { ProjectView } from "../../bindings/ProjectView";
import { parentLabel, type ParentProject, projectGroup, projectSaid, selectParentThreads } from "../projectForms";
import { LEGACY_PROJECT_ITEMS, type ProjectMenuItem } from "../ProjectMenu";
import type { Host } from "./useHost";
import type { ParentSection } from "./useOverlays";

type Can = Pick<Host["can"], "archive" | "routines" | "threads">;

/** Every thread, including a sole Main, has the same menu for its current state. */
export function threadMenu(projects: readonly ProjectView[], slug: string, can: Can) {
  const one = projects.find((candidate) => candidate.slug === slug);
  if (!one) return null;
  const name = projectSaid(projects, one);
  if (!can.threads) return { name, items: LEGACY_PROJECT_ITEMS };
  const items: ProjectMenuItem[] = [{ action: "settings", label: "Thread settings…" }];
  if (!one.archived) items.push({ action: "fork", label: "Fork…" });
  items.push({ action: "rename", label: "Rename thread…" }, { action: "describe", label: "Description…" });
  const [first, ...rest] = threadActs(one, can);
  if (first) items.push({ ...first, separate: true }, ...rest);
  items.push({ action: "remove", label: "Remove thread…", danger: true });
  return { name, items };
}

function threadActs(one: ProjectView, can: Can): ProjectMenuItem[] {
  switch (projectGroup(one, can.routines)) {
    case "active":
      return [{ action: "close", label: "Close" }];
    case "paused":
      return [
        { action: "close", label: "Close" },
        { action: "resume", label: "Resume" },
      ];
    case "closed":
      return [{ action: "resume", label: "Resume" }, ...(can.archive ? [{ action: "archive", label: "Archive" } as const] : [])];
    case "archived":
      return can.archive ? [{ action: "restore", label: "Restore" }] : [];
  }
}

/** What the menu of a parent project's head offers, over all its threads in that section of the list. */
export function parentMenu(projects: readonly ProjectView[], parent: ParentProject, section: ParentSection, can: Can): { name: string; items: ProjectMenuItem[] } {
  const { open, closable } = selectParentThreads(parent.threads, { tellsClosed: can.routines });
  const items: ProjectMenuItem[] = [];
  if (can.threads && section === "open" && open.length > 0) {
    items.push({ action: "newThread", label: "New thread…" });
  }
  if (can.threads) {
    items.push({ action: "renameParent", label: "Rename project…" });
  }
  const separate = items.length > 0;
  if (section === "open" && closable.length > 0) {
    items.push({ action: "closeAll", label: "Close all", separate });
  } else if (can.archive) {
    items.push(section === "open" ? { action: "archiveParent", label: "Archive", separate } : { action: "restoreParent", label: "Restore", separate });
  }
  items.push({ action: "removeParent", label: "Remove project…", danger: true });
  return { name: parentLabel(projects, parent), items };
}
