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
    }
  };
}
