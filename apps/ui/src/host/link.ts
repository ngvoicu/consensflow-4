// The window's one connection to the host, with what the pages need to know of it: whether
// it is there, and when everything shown must be asked for again.

import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "./bridge";

export type LinkState =
  | { kind: "connecting" }
  /** `since` counts up each time everything shown is to be asked for again. */
  | { kind: "connected"; hostVersion: string; since: number }
  /** Distinguishes clean host stop (`stopped`) from connect/protocol failure (`error`) (`ARCH-27`). */
  | { kind: "noHost"; why: string; reason: "stopped" | "error" };

export interface Link extends Bridge {
  state(): LinkState;
  onState(listener: () => void): () => void;
  dispose?(): void;
}

/** What the desktop shell hands the pages without being asked. */
type FromHost = { kind: "event"; event: HostEvent } | { kind: "behind" } | { kind: "gone" };

/** The part of the shell's interface the link uses: handed in, so a test can stand in. */
export interface ShellCalls {
  connect(onMessage: (message: FromHost) => void): Promise<HostResponse>;
  request(request: HostRequest): Promise<HostResponse>;
}

const MAX_BACKOFF_MS = 15_000;

/** A link through the desktop shell. It connects by itself, and again with exponential backoff when gone. */
export class ShellLink implements Link {
  private readonly shell: ShellCalls;
  private readonly retryMs: number;
  private current: LinkState = { kind: "connecting" };
  private since = 0;
  private tries = 0;
  private consecutiveFailures = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private readonly stateListeners = new Set<() => void>();
  private readonly eventListeners = new Set<(event: HostEvent) => void>();

  constructor(shell: ShellCalls, retryMs = 1500) {
    this.shell = shell;
    this.retryMs = retryMs;
    void this.connect();
  }

  state(): LinkState {
    return this.current;
  }

  onState(listener: () => void): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }

  onEvent(listener: (event: HostEvent) => void): () => void {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  request(request: HostRequest): Promise<HostResponse> {
    return this.shell.request(request);
  }

  /** Stops all reconnect timers and drops listeners (`ARCH-27`). */
  dispose(): void {
    this.disposed = true;
    this.tries += 1;
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.stateListeners.clear();
    this.eventListeners.clear();
  }

  private set(state: LinkState): void {
    if (this.disposed) {
      return;
    }
    this.current = state;
    for (const listener of this.stateListeners) {
      listener();
    }
  }

  private scheduleRetry(): void {
    if (this.disposed) {
      return;
    }
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
    }
    const factor = 2 ** Math.min(this.consecutiveFailures, 6);
    const delay = Math.min(this.retryMs * factor, MAX_BACKOFF_MS);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      void this.connect();
    }, delay);
  }

  private async connect(): Promise<void> {
    if (this.disposed) {
      return;
    }
    // Each try has its number. A connection's going is heard once, and only from the
    // connection this link is on: said again, or by an older one, it starts no second try.
    this.tries += 1;
    const mine = this.tries;
    const connection = { gone: false };
    try {
      const hello = await this.shell.connect((message) => {
        if (this.disposed) {
          return;
        }
        if (message.kind === "gone") {
          if (connection.gone || mine !== this.tries) {
            return;
          }
          connection.gone = true;
        }
        this.heard(message);
      });
      // The shell hands on what the host says before it answers the hello: a host that went
      // in that moment was said to be gone first, and the next try is under way already.
      if (this.disposed || connection.gone || mine !== this.tries) {
        return;
      }
      this.consecutiveFailures = 0;
      this.since += 1;
      this.set({
        kind: "connected",
        hostVersion: hello.kind === "hello" ? hello.host_version : "",
        since: this.since,
      });
    } catch (error) {
      if (this.disposed || mine !== this.tries) {
        return;
      }
      this.set({
        kind: "noHost",
        why: error instanceof Error ? error.message : String(error),
        reason: "error",
      });
      this.scheduleRetry();
      this.consecutiveFailures += 1;
    }
  }

  private heard(message: FromHost): void {
    if (this.disposed) {
      return;
    }
    switch (message.kind) {
      case "event":
        for (const listener of this.eventListeners) {
          listener(message.event);
        }
        return;
      case "behind":
        // Some of what the host said was missed: whoever shows something asks again.
        if (this.current.kind === "connected") {
          this.since += 1;
          this.set({ ...this.current, since: this.since });
        }
        return;
      case "gone":
        this.consecutiveFailures = 0;
        this.set({ kind: "noHost", why: "the host has stopped", reason: "stopped" });
        this.scheduleRetry();
        return;
    }
  }
}
