import { useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { useLatest } from "../hooks";
import type { SettingsSection, ThreadMode } from "../ProjectDialogs";
import { parentsOf } from "../projectForms";

/** Where a parent project's head is in the list: a parent with threads open and archived has one in each. */
export type ParentSection = "open" | "archived";

/** What a dialog was opened from, for the keyboard to go back to: a menu of the list, of a thread or of a parent project. */
interface FromMenu {
  fromMenu: boolean;
  parentKey?: string;
  parentSection?: ParentSection;
}

/** A dialog open over the window. */
export type WindowDialog =
  | { kind: "stack"; title: string; tasks: string[] }
  | { kind: "newProject" }
  | { kind: "specs" }
  | { kind: "memory" }
  | { kind: "appSettings"; section: SettingsSection; quotaScope?: string | undefined }
  | { kind: "addMachine" }
  | { kind: "machineSettings" }
  | { kind: "updates" }
  | { kind: "teamInbox"; taskId?: string | undefined }
  /** `initialRound`: straight to the report of that round. `initialRoutineId`: the list, with that routine marked. */
  | { kind: "routines"; initialRound?: number; initialRoutineId?: number }
  | { kind: "settings"; slug: string; fromMenu: boolean; editMember?: string }
  | ({ kind: "rename"; slug: string; workspace?: boolean } & FromMenu)
  | { kind: "describe"; slug: string; fromMenu: boolean }
  /** `targets` are kept as they were when it opened: the live list shrinks as each thread is removed. */
  | ({ kind: "remove"; slug: string; parentName?: string; targets: ProjectView[] } & FromMenu)
  | ({ kind: "thread"; mode: ThreadMode; sourceSlug: string } & FromMenu);

/** Open context menu on either a project/thread row or a multi-thread parent head. */
export type OpenMenu =
  | { kind: "thread"; slug: string; x: number; y: number }
  | { kind: "parent"; parentKey: string; section: ParentSection; x: number; y: number };

/**
 * Whether a dialog is about the project `slug` while it is the one shown: its stack, specs,
 * memory, routines and Team inbox, and what was opened for it by name. The window's own (machines, updates, a
 * new project, the app's settings) are not.
 */
function dialogOfProject(dialog: WindowDialog, slug: string): boolean {
  switch (dialog.kind) {
    case "stack":
    case "specs":
    case "memory":
    case "routines":
    case "teamInbox":
      return true;
    case "rename":
    case "describe":
    case "settings":
      return dialog.slug === slug;
    case "remove":
      return dialog.targets.some((one) => one.slug === slug);
    case "thread":
      return dialog.sourceSlug === slug;
    default:
      return false;
  }
}

export type Overlays = ReturnType<typeof useOverlays>;

/** What is open over the window: one dialog, and the menu of the list on the left. */
export function useOverlays(projects: readonly ProjectView[] | null) {
  const [dialog, setDialog] = useState<WindowDialog | null>(null);
  const dialogNow = useLatest(dialog);
  // Whether the Remove dialog is exporting or removing: it stays through what the live list tells meanwhile.
  const removing = useRef(false);
  const [menu, setMenu] = useState<OpenMenu | null>(null);

  return {
    dialog,
    dialogNow,
    setDialog,
    menu,
    setMenu,
    setRemoving: (busy: boolean) => {
      removing.current = busy;
    },
    /** Opens the Remove dialog on one thread, or project, as it now is. `fallback`: where the list does not name it. */
    openRemove: (slug: string, fromMenu: boolean, fallback?: ProjectView) => {
      const target = projects?.find((one) => one.slug === slug) ?? fallback;
      if (target) setDialog({ kind: "remove", slug, fromMenu, targets: [{ ...target }] });
    },
    /** Shuts `opened`, and answers whether it was still the one open: what it says late shuts no other. */
    shut: (opened: WindowDialog): boolean => {
      if (dialogNow.current !== opened) {
        return false;
      }
      setDialog((now) => (now === opened ? null : now));
      return true;
    },
    /** The projects `slugs` are archived: what is open on one of them goes with it. */
    archived: (slugs: readonly string[]) => {
      setDialog((was) => (was && slugs.some((slug) => dialogOfProject(was, slug)) ? null : was));
      setMenu((was) => (was?.kind === "thread" && slugs.includes(was.slug) ? null : was));
    },
    /**
     * The shown project `slug` is gone from the list: what was open on it goes too, and the window's
     * own dialogs (machines, updates, a new project, the app's settings) stay, as does a busy
     * Remove dialog actively deleting multiple threads.
     */
    gone: (slug: string) =>
      setDialog((was) => (was && dialogOfProject(was, slug) && !(was.kind === "remove" && removing.current) ? null : was)),
    /** A project's menu goes with its project, shown or not, unless it was only just started. */
    listed: (list: readonly ProjectView[], justStarted: string | null) =>
      setMenu((was) => {
        if (was === null) return null;
        const there =
          was.kind === "thread"
            ? was.slug === justStarted || list.some((one) => one.slug === was.slug)
            : parentsOf(list).some((one) => one.key === was.parentKey);
        return there ? was : null;
      }),
    reset: () => {
      removing.current = false;
      setDialog(null);
      setMenu(null);
    },
  };
}
