// Plain-English labels for board views. Nothing here decides state — the host does.

import type { BoardReply } from "../bindings/BoardReply";
import type { HarnessView } from "../bindings/HarnessView";
import type { MemberView } from "../bindings/MemberView";
import type { Off } from "../bindings/Off";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";

/** Kanban columns in lifecycle order. */
export const COLUMNS: Array<{ state: TaskState; title: string }> = [
  { state: "backlog", title: "Backlog" },
  { state: "queued", title: "Queued" },
  { state: "working", title: "Working" },
  { state: "waiting", title: "Waiting" },
  { state: "done", title: "Done" },
  { state: "finished", title: "Finished" },
];

/** Maps fine-grained task state to its Kanban column. */
export function columnOf(state: TaskState): TaskState {
  return state === "checked" || state === "cancelled" ? "finished" : state === "reopened" ? "working" : state === "lined" ? "queued" : state;
}

/** Done still awaits acceptance. A cancelled task is terminal but never satisfies a need. */
export function satisfiesNeed(task: TaskView | undefined): boolean {
  return task?.state === "finished" || task?.state === "checked";
}

/** Keep a cancelled prerequisite visible even when the list is shortened on a card. */
export function cardNeeds(task: TaskView, byId: ReadonlyMap<string, TaskView>) {
  if (!task.needs?.length || columnOf(task.state) === "finished") return null;
  const pending = [...new Set(task.needs)].filter((id) => !satisfiesNeed(byId.get(id)));
  if (!pending.length) return null;
  const cancelled = new Set(pending.filter((id) => byId.get(id)?.state === "cancelled"));
  const shown = pending.length > 3 ? [...cancelled, ...pending.filter((id) => !cancelled.has(id))].slice(0, 2) : pending;
  return { shown, cancelled, more: pending.length - shown.length };
}

/** Whether a task is currently held in hand (not lined, finished, checked, reopened, or cancelled). */
export function inHand(task: TaskView): boolean {
  return task.state !== "lined" && task.state !== "finished" && task.state !== "checked" && task.state !== "reopened" && task.state !== "cancelled";
}

/** Human-readable task state badge label. */
export function stateWords(task: TaskView, holder?: MemberView | null, shownNeeds: readonly string[] = []): string {
  switch (task.state) {
    case "checked":
      return task.checked?.by === "you" ? "Checked by you" : "Checked by Chief";
    case "reopened":
      return "Reopened";
    case "lined": {
      // An unassigned route can already be in a worker's row.
      const route = task.routed && [task.routed.tier, task.routed.role].filter(Boolean).join(" ");
      const target = task.assignee ? `@${task.assignee}` : route;
      const after = task.continueFrom && !shownNeeds.includes(task.continueFrom) ? ` (after ${task.continueFrom})` : "";
      return `Queued${target ? ` for ${target}` : ""}${after}`;
    }
    case "waiting":
      // Its answer is already there, unread: read-only hint, the host still says `waiting` (`AAD-05`).
      return task.answerQueued ? "Answer queued" : "Waiting";
    case "finished":
      return holder?.role === "lead" ? "Finished by lead" : "Finished";
    case "cancelled":
      return "Cancelled";
    default:
      return COLUMNS.find((column) => column.state === task.state)?.title ?? task.state;
  }
}

/** Member status lamp driven directly by host `running` + `status` / `off` (`CCB-22`), and its cooldown (`TEAM-34`). */
export type Lamp = "working" | "waiting" | "idle" | "unknown" | "out" | "stopped" | "paused" | "ready" | "cooldown";

/** How long is left until `untilMs`, as `cf4` says it: `<1m left`, `~14m left`, `~2h 5m left`, `~1d 22h left`. */
function timeLeft(untilMs: number, nowMs: number): string {
  const all = Math.floor((untilMs - nowMs) / 60_000);
  const [days, hours, minutes] = [Math.floor(all / 1440), Math.floor(all / 60) % 24, all % 60];
  if (days > 0) {
    return hours > 0 ? `~${days}d ${hours}h left` : `~${days}d left`;
  }
  if (hours > 0) {
    return minutes > 0 ? `~${hours}h ${minutes}m left` : `~${hours}h left`;
  }
  return minutes > 0 ? `~${minutes}m left` : "<1m left";
}

/**
 * Why a member rests, with how long its rest has left when the host says when it ends; `null`
 * with no cooldown, or one already over. The countdown stands in for the provider's own
 * "; resets in about …", which may be later than the board's next try.
 */
export function cooldownWords(member: MemberView, nowMs = Date.now()): string | null {
  const { cooldownReason: reason, cooldownUntilMs: untilMs } = member;
  if (!reason || (untilMs !== undefined && untilMs <= nowMs)) {
    return null;
  }
  return untilMs === undefined ? reason : `${reason.split("; resets in about ")[0]}, ${timeLeft(untilMs, nowMs)}`;
}

