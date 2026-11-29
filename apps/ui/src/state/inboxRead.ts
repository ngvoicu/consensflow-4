// The person's inbox, read once and shown.
//
// Reading the inbox marks what is read as read, on the board, for good. So the answer to a
// read is never dropped: whatever happened to the dialog while the board was asked (it was
// closed, the page drew it twice, the person went to another project), what was read is
// shown when it arrives. Read from a dialog's own mounting, the answer of a dialog that was
// gone by then was thrown away, and the messages in it were marked read and seen by nobody.

import type { MessageView } from "../bindings/MessageView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";

/** What the inbox dialog shows: nothing (shut), a read under way, what was read, or why not. */
export type InboxShown =
  | null
  | { project: string; reading: true }
  | { project: string; reading: false; messages: MessageView[]; problem: null }
  | { project: string; reading: false; messages: null; problem: string };

export interface InboxReadOptions {
  bridge: Bridge;
  onShown: (shown: InboxShown) => void;
  /** Something was read: the board's counts are no longer what they were. */
  onRead: () => void;
}

export class InboxRead {
  private readonly options: InboxReadOptions;
  /** The project whose inbox is being read, while a read is under way. */
  private reading: string | null = null;
  /** The person shut the dialog while the read was under way. */
  private shutMeanwhile = false;

  constructor(options: InboxReadOptions) {
    this.options = options;
  }

  /** Opens the inbox of a project and reads it. One read at a time: a second ask while one is under way shows that one. */
  open(project: string): void {
    if (this.reading !== null) {
      this.shutMeanwhile = false;
      this.options.onShown({ project: this.reading, reading: true });
      return;
    }
    this.reading = project;
    this.shutMeanwhile = false;
    this.options.onShown({ project, reading: true });
    void ask(this.options.bridge, project, { call: "inbox" }).then((answer) => {
      const shut = this.shutMeanwhile;
      this.reading = null;
      this.shutMeanwhile = false;
      if (answer.ok && answer.reply.reply === "inbox") {
        const messages = answer.reply.messages;
        this.options.onRead();
        // Shut meanwhile, and nothing was read: it stays shut. Anything that was read is
        // shown, shut or not: it is marked read now and would be seen nowhere else.
        if (shut && messages.length === 0) {
          return;
        }
        this.options.onShown({ project, reading: false, messages, problem: null });
      } else if (!shut) {
        this.options.onShown({ project, reading: false, messages: null, problem: answer.ok ? "the board answered something else" : answer.why });
      }
    });
  }

  /** The person shut the dialog. */
  shut(): void {
    if (this.reading !== null) {
      this.shutMeanwhile = true;
    }
    this.options.onShown(null);
  }
}
