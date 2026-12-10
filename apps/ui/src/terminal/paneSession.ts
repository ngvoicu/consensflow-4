// One pane of the host's, as one terminal in the window shows it and types into it.
//
// What comes out of the pane is put on the screen in the host's order, each piece once.
// What the person types goes into the pane one piece at a time, in the order typed, each
// piece whole: the board on the host reads a draft out of these writes, and two keys merged
// into one write, or one paste cut into two, would be read as something else.
//
// The host gives each showing a number, and a showing is ended by its number. A window
// shows a pane afresh by ending the old terminal and beginning a new one in the same
// moment, and the old one's ending reaches the host second: it names the old showing, and
// the new one goes on.

import type { HostEvent } from "../bindings/HostEvent";
import type { Osc7501Record } from "../bindings/Osc7501Record";
import type { PaneSummary } from "../bindings/PaneSummary";
import { type Bridge, fromBase64, toBase64 } from "../host/bridge";

/** The most one piece of input may hold. A paste over this is refused whole, never cut. */
export const MAX_INPUT_BYTES = 1024 * 1024;

/** The smallest grid a terminal is fitted to, or a pane is told it has (`A2-14`, `#18`). */
export const MIN_COLS = 20;
export const MIN_ROWS = 4;

/** Whether a proposed grid is big enough to fit a terminal to; a hidden or squeezed box is not. */
export function usableGrid(grid: { cols: number; rows: number } | undefined): grid is { cols: number; rows: number } {
  return grid !== undefined && grid.cols >= MIN_COLS && grid.rows >= MIN_ROWS;
}

/** The pieces as one, in their order. */
function joined(pieces: readonly Uint8Array[]): Uint8Array | undefined {
  if (pieces.length === 0) {
    return undefined;
  }
  const whole = new Uint8Array(pieces.reduce((sum, piece) => sum + piece.length, 0));
  let at = 0;
  for (const piece of pieces) {
    whole.set(piece, at);
    at += piece.length;
  }
  return whole;
}

/** What a session needs of the terminal that shows the pane. */
export interface Screen {
  write(data: Uint8Array): void;
  /** Clears everything shown and every mode set, as a terminal just opened. */
  reset(): void;
  /**
   * The size the pane's program drew its history at, given before that history is written:
   * a terminal with no room of its own yet (hidden, `0×0`) takes it, so the history is not
   * wrapped into a grid it was never drawn for.
   */
  size?(cols: number, rows: number): void;
}

export interface PaneSessionOptions {
  bridge: Bridge;
  paneId: string;
  screen: Screen;
  /** Host identity of the connection; enables incremental `since_seq` resume when `bootId` matches (`RM-06`). */
  hostId?: string | undefined;
  bootId?: string | undefined;
  /** Bounded ordered input pipeline depth (1 for local, up to 8 for WAN remote typing, `RM-06`). */
  maxInFlight?: number | undefined;
  onStatus?: (root: Osc7501Record | null, subs: Osc7501Record[]) => void;
  onExited?: (exitCode: number | null) => void;
  /** Input that did not go into the pane, and why. */
  onNotSent?: (why: string) => void;
  /** Input that went into the pane with nothing given up since it was typed: an earlier `onNotSent` is past. */
  onSent?: () => void;
  /** Called when a truncated replay/resync reset the terminal ("Partial scrollback restored", `RM-06`). */
  onTruncated?: () => void;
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
  /** The number the host gave this showing; its ending names it. */
  private showing: number | null = null;
  /** Counts the times this was shown: an answer to an earlier asking is not this showing's. */
  private askings = 0;
  /** The ending of this showing, once it has begun. */
  private ending: Promise<void> | null = null;
  /** Whether what is typed now is still taken: not once the showing is being ended. */
  private taking = false;
  /** Ordered bounded input queue (`maxInFlight`, `RM-06`). */
  private readonly maxInFlight: number;
  private readonly pendingWrites: Array<{ data: Uint8Array; failuresBefore: number }> = [];
  private inFlightWrites = 0;
  private drainResolvers: Array<() => void> = [];
  /** Counts up when a write fails: what was typed behind it is not sent. */
  private failures = 0;
  /** Last attached host identity so reconnects to the same `bootId` resume via `since_seq` (`RM-06`). */
  private attachedHostId: string | undefined;
  private attachedBootId: string | undefined;
  /** Buffered chunks while a `paneReplayChunk` stream is being reassembled (`RM-02`/`RM-06`). */
  private replayChunks: Uint8Array[] = [];
  private waitingReplayChunks = false;
  /** The pane's size when this showing began: the history in chunks is written at it. */
  private replaySize: { cols: number; rows: number } | null = null;

