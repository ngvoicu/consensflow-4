// The window's one connection to the host, with what the pages need to know of it: whether
// it is there, and when everything shown must be asked for again.

import type { BoardCall } from "../bindings/BoardCall";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { RoutineSchedule } from "../bindings/RoutineSchedule";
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
  /** `expectedConnectionGen`: the connection of the shell's the request is for, where it is for one only. */
  request(request: HostRequest, expectedConnectionGen?: number): Promise<HostResponse>;
}

const BACKOFF_STEPS_MS = [500, 1000, 2000, 5000, 15_000] as const;
const MAX_BACKOFF_MS = 15_000;

const DURABLE_BOARD_MUTATIONS = new Set([
  "projectStart",
  "projectThreadStart",
  "projectClose",
  "projectResume",
  "projectRetryQuota",
  "projectArchive",
  "projectRestore",
  "projectRename",
  "projectDescribe",
  "projectAutoQuotaRecovery",
  "projectRemove",
  "specsSet",
  "projectSpecsSet",
  "globalRulesSet",
  "defaultTeamSet",
  "teamApplyDefault",
  "defaultCounselSet",
  "memberAdd",
  "membersAdd",
  "memberSwitch",
  "memberRetry",
  "memberVerifyAccess",
  "memberRetrySchedule",
  "memberRetryCancel",
  "memberRemove",
  "memberChange",
  "memberTier",
  "memberConsensusSet",
  "taskNew",
  "taskAssign",
  "taskEdit",
  "taskAccept",
  "taskRework",
  "taskFinish",
  "taskCancel",
  "taskDelete",
  "tasksDeleteFinished",
  "say",
  "ask",
  "answer",
  "questionDismiss",
  "inbox",
  "messageApprove",
  "messageRevise",
  "messageDecline",
  "counselCopy",
  "memorySave",
  "memoryWithdraw",
  "nativeSpecCreate",
  "nativeSpecUpdate",
  "nativeSpecSetStatus",
  "nativeSpecCriterionAccept",
  "nativeSpecLinkTask",
  "nativeSpecUnlinkTask",
  "nativeSpecLinkMemory",
  "nativeSpecUnlinkMemory",
  "consensusAsk",
  "consensusAmend",
  "consensusNote",
  "consensusClose",
  "consensusReply",
  "consensusClarify",
  "consensusSkip",
  "consensusSummarizeNow",
  "routineSave",
  "routineDraft",
  "routineSetEnabled",
  "routineRemove",
  "routineRunNow",
]);

/**
 * Non-idempotent live browser and desktop side-effect calls: gated on capability before send,
 * never auto-keyed, and never routed through `requestKeyed` / reconnect replay even when a caller
 * manually passes `op_id`.
 */
const NON_REPLAYABLE_BOARD_CALLS = new Set(["browserRun", "browserDiagnose", "desktopRun", "desktopDone"]);

/**
 * Durable calls whose reconnect replay requires a strictly matching non-empty `hostId` on both
 * the original and reconnected Hello (`A -> A`), refusing replay on `A -> ""`, `"" -> B`, `"" -> ""`,
 * and `A -> B` even when capabilities match.
 */
function requiresStrictHostId(call: BoardCall): boolean {
  switch (call.call) {
    case "projectThreadStart":
    case "memorySave":
    case "memoryWithdraw":
    case "nativeSpecCreate":
    case "nativeSpecUpdate":
    case "nativeSpecSetStatus":
    case "nativeSpecCriterionAccept":
    case "nativeSpecLinkTask":
    case "nativeSpecUnlinkTask":
    case "nativeSpecLinkMemory":
    case "nativeSpecUnlinkMemory":
    case "routineSave":
    case "routineDraft":
    case "routineSetEnabled":
    case "routineRemove":
    case "routineRunNow":
      return true;
    case "projectStart":
      return !!call.sessions?.length;
    case "memberAdd":
      return call.session_id !== undefined;
    case "taskNew":
      return call.checks !== undefined || call.blind === true || !!call.specs?.length;
    case "taskEdit":
      return call.checks !== undefined;
    case "taskFinish":
      return call.memory !== undefined;
    default:
      return false;
  }
}

/**
 * What a board change needs its host to advertise beyond its protocol, as cf4's `needs_of` says:
 * what the person is told when the host does not (`refused`, nothing sent), and when the same host
 * reconnected without it after the change may have reached it (`refusedAgain`).
 */
