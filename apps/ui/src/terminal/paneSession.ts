// One pane of the host's, as one terminal in the window shows it and types into it.
//
// What comes out of the pane is put on the screen in the host's order, each piece once.
// What the person types goes into the pane one piece at a time, in the order typed, each
// piece whole: the board on the host reads a draft out of these writes, and two keys merged
// into one write, or one paste cut into two, would be read as something else.

import type { HostEvent } from "../bindings/HostEvent";
import type { Osc7501Record } from "../bindings/Osc7501Record";
import type { PaneSummary } from "../bindings/PaneSummary";
import { type Bridge, fromBase64, toBase64 } from "../host/bridge";

/** The most one piece of input may hold. A paste over this is refused whole, never cut. */
export const MAX_INPUT_BYTES = 1024 * 1024;

/** What a session needs of the terminal that shows the pane. */
export interface Screen {
  write(data: Uint8Array): void;
  /** Clears everything shown and every mode set, as a terminal just opened. */
  reset(): void;
}

export interface PaneSessionOptions {
  bridge: Bridge;
  paneId: string;
  screen: Screen;
  /** A pane that is only looked at: nothing typed in the window goes into it. */
  readOnly?: boolean;
  onStatus?: (root: Osc7501Record | null, subs: Osc7501Record[]) => void;
  onExited?: (exitCode: number | null) => void;
  /** Input that did not go into the pane, and why. */
  onNotSent?: (why: string) => void;
}

type PaneEvent = Extract<HostEvent, { pane_id: string }>;

export class PaneSession {
  private readonly bridge: Bridge;
  private readonly paneId: string;
  private readonly screen: Screen;
  private readonly options: PaneSessionOptions;
  /** The last piece of output on the screen; not known until the pane's history is. */
  private shownUpTo: number | null = null;
  /** What the host said of this pane before its history arrived. */
  private early: PaneEvent[] = [];
  private stopListening: (() => void) | null = null;
  private attached = false;
  /** Whether what is typed now is still taken: not once the showing is being ended. */
  private taking = false;
  /** The writes into the pane, one behind the other. */
  private writes: Promise<void> = Promise.resolve();
  /** Counts up when a write fails: what was typed behind it is not sent. */
  private failures = 0;
  readOnly: boolean;

  constructor(options: PaneSessionOptions) {
    this.options = options;
    this.bridge = options.bridge;
    this.paneId = options.paneId;
    this.screen = options.screen;
    this.readOnly = options.readOnly ?? false;
  }

  /** Shows the pane's history and, from then on, what it writes. */
  async attach(): Promise<PaneSummary> {
    // Listening begins before the question is asked: what the pane writes while the
    // history is on its way must not be lost, and may arrive before the history does.
    // Shown afresh: nothing of an earlier showing counts.
    this.shownUpTo = null;
    this.early = [];
    this.stopListening?.();
    this.stopListening = this.bridge.onEvent((event) => this.heard(event));
    let reply;
    try {
      reply = await this.bridge.request({ op: "paneAttach", pane_id: this.paneId, since_seq: null });
    } catch (error) {
      this.stopListening();
      this.stopListening = null;
      throw error;
    }
    if (reply.kind !== "paneAttached") {
      this.stopListening();
      this.stopListening = null;
      throw new Error(reply.kind === "error" ? reply.message : `the host answered ${reply.kind}`);
    }
    this.attached = true;
    this.taking = true;
    this.screen.write(fromBase64(reply.replay_base64));
    this.shownUpTo = reply.pane.seq;
    this.options.onStatus?.(reply.pane.rootStatus, reply.pane.subStatuses);
    const early = this.early;
    this.early = [];
    for (const event of early) {
      this.show(event);
    }
    if (!reply.pane.alive) {
      this.options.onExited?.(reply.pane.exitCode);
    }
    return reply.pane;
  }

  private heard(event: HostEvent): void {
    if (!("pane_id" in event) || event.pane_id !== this.paneId) {
      return;
    }
    if (this.shownUpTo === null) {
      this.early.push(event);
      return;
    }
    this.show(event);
  }

  private show(event: PaneEvent): void {
    switch (event.event) {
      case "paneOutput":
        // Each piece once, and never an older one after a newer.
        if (this.shownUpTo !== null && event.seq <= this.shownUpTo) {
          return;
        }
        this.screen.write(fromBase64(event.data_base64));
        this.shownUpTo = event.seq;
        return;
      case "paneResync":
        // The host says this client fell behind. What it sends is everything since the
        // last piece it had sent; when some of that is gone for good, the screen starts
        // again from nothing, since what it shows no longer joins up.
        if (event.truncated) {
          this.screen.reset();
        }
        this.screen.write(fromBase64(event.data_base64));
        this.shownUpTo = event.seq;
        return;
      case "paneStatus":
        this.options.onStatus?.(event.root_status, event.sub_statuses);
        return;
      case "paneExited":
        this.options.onExited?.(event.exit_code);
        return;
    }
  }

  /**
   * What the person typed, pasted or did with the mouse, as the terminal gave it: one call,
   * one write into the pane, in the order of the calls. Nothing is sent for a pane that is
   * only looked at, or after the session has ended.
   */
  typed(data: Uint8Array): void {
    if (!this.taking || this.readOnly || data.length === 0) {
      return;
    }
    if (data.length > MAX_INPUT_BYTES) {
      // Cut in two it would no longer be one paste to whoever reads it.
      this.options.onNotSent?.(
        `that is ${data.length} bytes at once, more than the ${MAX_INPUT_BYTES} a terminal here takes; nothing of it was sent`,
      );
      return;
    }
    const request = { op: "paneInput", pane_id: this.paneId, data_base64: toBase64(data) } as const;
    const failuresBefore = this.failures;
    this.writes = this.writes.then(async () => {
      // Typed behind a write that failed: it was meant to follow that one.
      if (this.failures !== failuresBefore || !this.attached) {
        return;
      }
      try {
        const reply = await this.bridge.request(request);
        if (reply.kind === "error") {
          this.failed(reply.message);
        }
      } catch (error) {
        this.failed(error instanceof Error ? error.message : String(error));
      }
    });
  }

  private failed(why: string): void {
    this.failures += 1;
    this.options.onNotSent?.(`the terminal did not take what was typed: ${why}`);
  }

  /** Resolves when everything typed so far has gone into the pane, or was given up. */
  sent(): Promise<void> {
    return this.writes;
  }

  /** Tells the pane's program how much room its terminal has in the window. */
  async resize(cols: number, rows: number): Promise<void> {
    if (!this.attached) {
      return;
    }
    await this.bridge.request({ op: "paneResize", pane_id: this.paneId, cols, rows });
  }

  /**
   * Ends the showing. The pane itself goes on in the host. What was typed before this is
   * still sent first: a key pressed a moment before a terminal is closed was pressed.
   */
  async detach(): Promise<void> {
    if (!this.attached) {
      return;
    }
    this.taking = false;
    await this.writes;
    this.attached = false;
    this.stopListening?.();
    this.stopListening = null;
    await this.bridge.request({ op: "paneDetach", pane_id: this.paneId });
  }
}
