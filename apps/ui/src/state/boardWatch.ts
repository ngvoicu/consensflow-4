// One project's board, kept as the host has it.
//
// The host announces each change of a board with a number that counts up, and a board says
// which number it is as of. So the window asks for the board once, and again whenever a
// number is announced that is later than the board it has; never twice at once, and never
// for a change it already shows.

import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { Bridge } from "../host/bridge";

export interface BoardWatchOptions {
  bridge: Bridge;
  /** The project's short name. */
  project: string;
  onBoard: (board: BoardView) => void;
  /** The board could not be read, and why. */
  onProblem?: (why: string) => void;
}

export class BoardWatch {
  private readonly options: BoardWatchOptions;
  private stopListening: (() => void) | null = null;
  /** The number the board on the screen is as of; none until one is there. */
  private shown: number | null = null;
  /** The latest number announced. */
  private announced = 0;
  private asking = false;
  /** Asked for while an asking was under way: asked again when that one is back. */
  private askAgain = false;
  private stopped = false;

  constructor(options: BoardWatchOptions) {
    this.options = options;
  }

  start(): void {
    this.stopListening = this.options.bridge.onEvent((event) => this.heard(event));
    void this.ask();
  }

  stop(): void {
    this.stopped = true;
    this.stopListening?.();
    this.stopListening = null;
  }

  /** Asks for the board again whatever was announced: after something this window did. */
  refresh(): void {
    if (this.asking) {
      this.askAgain = true;
    } else {
      void this.ask();
    }
  }

  private heard(event: HostEvent): void {
    if (event.event !== "boardChanged" || event.project !== this.options.project) {
      return;
    }
    this.announced = Math.max(this.announced, event.change);
    if (this.shown !== null && event.change <= this.shown) {
      return;
    }
    if (!this.asking) {
      void this.ask();
    }
  }

  private async ask(): Promise<void> {
    this.asking = true;
    this.askAgain = false;
    // A removed board answers with an error. Retry only for something newer than this
    // request, or the same announcement would keep asking for that board without end.
    let readThrough = this.announced;
    try {
      const reply = await this.options.bridge.request({
        op: "board",
        member: null,
        project: this.options.project,
        call: { call: "show" },
        session: null,
      });
      if (this.stopped) {
        return;
      }
      if (reply.kind === "board" && reply.reply.reply === "board") {
        readThrough = reply.reply.board.change;
        this.shown = readThrough;
        this.options.onBoard(reply.reply.board);
      } else if (reply.kind === "error") {
        this.options.onProblem?.(reply.message);
      } else {
        this.options.onProblem?.(`the host answered ${reply.kind}`);
      }
    } catch (error) {
      if (!this.stopped) {
        this.options.onProblem?.(error instanceof Error ? error.message : String(error));
      }
    } finally {
      this.asking = false;
    }
    if (this.stopped) {
      return;
    }
    // Announced, or asked for, while that asking was under way.
    if (this.askAgain || this.announced > readThrough) {
      void this.ask();
    }
  }
}