  constructor(options: PaneSessionOptions) {
    this.options = options;
    this.bridge = options.bridge;
    this.paneId = options.paneId;
    this.screen = options.screen;
    this.maxInFlight = Math.max(1, Math.min(8, options.maxInFlight ?? 1));
    this.attachedHostId = options.hostId;
    this.attachedBootId = options.bootId;
  }

  /** Shows the pane's history and, from then on, what it writes. */
  async attach(): Promise<PaneSummary> {
    return this.attachFrom(null);
  }

  /**
   * Incrementally resyncs an already-mounted terminal after `FromHost::Behind` or reconnect
   * using `since_seq = shownUpTo`, avoiding full terminal teardown/flicker (`ARCH-27`).
   */
  async resync(): Promise<PaneSummary> {
    return this.attachFrom(this.shownUpTo);
  }

  /**
   * Boot-aware reconnect (`RM-06`): resumes incrementally via `since_seq` when `(hostId, bootId)`
   * matches the last attach, and falls back to a full fresh attach when the host rebooted or changed.
   */
  async resyncFor(hostId?: string, bootId?: string): Promise<PaneSummary> {
    const sameBoot =
      (this.attachedHostId === undefined && hostId === undefined && this.attachedBootId === undefined && bootId === undefined) ||
      (this.attachedHostId === hostId && this.attachedBootId === bootId && bootId !== undefined && bootId !== "");
    this.attachedHostId = hostId;
    this.attachedBootId = bootId;
    if (!sameBoot) {
      // The whole history comes again: `attachFrom` gives the screen the pane's size first.
      this.screen.reset();
      this.shownUpTo = null;
      return this.attachFrom(null);
    }
    return this.attachFrom(this.shownUpTo);
  }

