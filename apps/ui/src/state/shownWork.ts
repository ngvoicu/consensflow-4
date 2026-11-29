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
};

export const NOTHING_SHOWN: ShownWork = { work: null, moved: false };

export type ShownEvent =
  /** Changes were drawn: these are of the work with this name. */
  | { kind: "shown"; work: string }
  /** The person says they looked at what is on the screen now. */
  | { kind: "looked" }
  /** The changes are off the screen: folded shut, or not readable. */
  | { kind: "hidden" };

export function shownWork(state: ShownWork, event: ShownEvent): ShownWork {
  switch (event.kind) {
    case "shown":
      if (state.work === event.work) {
        return state;
      }
      // The first work to be drawn is what the person opened. Work that takes its place
      // came under their eyes: it may be on the screen for a moment before a press.
      return { work: event.work, moved: state.work !== null || state.moved };
    case "looked":
      return state.moved ? { work: state.work, moved: false } : state;
    case "hidden":
      // Off the screen, nothing is shown; whether it had moved is kept, so that folding
      // the changes shut and open again is not a way past looking.
      return state.work === null ? state : { work: null, moved: state.moved };
  }
}

/** The work Accept names now: what is on the screen, once the person has looked at it. */
export function workToAccept(state: ShownWork): string | null {
  return state.moved ? null : state.work;
}
