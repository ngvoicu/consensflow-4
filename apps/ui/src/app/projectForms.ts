// What the project dialogs and the project's menu work out for themselves. The rules are
// the board's: a name that is refused is refused there, and said where it was typed.

import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";

/** The most a project's name and description hold; the board refuses more. */
export const NAME_MOST = 100;
export const DESCRIPTION_MOST = 200;

/**
 * The person's own arguments for a harness, one on each line: a line is one argument as it
 * is written, spaces and quotes and all. Empty lines are no arguments.
 */
export function argsFromLines(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line.trim() !== "");
}

export function linesFromArgs(args: string[]): string {
  return args.join("\n");
}

/** The name a project gets when none is given: its folder's own. */
export function nameFromFolder(dir: string): string {
  const parts = dir.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts.at(-1) ?? "";
}

/** The room a menu keeps between itself and the window's edge. */
const EDGE = 8;

/** Where a menu of `size` asked for at `at` is put, to be whole inside a window of `room`. */
export function placedWithin(at: number, size: number, room: number): number {
  return Math.max(EDGE, Math.min(at, room - size - EDGE));
}

/** A member's fields as a dialog holds them. */
export interface MemberDraft {
  name: string;
  harness: string;
  model: string;
  /** Arguments, one on each line. */
  args: string;
  /** A Chief's or a lead's "do with your own hands". */
  ownHands: boolean;
}

export function draftOf(member: MemberView): MemberDraft {
  return { name: member.name, harness: member.harness, model: member.model ?? "", args: linesFromArgs(member.args), ownHands: member.ownHands };
}

export function specOf(draft: MemberDraft, role: MemberSpec["role"]): MemberSpec {
  return {
    name: draft.name.trim(),
    role,
    harness: draft.harness,
    model: draft.model.trim() === "" ? null : draft.model.trim(),
    args: argsFromLines(draft.args),
    ownHands: role !== "worker" && draft.ownHands,
  };
}

/**
 * The project to show when the list of projects changes: the one shown, while it is in the
 * list; the one just started, until the list has heard of it; otherwise the first. `null`
 * keeps what is shown.
 */
export function projectToShow(listed: string[] | null, shown: string | null, justStarted: string | null): string | null {
  if (!listed || listed.length === 0 || (shown !== null && listed.includes(shown))) {
    return null;
  }
  if (shown !== null && shown === justStarted) {
    return null;
  }
  return listed[0] ?? null;
}

/** The most leads a project has; the board refuses more. */
export const LEADS_MOST = 3;

/** Whether the menu key was pressed: the context-menu key, or Shift+F10 where there is none. */
export function isMenuKey(event: { key: string; shiftKey: boolean }): boolean {
  return event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey);
}

/** The item a menu's arrow keys go to from `at` among `count`; `null` for any other key. */
export function menuItemAfter(key: string, at: number, count: number): number | null {
  const last = count - 1;
  switch (key) {
    case "ArrowDown":
      return at >= last ? 0 : at + 1;
    case "ArrowUp":
      return at <= 0 ? last : at - 1;
    case "Home":
      return 0;
    case "End":
      return last;
    default:
      return null;
  }
}
