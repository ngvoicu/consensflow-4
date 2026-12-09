// The window's one connection to the host, with what the pages need to know of it: whether
// it is there, and when everything shown must be asked for again.

import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "./bridge";

export interface HostIdentityInfo {
  hostId: string;
  bootId: string;
  os: string;
  arch: string;
  hostname: string;
  homeDir: string;
  pathSep: string;
  capabilities: string[];
}

export type TerminalLinkCode = "hostKeyUnknown" | "authRequired" | "protocolIncompatible";

export interface HostHealth {
  status: "connected" | "degraded" | "unreachable";
  missedPongs: number;
  lastSeenMs: number;
}

export type LinkState =
  | { kind: "connecting" }
  /** `since` counts up each time everything shown is to be asked for again. */
  | { kind: "connected"; hostVersion: string; since: number; host?: HostIdentityInfo; health?: HostHealth }
  /** Distinguishes clean host stop (`stopped`), retryable failure (`error`), and terminal errors (`terminal`). */
  | { kind: "noHost"; why: string; reason: "stopped" | "error" | "terminal"; terminalCode?: TerminalLinkCode };

export interface Link extends Bridge {
  state(): LinkState;
  onState(listener: () => void): () => void;
  retryNow?(): void;
  /**
   * Holds off reconnecting while the host is stopped on purpose (a restart, an update): a host
   * that goes meanwhile is shown as stopped and not asked for again until `resumeReconnect()`
   * or `retryNow()`.
   */
  pauseReconnect?(): void;
  /** Ends `pauseReconnect()`: a host that went meanwhile is connected to again at once. */
  resumeReconnect?(): void;
  dispose?(): void;
}

/** What the desktop shell hands the pages without being asked. */
type FromHost =
  | { kind: "event"; event: HostEvent }
  | { kind: "behind" }
  | { kind: "health"; status: "connected" | "degraded" | "unreachable"; missedPongs: number; lastSeenMs: number }
  | { kind: "gone" };

/** The part of the shell's interface the link uses: handed in, so a test can stand in. */
export interface ShellCalls {
  connect(onMessage: (message: FromHost) => void): Promise<HostResponse>;
  request(request: HostRequest): Promise<HostResponse>;
}

const BACKOFF_STEPS_MS = [500, 1000, 2000, 5000, 15_000] as const;
const MAX_BACKOFF_MS = 15_000;

const DURABLE_BOARD_MUTATIONS = new Set([
  "projectAdd",
  "projectStart",
  "projectClose",
  "projectResume",
  "projectRename",
  "projectDescribe",
  "projectRemove",
  "specsSet",
  "projectSpecsSet",
  "memberAdd",
  "memberSwitch",
  "memberToBackup",
  "memberNewSession",
  "memberRemove",
  "memberChange",
  "memberTier",
  "memberBackup",
  "memberHands",
  "taskNew",
  "taskAssign",
  "taskAccept",
  "taskRework",
  "taskCheck",
  "taskFinish",
  "taskCancel",
  "taskDelete",
  "tasksDeleteFinished",
  "say",
  "ask",
  "answer",
  "inbox",
  "messageApprove",
  "messageDecline",
]);

function classifyTerminalError(why: string): TerminalLinkCode | null {
  const lower = why.toLowerCase();
  if (lower.includes("ssh-host-key-unknown") || lower.includes("host key verification failed") || lower.includes("host identification has changed")) {
    return "hostKeyUnknown";
  }
  if (lower.includes("ssh-auth-required") || lower.includes("permission denied") || lower.includes("authentication failed")) {
    return "authRequired";
  }
  if (lower.includes("protocol-mismatch") || lower.includes("expected protocol") || lower.includes("speaks protocol")) {
    return "protocolIncompatible";
  }
  return null;
}

