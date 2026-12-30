// What a terminal sends to the program in it, and whose it is.
//
// The board takes every byte the window sends into a pane for the person's own typing: it
// keeps its hands off that pane for ten seconds, and counts the text as a draft it must
// never send. So the window sends what the person typed, pasted or did with the mouse, and
// nothing else. A terminal emulator also sends bytes of its own: answers to the program's
// questions (what kind of terminal, where the cursor is, which colours), and reports the
// program asked for (the window got or lost focus). The host answers every question itself,
// and a pane's replayed history is full of old questions; none of these may go out.
//
// xterm.js sends everything through one function, and says there whether it was the
// person's input. That function is the one place this is decided.
//
// One kind of report is passed on: that the terminal got or lost focus. Six of the seven
// harnesses ask for it, and the host knows it for a report and not for typing.

/** What a terminal says when it gets and loses focus, to a program that asked. */
export const FOCUS_GOT = "\x1b[I";
export const FOCUS_LOST = "\x1b[O";

/**
 * What a key is sent as, when that is not what xterm.js would send; `null` for every key it
 * is left to. One key: Shift+Enter. xterm.js sends it as plain Enter, which sends the line.
 * It goes as a new line in what is being written, which sends nothing, and which the board
 * reads as one: a line feed, what a terminal sends for Ctrl+J (seen in each harness:
 * `live_newline_<harness>`). Grok Build alone, which drops a line feed on Windows, gets `ESC`
 * then Enter, what a terminal sends for Alt+Enter. That would send the draft in Pi, so a
 * terminal whose `harness` is not known gets the line feed.
 */
export function sentInstead(
  key: { type: string; key: string; shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean },
  harness?: string,
): string | null {
  const shiftEnterAlone = key.key === "Enter" && key.shiftKey && !key.ctrlKey && !key.altKey && !key.metaKey;
  if (key.type !== "keydown" || !shiftEnterAlone) {
    return null;
  }
  return harness === "grok" ? NEW_LINE_IN_GROKS_DRAFT : NEW_LINE_IN_THE_DRAFT;
}

/** A new line in what is being written, not the end of it. */
export const NEW_LINE_IN_THE_DRAFT = "\n";
const NEW_LINE_IN_GROKS_DRAFT = "\x1b\r";

/** A terminal as far as this file needs it: xterm.js, in a window or without one. */
export interface WithCore {
  // Not part of xterm.js's written interface, but what its own add-ons build on.
  _core?: {
    coreService?: {
      triggerDataEvent?: (data: string, wasUserInput?: boolean) => void;
    };
  };
}

/**
 * From now on the terminal sends only what the person typed, pasted or did with the mouse.
 * Throws when the terminal has no such one place: better no terminal than one that types
 * for the person.
 */
export function sendOnlyThePersonsInput(terminal: object): void {
  const service = (terminal as WithCore)._core?.coreService;
  const send = service?.triggerDataEvent;
  if (!service || typeof send !== "function") {
    throw new Error("this terminal has no one place where its input is sent from");
  }
  const sendAll = send.bind(service);
  service.triggerDataEvent = (data: string, wasUserInput = false) => {
    if (wasUserInput) {
      sendAll(data, true);
    } else if (data === FOCUS_GOT || data === FOCUS_LOST) {
      sendAll(data, false);
    }
  };
}
