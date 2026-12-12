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
    case "waiting": {
      if (!task.answerQueued) return "Waiting for answer";
      // The answer is unread. Only this task's terminal can say what its assignee is doing.
      const queued = "Answer queued";
      if (!holder || holder.name !== task.assignee || holder.stopped || holder.off === "stopped") return queued;
      const matches = holder.terminals.filter((one) => one.task === task.id);
      if (matches.length !== 1 || !matches[0]?.running) return queued;
      switch (matches[0].status?.state) {
        case "working":
          return `${queued} · Working`;
        case "idle":
        case "done":
          return `${queued} · Idle`;
        default:
          return queued;
      }
    }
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

/** Neither a member deadline nor SlotWait schedules a retry. Both describe a local pause. */
function boardPause(untilMs: number, nowMs: number): string {
  const all = Math.floor((untilMs - nowMs) / 60_000);
  const [days, hours, minutes] = [Math.floor(all / 1440), Math.floor(all / 60) % 24, all % 60];
  const duration = days ? [`${days}d`, hours && `${hours}h`] : [hours && `${hours}h`, minutes && `${minutes}m`];
  const left = all ? `~${duration.filter(Boolean).join(" ")}` : "<1m";
  return `Board pause ends in ${left}`;
}

/**
 * The board's deadline counts down. Both versions of the host's provider estimate are
 * durations from the original refusal, with no report timestamp in MemberView. A legacy
 * backup's reason may also have the harness's private words appended after ": ".
 */
export function cooldownDetails(member: MemberView, nowMs: number) {
  const { cooldownReason, cooldownUntilMs } = member;
  if (!cooldownReason || (cooldownUntilMs !== undefined && cooldownUntilMs <= nowMs)) return null;
  const summary = cooldownReason.split(/: |[\r\n]/, 1)[0]?.trim() ?? "";
  const [heading] = summary.split(/; resets in about | · routing pause | · provider reset /, 1);
  if (!heading) return null;
  const reset = /(?:; resets in about | · provider reset about )(\d+) h (\d+) min(?: after refusal)?$/.exec(summary);
  const estimate = reset && [Number(reset[1]) && `${reset[1]}h`, Number(reset[2]) && `${reset[2]}m`].filter(Boolean).join(" ");
  // These are the board's headings. A bare quota report names neither an account nor a
  // model limit. Even when the board supplies its own timer, a reset can be unknown.
  const unscoped = /^quota (reached|exhausted)$/i.test(heading);
  const quota = unscoped || heading === "account quota reached" || heading.endsWith(" limit reached");
  return {
    reason: unscoped ? `${heading} (scope unknown)` : heading,
    pause: cooldownUntilMs === undefined ? null : boardPause(cooldownUntilMs, nowMs),
    reset: estimate ? `Provider reset ~${estimate} after refusal` : quota && cooldownUntilMs !== undefined ? "Provider reset unknown" : null,
  };
}

/** Short form for a member's own row and settings. */
export function cooldownWords(member: MemberView, nowMs = Date.now()): string | null {
  const cooldown = cooldownDetails(member, nowMs);
  return cooldown && ["Reported", cooldown.reason, cooldown.pause].filter(Boolean).join(" · ");
}

/** Configuration identifies the affected member. Only the host's reason can name a breached limit. */
export function cooldownMember(name: string, member?: MemberView): string {
  const model = member && member.startedOn === null ? member.modelName || member.model : null;
  return model ? `@${name} · ${model}` : `@${name}`;
}

/** Only the slot wait names the resting primaries. A routed task can be in a different member's row. */
export function restingNames(task: TaskView, nowMs: number): string[] {
  const wait = task.slotWait;
  if (task.state !== "lined" || wait?.reason !== "resting" || (wait.until_ms !== undefined && wait.until_ms <= nowMs)) return [];
  return wait.member.split(",").map((part) => part.trim()).filter(Boolean);
}

function restingMembers(task: TaskView, members: readonly MemberView[], nowMs: number) {
  return restingNames(task, nowMs).flatMap((name) => {
    const member = members.find((one) => one.name === name);
    if (member?.cooldownUntilMs !== undefined && member.cooldownUntilMs <= nowMs) return [];
    return [{ name, member, details: member && cooldownDetails(member, nowMs) }];
  });
}

/** The queue label already names an explicit assignee. Routed waits must name their own members. */
export function restingCardWords(task: TaskView, members: readonly MemberView[], nowMs: number): string | null {
  if (task.state !== "lined" || task.slotWait?.reason !== "resting") return null;
  const lines: string[] = [];
  const byReason = new Map<string, string[]>();
  for (const { name, details } of restingMembers(task, members, nowMs)) {
    const reason = details?.reason ?? "Cooling down";
    if (name === task.assignee) {
      lines.push(reason);
    } else {
      const names = byReason.get(reason) ?? [];
      names.push(`@${name}`);
      byReason.set(reason, names);
    }
  }
  for (const [reason, names] of byReason) lines.push(`${names.join(", ")} · ${reason}`);
  return lines.join("\n") || null;
}

/** Drawer detail. A backup can free the slot earlier than the named member's own deadline. */
export function restingSlotWords(task: TaskView, members: readonly MemberView[], nowMs: number): string | null {
  const wait = task.slotWait;
  if (wait?.reason !== "resting") return null;
  const lines: string[] = [];
  for (const { name, member, details } of restingMembers(task, members, nowMs)) {
    lines.push(cooldownMember(name, member), details ? `Reported · ${details.reason}` : "Cooling down");
  }
  if (!lines.length) return null;
  if (wait.until_ms !== undefined) lines.push(boardPause(wait.until_ms, nowMs));
  return lines.join("\n");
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
  const said = status?.msg ? `: ${status.msg}` : "";
  switch (status?.state) {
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
    default:
      return { text: "No status", lamp: "unknown" };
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