interface Need {
  capability: string;
  refused: string;
  refusedAgain: string;
}

const DISMISSING_QUESTIONS: Need = {
  capability: "question-dismiss",
  refused: "This host does not support dismissing questions.",
  refusedAgain: "The reconnected host does not support dismissing questions. We could not confirm whether the question was dismissed.",
};

// A Counsel's draft revised, or approved as of the revision reviewed (`T-606`): a host without
// "message-revise" would drop `reviewed` and could send what was not reviewed.
const REVISED_DRAFTS: Need = {
  capability: "message-revise",
  refused: "This host does not support revised drafts. Nothing was sent.",
  refusedAgain: "The reconnected host does not support revised drafts. It was not sent again; we could not confirm whether the draft was approved.",
};

const archivingProjects = (done: "archived" | "restored"): Need => ({
  capability: "project-archive",
  refused: "This host does not support archiving projects. Nothing was sent.",
  refusedAgain: `The reconnected host does not support archiving projects. It was not sent again; we could not confirm whether the project was ${done}.`,
});

const projectThreadsNeed = (done: "thread was started" | "project was renamed"): Need => ({
  capability: "project-threads",
  refused: "This host does not support project threads. Nothing was sent.",
  refusedAgain: `The reconnected host does not support project threads. It was not sent again; we could not confirm whether the ${done}.`,
});

const TASK_OUTCOMES: Need = {
  capability: "task-outcomes",
  refused: "This host does not support partial or blocked task outcomes. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support partial or blocked task outcomes. It was not sent again; we could not confirm whether the first try was applied.",
};

const PROJECT_MEMORY_SEARCH: Need = {
  capability: "project-memory",
  refused: "This host does not support project memory. Nothing was sent.",
  refusedAgain: "The reconnected host does not support project memory.",
};

const PROJECT_MEMORY_SAVE: Need = {
  capability: "project-memory",
  refused: "This host does not support project memory. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support project memory. It was not sent again; we could not confirm whether the memory entry was saved.",
};

const PROJECT_MEMORY_WITHDRAW: Need = {
  capability: "project-memory",
  refused: "This host does not support project memory. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support project memory. It was not sent again; we could not confirm whether the memory entry was withdrawn.",
};

const PROJECT_MEMORY_ATTACHED: Need = {
  capability: "project-memory",
  refused: "This host does not support project memory. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support project memory. It was not sent again. We could not confirm whether the task was finished or its memory saved.",
};

const taskChecksNeed = (done: "created" | "updated"): Need => ({
  capability: "task-checks",
  refused: "This host does not support check references or blind tasks. Nothing was sent.",
  refusedAgain: `The reconnected host does not support check references or blind tasks. It was not sent again; we could not confirm whether the task was ${done}.`,
});

const TASK_SPEC_LINKS: Need = {
  capability: "task-spec-links",
  refused: "This host does not support linking specs at task creation. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support linking specs at task creation. It was not sent again. We could not confirm whether the task was created.",
};

const continueSessionIdNeed = (done: "project was started" | "member was hired"): Need => ({
  capability: "continue-session-id",
  refused: "This host does not support continuing an existing session ID. Nothing was sent.",
  refusedAgain: `The reconnected host does not support continuing an existing session ID. It was not sent again; we could not confirm whether the ${done}.`,
});

const NATIVE_SPECS_READ: Need = {
  capability: "native-specs",
  refused: "This host does not support native specs. Nothing was sent.",
  refusedAgain: "The reconnected host does not support native specs.",
};

const NATIVE_SPECS_WRITE: Need = {
  capability: "native-specs",
  refused: "This host does not support native specs. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support native specs. It was not sent again; we could not confirm whether the spec change was saved.",
};

const ROUTINES_READ: Need = {
  capability: "routines",
  refused: "This host does not support routines. Nothing was sent.",
  refusedAgain: "The reconnected host does not support routines.",
};

const ROUTINES_WRITE: Need = {
  ...ROUTINES_READ,
  refusedAgain:
    "The reconnected host does not support routines. It was not sent again; we could not confirm whether the routine was changed or run.",
};

const ROUTINE_DRAFTS: Need = {
  capability: "routine-draft",
  refused: "This host does not support routine drafts. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support routine drafts. It was not sent again; we could not confirm whether the draft was saved.",
};