function nextOpId(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `op-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

/** A link through the desktop shell. It connects by itself, and again with bounded exponential backoff + jitter when gone. */
export class ShellLink implements Link {
  private readonly shell: ShellCalls;
  private readonly retryMs: number | null;
  private current: LinkState = { kind: "connecting" };
  private since = 0;
  private tries = 0;
  private consecutiveFailures = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectPaused = false;
  private disposed = false;
  private readonly stateListeners = new Set<() => void>();
  private readonly eventListeners = new Set<(event: HostEvent) => void>();

  constructor(shell: ShellCalls, retryMs?: number) {
    this.shell = shell;
    this.retryMs = retryMs ?? null;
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
    if (request.op === "board" && !request.op_id && DURABLE_BOARD_MUTATIONS.has(request.call.call)) {
      return this.shell.request({ ...request, op_id: nextOpId() });
    }
    return this.shell.request(request);
  }

  /** Immediately retries after a terminal or transient failure (`RM-04`). */
  retryNow(): void {
    if (this.disposed) {
      return;
    }
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.reconnectPaused = false;
    this.consecutiveFailures = 0;
    this.set({ kind: "connecting" });
    void this.connect();
  }

  /** Holds off every reconnect until `resumeReconnect()` or `retryNow()`. */
  pauseReconnect(): void {
    this.reconnectPaused = true;
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  /** Reconnects as before; at once when the host went (or could not be reached) meanwhile. */
  resumeReconnect(): void {
    if (!this.reconnectPaused) {
      return;
    }
    this.reconnectPaused = false;
    if (this.disposed) {
      return;
    }
    if (this.current.kind === "noHost" && this.current.reason !== "terminal") {
      this.retryNow();
    }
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
    if (this.disposed || this.reconnectPaused) {
      return;
    }
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
    }
    let delay: number;
    if (this.retryMs !== null) {
      const factor = 2 ** Math.min(this.consecutiveFailures, 6);
      delay = Math.min(this.retryMs * factor, MAX_BACKOFF_MS);
    } else {
      const idx = Math.min(this.consecutiveFailures, BACKOFF_STEPS_MS.length - 1);
      const base = BACKOFF_STEPS_MS[idx] ?? MAX_BACKOFF_MS;
      // Bounded ±20% jitter avoids thundering-herd reconnect storms over WAN (`RM-04`).
      const jitter = 0.8 + Math.random() * 0.4;
      delay = Math.min(Math.round(base * jitter), MAX_BACKOFF_MS);
    }
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      void this.connect();
    }, delay);
  }

  private async connect(): Promise<void> {
    if (this.disposed) {
      return;
    }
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
      if (this.disposed || connection.gone || mine !== this.tries) {
        return;
      }
      this.consecutiveFailures = 0;
      this.since += 1;
      const host: HostIdentityInfo | undefined =
        hello.kind === "hello" && (hello.host_id || hello.boot_id || hello.os)
          ? {
              hostId: hello.host_id,
              bootId: hello.boot_id,
              os: hello.os,
              arch: hello.arch,
              hostname: hello.hostname,
              homeDir: hello.home_dir,
              pathSep: hello.path_sep,
              capabilities: hello.capabilities,
            }
          : undefined;
      this.set({
        kind: "connected",
        hostVersion: hello.kind === "hello" ? hello.host_version : "",
        since: this.since,
        ...(host ? { host } : {}),
      });
    } catch (error) {
      if (this.disposed || mine !== this.tries) {
        return;
      }
      const why = error instanceof Error ? error.message : String(error);
      const terminalCode = classifyTerminalError(why);
      if (terminalCode !== null) {
        // Stop retrying immediately on terminal host-key, auth, or protocol incompatibility (`RM-04`).
        this.set({ kind: "noHost", why, reason: "terminal", terminalCode });
        return;
      }
      this.set({ kind: "noHost", why, reason: "error" });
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
      case "health":
        if (this.current.kind === "connected") {
          this.set({
            ...this.current,
            health: { status: message.status, missedPongs: message.missedPongs, lastSeenMs: message.lastSeenMs },
          });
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
