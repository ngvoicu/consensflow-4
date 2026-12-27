import type { ProjectView } from "../../bindings/ProjectView";
import { hasSiblingThreads, type ParentProject, projectGroup, projectSaid, selectParentThreads } from "../projectForms";
import type { ProjectMenuItem } from "../ProjectMenu";
import type { Host } from "./useHost";
import type { ParentSection } from "./useOverlays";

type Can = Pick<Host["can"], "archive" | "routines" | "threads">;

/** What the menu of a project or thread offers, by its group and whether it has threads beside it. */
export function threadMenu(projects: readonly ProjectView[], slug: string, can: Can): { name: string; items: ProjectMenuItem[] } {
  const one = projects.find((candidate) => candidate.slug === slug);
  const hasThreads = Boolean(can.threads && one && hasSiblingThreads(projects, one));
  const startsThreads = Boolean(can.threads && one && !one.archived);
  const items: ProjectMenuItem[] = [];
  if (startsThreads) {
    items.push({ action: "newThread", label: "New thread…" }, { action: "fork", label: "Fork…" });
  }
  items.push(
    { action: "rename", label: "Rename…", ...(startsThreads ? { separate: true } : {}) },
    { action: "describe", label: "Description…" },
    { action: "settings", label: "Project settings…" },
  );
  if (one && hasThreads) {
    const [first, ...rest] = threadActs(one, can);
    if (first) items.push({ ...first, separate: true }, ...rest);
  }
  items.push({ action: "remove", label: hasThreads ? "Remove thread…" : "Remove project…", danger: true });
  return { name: one ? projectSaid(projects, one) : slug, items };
}

/** A thread's own acts, by its group: its parent's card has none for one thread alone. */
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
export function parentMenu(parent: ParentProject, section: ParentSection, can: Can): { name: string; items: ProjectMenuItem[] } {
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
  return { name: parent.name, items };
}
