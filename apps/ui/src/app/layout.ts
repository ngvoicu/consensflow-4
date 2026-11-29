// How the window is laid out, kept in this browser: the projects and the terminals fold away
// to a rail, the board folds away for the terminals, and the divider between the board and
// the terminals sets how they share the width. The terminals' share is of the whole window
// less the divider, half to start with: the projects' panel and the board have the rest, so
// opening or folding the projects gives the board the room and resizes no terminal.

/** The divider's own width between the board and the terminals. */
export const DIVIDER = 18;
/** The board keeps this much, and leaves the terminals theirs beside the divider. */
export const BOARD_LEAST = 280;
export const DOCK_LEAST = 300;

export type Panel = "projects" | "board" | "dock";

export interface Folds {
  projects: boolean;
  board: boolean;
  dock: boolean;
}

/** The board and the terminals share one space: folding one brings the other back. */
const OPPOSITE: Partial<Record<Panel, Panel>> = { board: "dock", dock: "board" };

/** `folds` with `panel` folded if it was shown, and shown if it was folded. */
export function toggled(folds: Folds, panel: Panel): Folds {
  if (folds[panel]) {
    return { ...folds, [panel]: false };
  }
  const other = OPPOSITE[panel];
  return other ? { ...folds, [panel]: true, [other]: false } : { ...folds, [panel]: true };
}

/** The board at `pixels` wide, held between what it keeps and what leaves the terminals theirs. */
export function boardWithin(pixels: number, room: number): number {
  return Math.round(Math.min(Math.max(pixels, BOARD_LEAST), Math.max(BOARD_LEAST, room - DOCK_LEAST - DIVIDER)));
}

/**
 * The terminals' share of the window for a board `board` wide in a room `room` wide: of the
 * whole window less the divider, which opening or folding the projects leaves as it is.
 */
export function shareFor(board: number, room: number, windowWidth: number): number {
  return Math.min(Math.max((room - DIVIDER - board) / (windowWidth - DIVIDER), 0), 1);
}

/** A share this browser kept, when it is one; else none. */
export function keptShare(kept: string | null): number | null {
  const share = Number(kept);
  return kept !== null && share > 0 && share < 1 ? share : null;
}

// What this browser keeps. Storage may be missing or refuse: the layout is then the page's
// own until it is reloaded.

const key = (name: string) => `cf4.layout.${name}`;

export function kept(name: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key(name)) ?? null;
  } catch {
    return null;
  }
}

export function keep(name: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key(name), value);
  } catch {
    // No storage.
  }
}

export const SHARE = "dock-share-of-window";

export function keptFolds(): Folds {
  return { projects: kept("projects") === "hidden", board: kept("board") === "hidden", dock: kept("dock") === "hidden" };
}

export function keepFolds(folds: Folds): void {
  for (const panel of ["projects", "board", "dock"] as const) {
    keep(panel, folds[panel] ? "hidden" : "shown");
  }
}