  private async attachFrom(sinceSeq: number | null): Promise<PaneSummary> {
    // Listening begins before the question is asked: what the pane writes while the
    // history is on its way must not be lost, and may arrive before the history does.
    // Shown again while its last showing is still being ended: that ending goes first.
    if (this.ending !== null) {
      await this.ending.catch(() => undefined);
    }
    const previousShowing = this.showing;
    const incremental = sinceSeq !== null;
    if (!incremental) {
      this.shownUpTo = null;
    }
    this.early = [];
    this.ending = null;
    this.askings += 1;
    const asking = this.askings;
    this.stopListening?.();
    this.stopListening = this.bridge.onEvent((event) => this.heard(event));
    let reply;
    try {
      reply = await this.bridge.request({ op: "paneAttach", pane_id: this.paneId, since_seq: sinceSeq });
    } catch (error) {
      if (asking === this.askings) {
        this.stopListening?.();
        this.stopListening = null;
      }
      throw error;
    }
    if (reply.kind !== "paneAttached") {
      // Only when this asking is still the one that counts: a later one listens by now.
      if (asking === this.askings) {
        this.stopListening?.();
        this.stopListening = null;
      }
      throw new Error(reply.kind === "error" ? reply.message : `the host answered ${reply.kind}`);
    }
    if (this.ending !== null || asking !== this.askings) {
      // The terminal went while its history was on the way. The host has begun sending and
      // has heard of no ending: it is told now, by this showing's number. Nothing is
      // written on a terminal that is gone.
      void this.bridge.request({ op: "paneDetach", pane_id: this.paneId, attach: reply.attach }).catch(() => undefined);
      return reply.pane;
    }
    if (previousShowing !== null && previousShowing !== reply.attach) {
      void this.bridge.request({ op: "paneDetach", pane_id: this.paneId, attach: previousShowing }).catch(() => undefined);
    }
    this.attached = true;
    this.showing = reply.attach;
    this.taking = true;
    this.replayChunks = [];
    this.waitingReplayChunks = reply.replay_chunked;
    this.replaySize = { cols: reply.pane.cols, rows: reply.pane.rows };
    // Size even when the replay is empty so live output written into a hidden pane never lands in 80×24 (`B1`).
    this.sizeForHistory();
    if (reply.truncated) {
      if (incremental) {
        this.screen.reset();
      }
      this.options.onTruncated?.();
    }
    if (!reply.replay_chunked) {
      const bytes = fromBase64(reply.replay_base64);
      if (bytes.length > 0) {
        this.screen.write(bytes);
      }
      this.shownUpTo = reply.replay_end_seq;
      this.options.onStatus?.(reply.pane.rootStatus, reply.pane.subStatuses);
      const early = this.early;
      this.early = [];
      for (const event of early) {
        this.show(event);
      }
    } else {
      this.options.onStatus?.(reply.pane.rootStatus, reply.pane.subStatuses);
      // Drain any replay chunks that already arrived while PaneAttached was in flight.
      const early = this.early;
      this.early = [];
      for (const event of early) {
        if (event.event === "paneReplayChunk") {
          this.show(event);
        } else {
          this.early.push(event);
        }
      }
    }
    if (!reply.pane.alive) {
      this.options.onExited?.(reply.pane.exitCode);
    }
    return reply.pane;
  }

  /** Gives the screen the pane's size before its history is written on it. */
  private sizeForHistory(): void {
    const size = this.replaySize;
    if (size !== null && size.cols > 0 && size.rows > 0) {
      this.screen.size?.(size.cols, size.rows);
    }
  }

