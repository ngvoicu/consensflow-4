import { useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { useLatest } from "../hooks";
import type { SettingsSection, ThreadMode } from "../ProjectDialogs";
import { type ParentProject, parentsOf } from "../projectForms";

/** Where a parent project's head is in the list: a parent with threads open and archived has one in each. */
export type ParentSection = "open" | "archived";

/** Return the keyboard to the invoking sidebar control after a menu action or the New thread shortcut. */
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
  | ({ kind: "remove"; sessionScope: string; slug: string; parentName?: string; targets: ProjectView[] } & FromMenu)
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
export function useOverlays(projects: readonly ProjectView[] | null, sessionScope: string, onSaid: (words: string) => void) {
  const [scope, setScope] = useState(sessionScope);
  const [dialog, setDialog] = useState<WindowDialog | null>(null);
  const dialogNow = useLatest(dialog);
  // Whether the Remove dialog is exporting or removing: it stays through what the live list tells meanwhile.
  const removing = useRef(false);
  const [menu, setMenu] = useState<OpenMenu | null>(null);

  const reset = () => {
    removing.current = false;
    setDialog(null);
    setMenu(null);
  };
  // A direct change of host identity bypasses machineSwitch. Drop its overlays before rendering
  // any children on the new host, even if a slug or workspace ID is reused there.
  if (scope !== sessionScope) {
    setScope(sessionScope);
    if (dialog?.kind === "remove") onSaid("Removal stopped because the host changed. Check the original host before trying again.");
    reset();
  }

  return {
    dialog,
    dialogNow,
    setDialog,
    menu,
    setMenu,
    setRemoving: (busy: boolean) => {
      removing.current = busy;
    },
    /** Keep the originating workspace with each slug, including when opened from the shown board. */
    openRemove: (slug: string, from: FromMenu, source?: { parent?: ParentProject; boardProject?: ProjectView }) => {
      const target = source?.boardProject ?? projects?.find((one) => one.slug === slug);
      if (!target) return;
      const parent = source?.parent;
      const targets = (parent?.threads ?? [target]).map((one) => ({
        ...one,
        ...(one.workspace && { workspace: { ...one.workspace } }),
      }));
      setDialog({ kind: "remove", sessionScope, slug, targets, ...(parent && { parentName: parent.name }), ...from });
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
    reset,
  };
}