const ROUTINE_ON_DEMAND: Need = {
  capability: "routine-on-demand",
  refused: "This host does not support on-demand routines. Nothing was sent.",
  refusedAgain:
    "The reconnected host does not support on-demand routines. It was not sent again; we could not confirm whether the routine was saved.",
};

/** Whether a routine has no schedule and runs only by hand (`RoutineSchedule::is_on_demand` in cf-proto). */
export function isOnDemand({ days, times, timezone }: RoutineSchedule): boolean {
  return days.length === 0 && times.length === 0 && timezone.trim() === "";
}

const BROWSER_USE_NEED: Need = {
  capability: "browser-use",
  refused: "This host does not support CF4 browser use. Nothing was sent.",
  refusedAgain: "The reconnected host does not support CF4 browser use.",
};

const COMPUTER_USE_NEED: Need = {
  capability: "computer-use",
  refused: "This host does not support CF4 computer use. Nothing was sent.",
  refusedAgain: "The reconnected host does not support CF4 computer use.",
};

const HOST_CAPABILITIES_NEED: Need = {
  capability: "host-capabilities",
  refused: "This host does not support host capability settings. Nothing was sent.",
  refusedAgain: "The reconnected host does not support host capability settings.",
};

/**
 * What a request to the host itself needs it to advertise. None of these is a board change: each
 * is sent once, on the connection it was asked on, and never again on a reconnect. That holds for
 * `hostBrowserProvision` too, whose install the host goes on with by itself when the window drops.
 */
function hostNeedsOf(request: HostRequest): Need[] {
  switch (request.op) {
    case "hostCapabilitiesGet":
    case "hostCapabilitiesSet":
    case "hostCapabilitiesVerify":
    case "hostBrowserProvision":
      return [HOST_CAPABILITIES_NEED];
    case "browserAuthStatus":
    case "browserAuthOpen":
    case "browserAuthResume":
    case "browserAuthStop":
    case "browserAuthClear":
    case "browserLoginDismiss":
    case "browserViewerStart":
    case "browserViewerInput":
    case "browserViewerStop":
      return [BROWSER_USE_NEED];
    case "desktopLeaseStatus":
    case "desktopLeaseForceStop":
    case "desktopSuperviseArm":
    case "desktopSuperviseRenew":
      return [COMPUTER_USE_NEED];
    default:
      return [];
  }
}

function needsOf(call: BoardCall): Need[] {
  switch (call.call) {
    case "questionDismiss":
      return [DISMISSING_QUESTIONS];
    case "messageRevise":
      return [REVISED_DRAFTS];
    case "messageApprove":
      return call.reviewed === undefined ? [] : [REVISED_DRAFTS];
    case "projectStart":
      return call.sessions?.length ? [continueSessionIdNeed("project was started")] : [];
    case "projectThreadStart":
      return [projectThreadsNeed("thread was started")];
    case "projectRename":
      // Any host gives a thread a name of its own.
      return call.workspace === true ? [projectThreadsNeed("project was renamed")] : [];
    case "memberAdd":
      return call.session_id !== undefined ? [continueSessionIdNeed("member was hired")] : [];
    case "projectArchive":
      return [archivingProjects("archived")];
    case "projectRestore":
      return [archivingProjects("restored")];
    case "memorySearch":
      return [PROJECT_MEMORY_SEARCH];
    case "memorySave":
      return [PROJECT_MEMORY_SAVE];
    case "memoryWithdraw":
      return [PROJECT_MEMORY_WITHDRAW];
    case "taskNew": {
      const needs: Need[] = [];
      if (call.checks !== undefined || call.blind === true) {
        needs.push(taskChecksNeed("created"));
      }
      if (call.specs?.length) {
        needs.push(TASK_SPEC_LINKS);
      }
      return needs;
    }
    case "taskEdit":
      return call.checks !== undefined ? [taskChecksNeed("updated")] : [];
    case "taskAccept":
      return call.outcome === "partial" || call.outcome === "blocked" ? [TASK_OUTCOMES] : [];
    case "taskFinish": {
      const needs: Need[] = [];
      if (call.outcome === "partial" || call.outcome === "blocked") {
        needs.push(TASK_OUTCOMES);
      }
      if (call.memory !== undefined) {
        needs.push(PROJECT_MEMORY_ATTACHED);
      }
      return needs;
    }
    case "nativeSpecList":
    case "nativeSpecGet":
    case "nativeSpecExport":
      return [NATIVE_SPECS_READ];
    case "nativeSpecCreate":
    case "nativeSpecUpdate":
    case "nativeSpecSetStatus":
    case "nativeSpecCriterionAccept":
    case "nativeSpecLinkTask":
    case "nativeSpecUnlinkTask":
    case "nativeSpecLinkMemory":
    case "nativeSpecUnlinkMemory":
      return [NATIVE_SPECS_WRITE];
    case "routineList":
    case "routineRuns":
    case "routinePreview":
      return [ROUTINES_READ];
    case "routineSetEnabled":
    case "routineRemove":
    case "routineRunNow":
      return [ROUTINES_WRITE];
    case "routineSave":
    case "routineDraft": {
      const needs = [call.call === "routineSave" ? ROUTINES_WRITE : ROUTINE_DRAFTS];
      if (isOnDemand(call.routine.schedule)) needs.push(ROUTINE_ON_DEMAND);
      return needs;
    }
    case "browserRun":
    case "browserDiagnose":
      return [BROWSER_USE_NEED];
    case "desktopRun":
    case "desktopStatus":
    case "desktopDone":
      return [COMPUTER_USE_NEED];
    default:
      return [];
  }
}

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