  private heard(event: HostEvent): void {
    if (!("pane_id" in event) || event.pane_id !== this.paneId) {
      return;
    }
    if (this.waitingReplayChunks) {
      if (event.event === "paneReplayChunk") {
        this.show(event);
      } else {
        this.early.push(event);
      }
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
      case "paneReplayChunk": {
        if (this.showing !== null && event.attach !== 0 && event.attach !== this.showing) {
          return;
        }
        const chunk = fromBase64(event.data_base64);
        if (chunk.length > 0) {
          this.replayChunks.push(chunk);
        }
        if (!event.done) {
          return;
        }
        const chunks = this.replayChunks;
        this.replayChunks = [];
        const wasInitial = this.waitingReplayChunks;
        this.waitingReplayChunks = false;
        if (event.truncated) {
          if (!wasInitial) {
            this.screen.reset();
            this.sizeForHistory();
          }
          this.options.onTruncated?.();
        }
        // One write for the whole history, so the screen is never painted part way through it.
        const whole = chunks.length === 1 ? chunks[0] : joined(chunks);
        if (whole !== undefined) {
          this.screen.write(whole);
        }
        this.shownUpTo = event.end_seq;
        if (wasInitial && this.early.length > 0) {
          const queued = this.early;
          this.early = [];
          for (const queuedEvent of queued) {
            this.show(queuedEvent);
          }
        }
        return;
      }
      case "paneResync":
        // The host says this client fell behind. What it sends is everything since the
        // last piece it had sent; when some of that is gone for good, the screen starts
        // again from nothing, since what it shows no longer joins up.
        if (event.truncated) {
          this.screen.reset();
          this.options.onTruncated?.();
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
   * one write into the pane, in the order of the calls. Supports bounded ordered pipelining
   * (`maxInFlight` up to 8 for WAN remote sessions, `RM-06`) while keeping exact chunk boundaries.
   */
  typed(data: Uint8Array): void {
    if (!this.taking || data.length === 0) {
      return;
    }
    if (data.length > MAX_INPUT_BYTES) {
      // Cut in two it would no longer be one paste to whoever reads it.
      this.options.onNotSent?.(
        `that is ${data.length} bytes at once, more than the ${MAX_INPUT_BYTES} a terminal here takes; nothing of it was sent`,
      );
      return;
    }
    this.pendingWrites.push({ data, failuresBefore: this.failures });
    this.pumpWrites();
  }

  private pumpWrites(): void {
    while (this.inFlightWrites < this.maxInFlight && this.pendingWrites.length > 0) {
      const next = this.pendingWrites.shift();
      if (!next) {
        break;
      }
      if (this.failures !== next.failuresBefore || !this.attached) {
        continue;
      }
      const request = { op: "paneInput", pane_id: this.paneId, data_base64: toBase64(next.data) } as const;
      this.inFlightWrites += 1;
      void this.bridge
        .request(request)
        .then((reply) => {
          if (reply.kind === "error") {
            this.failed(reply.message);
          } else if (this.failures === next.failuresBefore) {
            // Only input typed after the last failure says it is past: one already on its way
            // when an earlier write failed (`maxInFlight` > 1) does not.
            this.options.onSent?.();
          }
        })
        .catch((error: unknown) => {
          // Mid-flight transport drop: never auto-retype; honestly surface delivery uncertainty (`RM-04`).
          const why = error instanceof Error ? error.message : String(error);
          this.failures += 1;
          this.options.onNotSent?.(`Input delivery unknown (connection dropped): ${why}`);
        })
        .finally(() => {
          this.inFlightWrites -= 1;
          this.pumpWrites();
          if (this.inFlightWrites === 0 && this.pendingWrites.length === 0) {
            const waiters = this.drainResolvers;
            this.drainResolvers = [];
            for (const resolve of waiters) {
              resolve();
            }
          }
        });
    }
    if (this.inFlightWrites === 0 && this.pendingWrites.length === 0 && this.drainResolvers.length > 0) {
      const waiters = this.drainResolvers;
      this.drainResolvers = [];
      for (const resolve of waiters) {
        resolve();
      }
    }
  }

  private failed(why: string): void {
    this.failures += 1;
    this.options.onNotSent?.(`the terminal did not take what was typed: ${why}`);
  }

  /** Resolves when everything typed so far has gone into the pane, or was given up. */
  sent(): Promise<void> {
    if (this.inFlightWrites === 0 && this.pendingWrites.length === 0) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      this.drainResolvers.push(resolve);
    });
  }

  /** Tells the pane's program how much room its terminal has in the window. */
  async resize(cols: number, rows: number): Promise<void> {
    if (!this.attached) {
      return;
    }
    await this.bridge.request({ op: "paneResize", pane_id: this.paneId, cols, rows });
  }

  /**
   * Ends the showing. The pane itself goes on in the host. Nothing more is shown from this
   * moment: the terminal may already be gone. What was typed before this is still sent
   * first: a key pressed a moment before a terminal is closed was pressed. A showing whose
   * history has not come yet is ended when it does (`attach`).
   */
  detach(): Promise<void> {
    this.ending ??= this.end();
    return this.ending;
  }

  private async end(): Promise<void> {
    this.taking = false;
    this.stopListening?.();
    this.stopListening = null;
    if (!this.attached) {
      return;
    }
    await this.sent();
    this.attached = false;
    const showing = this.showing;
    this.showing = null;
    await this.bridge.request({ op: "paneDetach", pane_id: this.paneId, attach: showing });
  }
}
