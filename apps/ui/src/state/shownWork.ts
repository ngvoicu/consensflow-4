// Which of a task's work is on the screen, for Accept.
//
// Accept merges the work that was shown, and names it: the host gives each look at a task's
// changes the name of the work it is the picture of, and merges that work or nothing. The
// window reads the changes again whenever the board changes, so what it was last sent is
// not what the person last read. This keeps the two apart: the work on the screen, and
// whether it took the place of other work while the person had it open.

/** What is on the screen of a task's work. */
export type ShownWork = {
  /** The name of the work whose changes are on the screen; `null` while none are. */
  readonly work: string | null;
  /**
   * This work took the place of other work while the changes were open, and the person has
   * not said that they looked at it. Nothing is accepted until they have.
   */
  readonly moved: boolean;
  /**
   * The work that was on the screen when a reading of the changes failed and took it off:
   * the person had it before them, and did not put it away. What is drawn next is compared
   * with it. `null` when nothing was lost that way.
   */
  readonly last: string | null;
};

export const NOTHING_SHOWN: ShownWork = { work: null, moved: false, last: null };

export type ShownEvent =
  /** Changes were drawn: these are of the work with this name. */
  | { kind: "shown"; work: string }
  /** The person says they looked at what is on the screen now. */
  | { kind: "looked" }
  /** The person put the changes away: folded them shut, or closed the drawer. */
  | { kind: "hidden" }
  /** A reading of the changes failed: they are off the screen, and not by the person's hand. */
  | { kind: "unreadable" };

export function shownWork(state: ShownWork, event: ShownEvent): ShownWork {
  switch (event.kind) {
    case "shown": {
      if (state.work === event.work) {
        return state;
      }
      // The first work to be drawn is what the person opened. Work that takes the place of
      // other work came under their eyes: of what is on the screen, or of what a failed
      // reading took off it. It may be on the screen for a moment before a press.
      const before = state.work ?? state.last;
      return { work: event.work, moved: state.moved || (before !== null && before !== event.work), last: null };
    }
    case "looked":
      return state.moved ? { ...state, moved: false } : state;
    case "hidden":
      // Put away by the person, nothing is shown, and what they open next is what they
      // see. Whether it had moved is kept, so that folding the changes shut and open again
      // is not a way past looking.
      return state.work === null && state.last === null ? state : { work: null, moved: state.moved, last: null };
    case "unreadable":
      return { work: null, moved: state.moved, last: state.work ?? state.last };
  }
}

/** The work Accept names now: what is on the screen, once the person has looked at it. */
export function workToAccept(state: ShownWork): string | null {
  return state.moved ? null : state.work;
}