/** Current status text and lamp state for a member (strictly host-driven; no `holdsTask` heuristics). */
export function memberNow(member: MemberView, nowMs = Date.now()): { text: string; lamp: Lamp } {
  if (!member.running) {
    // The host says why whenever no terminal runs; not said, the terminal is taken as closed.
    switch (member.off ?? "ended") {
      case "stopped":
        return { text: "Stopped", lamp: "stopped" };
      case "paused":
        return { text: "Paused", lamp: "paused" };
      case "ready":
        // Resting: new work goes past it to its backup, so it does not look ready.
        return cooldownWords(member, nowMs) !== null ? { text: "Cooling down", lamp: "cooldown" } : { text: "Ready", lamp: "ready" };
      case "ended":
        return { text: "Terminal closed", lamp: "out" };
    }
  }
  const status = member.status;
  if (!status) {
    return { text: "No status", lamp: "unknown" };
  }
  const said = status.msg ? `: ${status.msg}` : "";
  switch (status.state) {
    case "working":
      return { text: `Working${said}`, lamp: "working" };
    case "blocked":
      return { text: `Waiting for you${said}`, lamp: "waiting" };
    case "error":
      return { text: `Error${said}`, lamp: "out" };
    case "done":
      return { text: "Idle", lamp: "idle" };
    case "idle":
      return { text: "Idle", lamp: "idle" };
  }
}

/** Heading and helper line shown inside a terminal card when the terminal is not running. */
export function notRunningWords(member: MemberView, paused = false): [string, string] {
  if (paused || member.off === "paused") {
    if (member.stopped || member.off === "stopped") {
      return ["Stopped.", "Resume the project first; stopped members stay stopped until you start them."];
    }
    if (member.off === "ready") {
      return member.role === "lead"
        ? ["Ready on demand.", "Resume the project; this lead starts on its first feature or message."]
        : ["No active task.", "Resume the project; a terminal opens automatically when assigned a task."];
    }
    return ["Project paused.", "Resume the project to start this terminal."];
  }
  if (member.stopped || member.off === "stopped") {
    return ["Stopped.", "Start it to resume delivery."];
  }
  if (member.off === "ready") {
    if (member.role === "lead") {
      return ["Ready on demand.", member.held ?? "Starts automatically on its first feature or message."];
    }
    if (member.role !== "chief" && member.role !== "counsel") {
      return ["No active task.", member.held ?? "Starts automatically when assigned a task."];
    }
  }
  return ["Terminal closed.", member.held ?? "Starts automatically when a message arrives."];
}

/** Follow-up warning after stopping or starting a member when partial failure occurred. */
export function stoppedOrStartedBut(reply: BoardReply): string | null {
  if (reply.reply === "memberStarted" && reply.failed !== null) {
    return `failed to start: ${reply.failed}`;
  }
  if (reply.reply === "memberStopped" && !reply.all_ended) {
    return "stopped, but some child processes could not be confirmed closed";
  }
  return null;
}

/** Confirmation text after accepting a task result. */
export function acceptedAs(task: string): string[] {
  return [`${task} accepted.`, "Project files were already updated and were not changed by accepting."];
}

const HARNESSES: Record<string, string> = {
  claude: "Claude Code",
  codex: "Codex",
  pi: "Pi",
  devin: "Devin",
  muse: "Muse Code",
  agy: "Antigravity",
};

export function harnessName(harness: string, known?: ReadonlyArray<{ id: string; displayName?: string }>): string {
  const fromHost = known?.find((h) => h.id === harness)?.displayName;
  return fromHost || HARNESSES[harness] || harness;
}

/** Single-line summary of a member's configured harness, model, and effort. */
export function memberLine(member: MemberView): string {
  const runsOn = [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");
  if (member.startedOn === null) {
    return runsOn;
  }
  return member.restartsAtRest ? `${runsOn} (restarts after turn)` : `${runsOn} (from next start)`;
}

/** What the currently running terminal started on when settings changed mid-run. */
export function runsNow(member: MemberView): string | null {
  if (member.startedOn === null) {
    return null;
  }
  const [, harness = member.startedOn, model] = /^(\S+)(?: \((.*)\))?$/.exec(member.startedOn) ?? [];
  return `Running ${[harnessName(harness), model].filter(Boolean).join(" · ")}`;
}

/** Task-scoped terminals of a taking member (oldest task first). */
export function taskTerminals(member: MemberView): TerminalView[] {
  return member.terminals.filter((terminal) => terminal.task !== null);
}

/** Projects a member view onto one of its task-scoped terminals. */
export function asTerminal(member: MemberView, terminal: TerminalView): MemberView {
  const { off: memberOff, ...rest } = member;
  const off: Off = member.stopped ? "stopped" : memberOff === "paused" ? "paused" : "ended";
  return {
    ...rest,
    paneId: terminal.paneId,
    running: terminal.running,
    status: terminal.status,
    held: terminal.held,
    ...(terminal.running ? {} : { off }),
  };
}

/** Title for a task-scoped terminal card: `@w1 · T-2`. */
export function terminalTitle(member: MemberView, task: string): string {
  return `@${member.name} · ${task}`;
}

/** Avoids repeating an error message already displayed in `member.held`. */
export function unsaid(problem: string | null, member: MemberView): string | null {
  return problem !== null && member.held !== null && problem.includes(member.held) ? null : problem;
}

/**
 * A harness's readiness on a machine, in words, and the tone it is shown in. `unknown` on an
 * installed harness is not a warning: the host cannot tell from outside whether it is signed
 * in, and a live sign-in prompt says so when it is not. Warning is kept for what needs the person.
 */
export function readinessShown(harness: Pick<HarnessView, "installed" | "readiness">): { text: string; tone: "ok" | "neutral" | "warn" } {
  if (!harness.installed) {
    return { text: "Not installed", tone: "warn" };
  }
  switch (harness.readiness) {
    case "ready":
      return { text: "Ready", tone: "ok" };
    case "needs-login":
      return { text: "Needs sign-in", tone: "warn" };
    case "needs-logged-in-user":
      return { text: "Needs logged-in desktop session", tone: "warn" };
    default:
      return { text: "Installed", tone: "neutral" };
  }
}