/**
 * How long a board change cut off by a dropped connection waits for the same host to be connected
 * again before it fails with the drop's own error.
 */
const OP_REPLAY_WAIT_MS = 10_000;

/** What a request's failure says when the connection itself went, the request perhaps unanswered. */
const TRANSPORT_DROPS = [
  "host connection closed",
  "this window is not connected to the host",
  "broken pipe",
  "connection reset",
  "unexpected eof",
] as const;

function isTransportDrop(error: unknown): boolean {
  const why = (error instanceof Error ? error.message : String(error)).toLowerCase();
  if (why.includes("timed out") || classifyTerminalError(why) !== null) {
    return false;
  }
  return TRANSPORT_DROPS.some((drop) => why.includes(drop));
}

function nextOpId(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `op-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

/** A link through the desktop shell. It connects by itself, and again with bounded exponential backoff + jitter when gone. */
function normalizeBoardCall(call: BoardCall): BoardCall {
  if (call.call === "taskNew" && call.specs && call.specs.length === 0) {
    const { specs: _omitted, ...rest } = call;
    return rest;
  }
  if (call.call === "projectStart" && call.sessions && call.sessions.length === 0) {
    const { sessions: _omitted, ...rest } = call;
    return rest;
  }
  if (call.call === "memberAdd" && "session_id" in call && call.session_id === undefined) {
    const { session_id: _omitted, ...rest } = call;
    return rest;
  }
  return call;
}

export class ShellLink implements Link {
  private readonly shell: ShellCalls;
  private readonly retryMs: number | null;
  private current: LinkState = { kind: "connecting" };
  private since = 0;
  /** How many hellos were answered: a new connection, which `behind` (unlike `since`) does not count. */
  private connections = 0;
  /** The machine of the latest connection, when its hello named one. */
  private hostId: string | undefined;
  private tries = 0;
  private consecutiveFailures = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectPaused = false;
  private disposed = false;
  private readonly stateListeners = new Set<() => void>();
  private readonly eventListeners = new Set<(event: HostEvent) => void>();
  /** Board changes waiting to be sent again: each looks at the link whenever it changed. */
  private readonly replayWaits = new Set<() => void>();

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

  request(request: HostRequest, expectedConnectionGen?: number): Promise<HostResponse> {
    const normalized: HostRequest =
      request.op === "board" ? { ...request, call: normalizeBoardCall(request.call) } : request;
    const isNonReplayableBoard = normalized.op === "board" && NON_REPLAYABLE_BOARD_CALLS.has(normalized.call.call);
    const outgoing: HostRequest =
      normalized.op === "board" && !normalized.op_id && DURABLE_BOARD_MUTATIONS.has(normalized.call.call)
        ? { ...normalized, op_id: nextOpId() }
        : normalized;
    const missingHost = this.missingHostNeed(outgoing);
    if (missingHost) {
      return Promise.reject(new Error(missingHost.refused));
    }
    if (outgoing.op === "board") {
      const missing = this.missingNeed(outgoing.call);
      if (missing) {
        return Promise.reject(new Error(missing.refused));
      }
    }
    if (outgoing.op !== "board" || !outgoing.op_id || isNonReplayableBoard) {
      return this.shell.request(outgoing, expectedConnectionGen);
    }
    return this.requestKeyed(outgoing, expectedConnectionGen);
  }

  private hostCan(capability: string): boolean {
    return !this.disposed && this.current.kind === "connected" && this.current.host?.capabilities?.includes(capability) === true;
  }

  private missingHostNeed(request: HostRequest): Need | undefined {
    return hostNeedsOf(request).find((need) => !this.hostCan(need.capability));
  }

  private missingNeed(call: BoardCall): Need | undefined {
    return needsOf(call).find((need) => !this.hostCan(need.capability));
  }

  /**
   * Sends a board change keyed by its `op_id`. When the connection drops before it is answered, it
   * is sent once more, with the same `op_id` (which the host applies only once), as soon as the link
   * reconnects to the same host if it still supports the change. A request answered by the host,
   * even with an error, is never sent again.
   */
  private async requestKeyed(outgoing: HostRequest, expectedConnectionGen?: number): Promise<HostResponse> {
    if (outgoing.op === "board") {
      const missing = this.missingNeed(outgoing.call);
      if (missing) {
        throw new Error(missing.refused);
      }
    }
    const connectionBefore = this.connections;
    const hostIdBefore = this.hostId;
    const strictHostId = outgoing.op === "board" && requiresStrictHostId(outgoing.call);
    try {
      return await this.shell.request(outgoing, expectedConnectionGen);
    } catch (error) {
      if (this.disposed || this.reconnectPaused || !isTransportDrop(error)) {
        throw error;
      }
      await this.connectedAgain(connectionBefore, hostIdBefore, strictHostId, error);
      // The same machine can reconnect on an older build. The first request may have reached it.
      if (outgoing.op === "board") {
        const missing = this.missingNeed(outgoing.call);
        if (missing) {
          throw new Error(missing.refusedAgain);
        }
      }
      return this.shell.request(outgoing, expectedConnectionGen);
    }
  }

  /**
   * Settles when the link is connected anew (after connection `connectionBefore`) to the host
   * `hostIdBefore`. Rejects with `error` when it will not be in time: disposed, paused, refused for
   * good, connected to another machine, or not back within {@link OP_REPLAY_WAIT_MS}.
   */
  private connectedAgain(
    connectionBefore: number,
    hostIdBefore: string | undefined,
    strictHostId: boolean,
    error: unknown,
  ): Promise<void> {
    return new Promise((resolve, reject) => {
      const verdict = (): "wait" | "send" | "fail" => {
        if (this.disposed || this.reconnectPaused) {
          return "fail";
        }
        const state = this.current;
        if (state.kind === "noHost") {
          // A drop shows as "stopped" until the link has connected again by itself.
          return state.reason === "terminal" ? "fail" : "wait";
        }
        if (state.kind !== "connected" || this.connections <= connectionBefore) {
          return "wait";
        }
        const hostIdNow = state.host?.hostId;
        if (strictHostId) {
          return Boolean(hostIdBefore && hostIdNow && hostIdBefore === hostIdNow) ? "send" : "fail";
        }
        return hostIdBefore && hostIdNow && hostIdNow !== hostIdBefore ? "fail" : "send";
      };
      const look = () => {
        const now = verdict();
        if (now === "wait") {
          return;
        }
        this.replayWaits.delete(look);
        clearTimeout(timer);
        if (now === "send") {
          resolve();
        } else {
          reject(error);
        }
      };
      const timer = setTimeout(() => {
        this.replayWaits.delete(look);
        reject(error);
      }, OP_REPLAY_WAIT_MS);
      this.replayWaits.add(look);
      look();
    });
  }

  private lookAgainForReplays(): void {
    for (const look of [...this.replayWaits]) {
      look();
    }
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
    // A board change cut off meanwhile is not sent again to a host stopped on purpose.
    this.lookAgainForReplays();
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

  /** Stops all reconnect timers and drops listeners (`ARCH-27`); board changes waiting to be sent again fail at once. */
  dispose(): void {
    this.disposed = true;
    this.tries += 1;
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.stateListeners.clear();
    this.eventListeners.clear();
    this.lookAgainForReplays();
  }

  private set(state: LinkState): void {
    if (this.disposed) {
      return;
    }
    this.current = state;
    for (const listener of this.stateListeners) {
      listener();
    }
    this.lookAgainForReplays();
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
      this.connections += 1;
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
      this.hostId = host?.hostId || undefined;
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
