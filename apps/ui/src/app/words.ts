// Plain-English labels for board views. Nothing here decides state — the host does.

import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { BoardReply } from "../bindings/BoardReply";
import type { Coverage } from "../bindings/Coverage";
import type { HarnessView } from "../bindings/HarnessView";
import type { LimitKind } from "../bindings/LimitKind";
import type { MemberView } from "../bindings/MemberView";
import type { Off } from "../bindings/Off";
import type { SwitchStart } from "../bindings/SwitchStart";
import type { TaskOutcome } from "../bindings/TaskOutcome";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import { effectiveRole, takesTasks } from "./roles";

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
  return state === "cancelled" ? "finished" : state === "lined" ? "queued" : state;
}

/** How a task came out, when that was not a success (`TO-01`): what its badge says. */
export type Shortfall = Exclude<TaskOutcome, "success">;
export function shortfall(task: TaskView | undefined): Shortfall | null {
  return task?.outcome === "partial" || task?.outcome === "blocked" ? task.outcome : null;
}

/** Done still awaits acceptance. Only a finished success satisfies a need, as the host has it. */
export function satisfiesNeed(task: TaskView | undefined): boolean {
  return task?.state === "finished" && !shortfall(task);
}

/**
 * Why waiting on a task will never meet a need: it was cancelled, or it finished short of a
 * success. Such a task holds what needs it until those needs are edited or it is cancelled.
 */
function needHold(task: TaskView | undefined): "cancelled" | Shortfall | null {
  if (task?.state === "cancelled") return "cancelled";
  return task?.state === "finished" ? shortfall(task) : null;
}

/** Keep a prerequisite that holds the task visible even when the list is shortened on a card. */
export function cardNeeds(task: TaskView, byId: ReadonlyMap<string, TaskView>) {
  if (!task.needs?.length || columnOf(task.state) === "finished") return null;
  const pending = [...new Set(task.needs)].filter((id) => !satisfiesNeed(byId.get(id)));
  if (!pending.length) return null;
  const held = new Map(pending.flatMap((id) => {
    const why = needHold(byId.get(id));
    return why ? [[id, why] as const] : [];
  }));
  const shown = pending.length > 3 ? [...held.keys(), ...pending.filter((id) => !held.has(id))].slice(0, 2) : pending;
  return { shown, held, more: pending.length - shown.length };
}

/**
 * The needs that hold a task before dispatch, as the host named them (`BCC-04`, `TO-01`): those
 * cancelled, then those that finished short of a success, each with why.
 */
export function heldNeeds(task: TaskView): string[] {
  return [
    ...(task.cancelledNeeds ?? []).map((id) => `${id} (cancelled)`),
    ...(task.outcomeNeeds ?? []).map((need) => `${need.id} (${need.outcome})`),
  ];
}

/** Whether a task is currently held in hand (not lined, finished, or cancelled). */
export function inHand(task: TaskView): boolean {
  return task.state !== "lined" && task.state !== "finished" && task.state !== "cancelled";
}

/** Human-readable task state badge label. */
export function stateWords(task: TaskView, holder?: MemberView | null, shownNeeds: readonly string[] = []): string {
  switch (task.state) {
    case "lined": {
      // An unassigned route can already be in a worker's row. A route kept as `advisor` is the architects'.
      const route = task.routed && `${task.routed.tier} ${effectiveRole(task.routed.role)}`;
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
      return "Finished";
    case "cancelled":
      return "Cancelled";
    default:
      return COLUMNS.find((column) => column.state === task.state)?.title ?? task.state;
  }
}

/** Member status lamp driven directly by host `running` + `status` / `off` (`CCB-22`), and a board pause (`TEAM-34`). */
export type Lamp = "working" | "waiting" | "idle" | "unknown" | "out" | "stopped" | "paused" | "ready" | "cooldown";

/** A clock time inside words. A view draws it in `<time datetime>`; `plain` reads it as text. */
export interface Clock {
  ms: number;
  text: string;
}
export type Part = string | Clock;

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"] as const;

/**
 * A time on this computer's clock, never a countdown: "14:02" today, "Tue 14:02" within a
 * week either way, "12 Dec 14:02" beyond. Built from the date's local parts, so it reads the
 * same in every locale.
 */
export function clockTime(ms: number, nowMs: number): Clock {
  const at = new Date(ms);
  if (!Number.isFinite(at.getTime())) return { ms, text: "an unknown time" };
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  const now = new Date(nowMs);
  // Whole local days apart: ten minutes past midnight, 23:55 was another day.
  const day = (one: Date) => Math.round(Date.UTC(one.getFullYear(), one.getMonth(), one.getDate()) / 86_400_000);
  const apart = Math.abs(day(at) - day(now));
  if (apart === 0) return { ms, text: time };
  if (apart < 7) return { ms, text: `${WEEKDAYS[at.getDay()]} ${time}` };
  const year = at.getFullYear() === now.getFullYear() ? "" : ` ${at.getFullYear()}`;
  return { ms, text: `${at.getDate()} ${MONTHS[at.getMonth()]}${year} ${time}` };
}

/** Words with their clock times read as text: for an accessible name, a title, a test. */
export function plain(parts: readonly Part[]): string {
  return parts.map((part) => (typeof part === "string" ? part : part.text)).join("");
}

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

/** "<1m", "14m", "1h", "1h 5m", "1d", "2d 3h": two units at most, and none that is zero. */
function ageText(ageMs: number): string {
  const minutes = Math.floor(ageMs / MINUTE_MS);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  const two = (whole: string, rest: number, unit: string) => (rest > 0 ? `${whole} ${rest}${unit}` : whole);
  if (days >= 1) return two(`${days}d`, hours % 24, "h");
  if (hours >= 1) return two(`${hours}h`, minutes % 60, "m");
  return minutes >= 1 ? `${minutes}m` : "<1m";
}

/** How long a task has been as it is, as its card says it. */
export interface TaskAge {
  text: string;
  /** Its state and the clock time it began, for a tip. */
  title: string;
  /** When `text` next reads differently. */
  changesAtMs: number;
}

/**
 * The age of an unfinished task's state, counted from `changedAtMs`, which the host sets anew
 * each time the task's state or its member changes. Minutes are told for a day and hours after
 * it, so the words change once a minute, then once an hour. None for a finished or cancelled
 * task, nor for one whose time the host has not set.
 */
export function taskAge(task: TaskView, nowMs: number): TaskAge | null {
  if (task.changedAtMs <= 0 || columnOf(task.state) === "finished") return null;
  // Another machine's clock may run a little ahead of this one: no age is below zero.
  const age = Math.max(0, nowMs - task.changedAtMs);
  const step = age < DAY_MS ? MINUTE_MS : HOUR_MS;
  const steps = Math.floor(age / step);
  const state = COLUMNS.find((column) => column.state === columnOf(task.state))?.title ?? task.state;
  return {
    text: ageText(steps * step),
    title: `${state} since ${clockTime(task.changedAtMs, nowMs).text}`,
    changesAtMs: task.changedAtMs + (steps + 1) * step,
  };
}

/** The person, as the host names them on the wire (`cf_proto::board::PERSON`). */
const PERSON = "you";

/** A member the host named. It names none where that member left and the ledger let go of it. */
const at = (name: string) => (name ? `@${name}` : "a member no longer on the team");

/** Who asked for a move, as the person reads it: themselves as "you". */
const mover = (by: string) => (by === PERSON ? PERSON : at(by));

export function coverageWords(coverage: Coverage, task: string | null, short = false): string {
  const what = task ?? "its work";
  const first = task ?? "Its work";
  switch (coverage.state) {
    case "held":
      return (short ? "On hold" : `${first} on hold`) +
        (coverage.notMovedTo ? ` · Not moved to ${at(coverage.notMovedTo)}` : "");
    case "moving":
      return short ? `Moving to ${at(coverage.to)}` : `Moving ${what} to ${at(coverage.to)}`;
    case "blocked":
      return `${short ? "Move" : `Move of ${what}`} to ${at(coverage.to)} blocked: its terminal did not confirm its stop`;
    case "moved": {
      if (!coverage.by) return `${short ? "Now" : `${first} now`} with ${at(coverage.to)}`;
      return `${short ? "Moved" : `${first} moved`} to ${at(coverage.to)} by ${mover(coverage.by)}`;
    }
    default:
      return `${first}: recorded by the board`;
  }
}

export function recoveryStatus(status: MemberView["availability"], nowMs: number): string | null {
  switch (status.state) {
    case "blocked": {
      const reason = status.kind === "credit" ? "Credits exhausted" : "Usage limit reached";
      const next = status.retrying ? "Retrying" : status.retryAtMs !== undefined
        ? `Retry at ${clockTime(status.retryAtMs, nowMs).text}` : null;
      return ["Blocked", reason, status.task, next].filter(Boolean).join(" · ");
    }
    case "stopping":
      return ["Stopping", status.task, status.to && `Moving to @${status.to}`].filter(Boolean).join(" · ");
    case "resting": {
      const reason = status.kind === "model" ? "Model unavailable" : status.kind === "errors" ? "Repeated errors" : "Resting";
      return `${reason} · Paused until ${clockTime(status.untilMs, nowMs).text}`;
    }
    default:
      return null;
  }
}

/**
 * Concise clock-time cues for a blocked member: when the block began and, when known from the
 * host for the same limit kind, when the provider is estimated to reset (or that the estimate has
 * passed). Never invents a reset time or sets a countdown timer.
 */
export function blockedTimingWords(
  member: MemberView,
  nowMs: number,
  options: { compact?: boolean | undefined } = {},
): string | null {
  const status = member.availability;
  if (status.state !== "blocked") return null;
  const parts: string[] = [];
  if (Number.isFinite(status.sinceMs) && status.sinceMs > 0) {
    const label = options.compact ? "Since" : "Blocked since";
    parts.push(`${label} ${clockTime(status.sinceMs, nowMs).text}`);
  }
  const resetMs = member.limit?.kind === status.kind ? member.limit.providerResetMs : undefined;
  if (resetMs !== undefined && Number.isFinite(resetMs) && resetMs > 0) {
    const at = clockTime(resetMs, nowMs).text;
    parts.push(resetMs > nowMs ? `Est. reset ${at}` : `Est. reset passed (${at})`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export const tryAgainWords = (name: string) => `Try @${name} again now`;

export interface LimitWords {
  kind: LimitKind;
  heading: string;
  line: Part[];
  onHold: boolean;
  retry: string | null;
}

export function limitWords(member: MemberView, nowMs: number): LimitWords | null {
  const status = member.availability;
  if (status.state === "blocked" || status.state === "resting") {
    const heading = recoveryStatus(status, nowMs)!;
    return {
      kind: status.kind, heading, line: [heading], onHold: status.state === "blocked",
      retry: status.state === "resting" ? `${tryAgainWords(member.name)}: ends its board pause` : null,
    };
  }
  const limit = member.limit;
  if (status.state !== "available" || limit?.kind !== "rate") return null;
  const { task, heading } = limit;
  return {
    kind: "rate", heading, onHold: false, line: task ? [heading, ` on ${task}`] : [heading],
    retry: task ? `${tryAgainWords(member.name)}: resumes ${task}` : null,
  };
}

export function limitPlain(words: LimitWords): string {
  return plain(words.line);
}

export function pauseEndsMs(member: MemberView): number | undefined {
  return member.availability.state === "resting" ? member.availability.untilMs : undefined;
}

export function limitMember(name: string, member?: MemberView): string {
  const model = member && member.startedOn === null ? member.modelName || member.model : null;
  return model ? `@${name} · ${model}` : `@${name}`;
}

/**
 * The refused attempt a task carries, in words: on a task moved to another member, where it
 * came from ("from @fe2 · Fable limit reached 13:05"); on one still with the refused member,
 * what the host did with it. `detail` is the whole of it, for the drawer.
 */
export function taskRefusalWords(task: TaskView, nowMs: number, holder?: MemberView): { card: Part[]; detail: Part[][]; onHold: boolean; canGive: boolean } | null {
  const refusal = task.refusal;
  if (!refusal) return null;
  const { coverage, heading, member } = refusal;
  const when = clockTime(refusal.atMs, nowMs);
  // The host's own word for it, as in `task_refusal_words` in `cf4`'s `render.rs`: nothing is read from who has the task.
  const moved = coverage.state === "moved";
  // A task that is over is not on hold, whatever is still recorded of its last attempt.
  const kept = (coverage.state === "held" || coverage.state === "blocked") && columnOf(task.state) !== "finished";
  const by = coverage.state === "moved" && coverage.by ? ` · moved by ${mover(coverage.by)}` : "";
  const detail: Part[][] = [[`${heading} · refused `, when, ` on ${at(member)}`], [coverageWords(coverage, task.id)]];
  const status = holder?.availability;
  if (kept && holder?.name === member && status?.state === "blocked" && status.task === task.id) {
    const limit = holder.limit;
    if (limit?.kind === status.kind) {
      detail.push(limit.providerResetMs === undefined ? ["Provider reset unknown"] : ["Provider reset ", clockTime(limit.providerResetMs, nowMs)]);
    }
    if (status.retrying) detail.push(["Retry in progress"]);
    else if (status.retryAtMs !== undefined) detail.push(["Retry at ", clockTime(status.retryAtMs, nowMs)]);
  }
  return {
    card: moved ? [`from ${at(member)} · ${heading} `, when, ...(by ? [by] : [])] : [coverageWords(coverage, task.id, true)],
    detail,
    onHold: kept,
    // The host marks a held task: only that one can be given to another member (`QM-05`).
    canGive: kept,
  };
}

export interface MoveWords {
  text: string;
  tone: "ok" | "pending" | "bad";
}

/** Consequences shown before cutting an active turn with an immediate Switch (`SW-02`). */
export const SWITCH_NOW_CONSEQUENCES =
  "Cutting now stops the current terminal mid-turn. Any message read in that turn comes back where rules apply, and half-done work will need checking.";

/** Waiting line for a pending Switch, showing why the terminal is not yet at rest when known (`SW-02`). */
export function pendingSwitchWords(member: Pick<MemberView, "pendingSwitch" | "switchingTo">): string | null {
  const to = member.pendingSwitch?.to || member.switchingTo;
  if (!to) return null;
  const waitingOn = member.pendingSwitch?.waitingOn;
  return waitingOn ? `Switching to ${to} after this turn — ${waitingOn}` : `Switching to ${to} after this turn`;
}

/**
 * Honest progress and error wording for a standing seat's Switch (`memberSwitch` /
 * `memberSwitchNow`), driven by the host's `SwitchStart` when present (`SW-04`).
 */
export function switchOutcomeWords(
  member: MemberView,
  start: SwitchStart | undefined,
  { same = false, skipHistory = false }: { same?: boolean; skipHistory?: boolean } = {},
): MoveWords {
  const who = `@${member.name}`;
  const runs = [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");
  const handed = skipHistory ? ", with no handover" : "";
  if (start?.kind === "deferred" || (start === undefined && Boolean(member.pendingSwitch || member.switchingTo))) {
    const to = member.pendingSwitch?.to || member.switchingTo || runs;
    const why = member.pendingSwitch?.waitingOn ? ` — ${member.pendingSwitch.waitingOn}` : "";
    return {
      tone: "pending",
      text: same
        ? `Starting a new session for ${who} after the current turn ends${handed}${why}.`
        : `Switching ${who} to ${to} after the current turn ends${handed}${why}.`,
    };
  }
  switch (start?.kind) {
    case "handoverQueued":
      return {
        tone: "pending",
        text: same
          ? `New session for ${who} on ${runs}; handover queued, starting terminal.`
          : `Switched ${who} to ${runs}; handover queued, starting terminal.`,
      };
    case "spawned":
      return {
        tone: "ok",
        text: same
          ? `Started a new session for ${who} on ${runs}${handed}.`
          : `Switched ${who} to ${runs}; new terminal started${handed}.`,
      };
    case "notStarted":
      return {
        tone: "pending",
        text: same
          ? `New session for ${who} on ${runs}${handed}; terminal not started (${start.why}).`
          : `Switched ${who} to ${runs}${handed}; terminal not started (${start.why}).`,
      };
    case "startFailed":
      return {
        tone: "bad",
        text: same
          ? `New session for ${who} on ${runs}${handed}, but its terminal failed to start: ${start.why}`
          : `Switched ${who} to ${runs}${handed}, but its terminal failed to start: ${start.why}`,
      };
    default:
      // Older host / mock reply without `start`.
      return {
        tone: member.running ? "ok" : "pending",
        text: same
          ? `Started a new session for ${who} on ${runs}${handed}.`
          : `Switched ${who} to ${runs} on a fresh session${handed}.`,
      };
  }
}

/** Only the slot wait names the resting members. A routed task can be in a different member's row. */
export function restingNames(task: TaskView, nowMs: number): string[] {
  const wait = task.slotWait;
  if (task.state !== "lined" || wait?.reason !== "resting" || (wait.until_ms !== undefined && wait.until_ms <= nowMs)) return [];
  return wait.member.split(",").map((part) => part.trim()).filter(Boolean);
}

/** What the slot's wait says of each member it names: that member's own heading, or only that the board pauses it. */
const PAUSED = "Board pause";

function restingMembers(task: TaskView, members: readonly MemberView[], nowMs: number) {
  return restingNames(task, nowMs).flatMap((name) => {
    const member = members.find((one) => one.name === name);
    const ends = member && pauseEndsMs(member);
    if (ends !== undefined && ends <= nowMs) return [];
    return [{ name, member, heading: member?.limit?.heading ?? PAUSED }];
  });
}

/**
 * What holds a waiting task's slot, as its card says it under its mark: the members the board pauses.
 * The queue label already names an explicit assignee. A routed wait names each member, one to a line.
 */
export function restingCardWords(task: TaskView, members: readonly MemberView[], nowMs: number): string | null {
  if (task.state === "lined" && task.slotWait?.reason === "blocked") return `Blocked · ${at(task.slotWait.member)}`;
  if (task.state === "lined" && task.slotWait?.reason === "quotaThreshold") {
    return task.slotWait.member ? `Paused at quota threshold (${task.slotWait.member})` : "Paused at quota threshold";
  }
  if (task.state !== "lined" || task.slotWait?.reason !== "resting") return null;
  const lines = restingMembers(task, members, nowMs).map(({ name, heading }) => (name === task.assignee ? heading : `@${name} · ${heading}`));
  return lines.join("\n") || null;
}

/** Drawer detail, a line each. */
export function restingSlotWords(task: TaskView, members: readonly MemberView[], nowMs: number): Part[][] | null {
  const wait = task.slotWait;
  if (wait?.reason === "blocked") return [[`Waiting for blocked member ${at(wait.member)}`]];
  if (wait?.reason === "quotaThreshold") {
    return [[wait.member ? `Paused at quota threshold (${wait.member})` : "Paused at quota threshold"]];
  }
  if (wait?.reason !== "resting") return null;
  const lines: Part[][] = [];
  for (const { name, member, heading } of restingMembers(task, members, nowMs)) {
    lines.push([limitMember(name, member)], [heading]);
  }
  if (!lines.length) return null;
  if (wait.until_ms !== undefined) lines.push(["Board pause ends ", clockTime(wait.until_ms, nowMs)]);
  return lines;
}

const linkStateWords: Record<BoardLinkView["state"], string> = {
  connecting: "Board link connecting",
  awaitingReceipt: "Board link connected. Waiting for the first read.",
  promptHeld: "The board typed its first message but did not enter it.",
  unverified: "Board link unverified since the first message. This does not prove the link failed.",
  lost: "Board link lost.",
  restarting: "The board is restarting this terminal.",
  endUnconfirmed: "The board could not confirm that the previous terminal stopped.",
  restartFailed: "The board could not restart this terminal.",
};

const memberStatusAndHolds = "this member's status and holds on the Board";

// Also used verbatim in the host's fallback below, after its state and separator.
function stopThenStart(name: string, reader: "person" | "member"): string {
  return reader === "person"
    ? `run cf4 team stop ${name} to stop all its terminals. Run cf4 team start ${name} only after the board confirms all have stopped`
    : "only the user can stop all its terminals and start it again after the board confirms all have stopped";
}

/** The action belongs to this key. A lost connection alone says nothing about a restart. */
export function boardLinkWords(name: string, link: BoardLinkView, reader: "person" | "member" = "person", hasPane = true): string {
  const who = link.task === null ? `@${name}` : `@${name} · ${link.task}`;
  const state = `${who} · ${linkStateWords[link.state]}`;
  switch (link.action) {
    case "none":
      return state;
    case "personInspect":
      if (!hasPane) {
        const check = reader === "member" ? "Only the user can check" : "Check";
        return `${state} No screen is available. ${check} ${memberStatusAndHolds}.`;
      }
      if (reader === "member") return `${state} Only the user can inspect this terminal.`;
      return `${state} ${link.state === "promptHeld" ? "Check the prompt." : "Check this terminal."}`;
    case "personStopThenStart": {
      const action = stopThenStart(name, reader);
      return `${state} ${action.charAt(0).toUpperCase()}${action.slice(1)}.`;
    }
    case "boardRestartsWhenSafe":
      // Only a confirmed loss allows this one conditional restart.
      if (link.state !== "lost") return state;
      return `${state} The board can restart this terminal once${link.task ? " on the same task" : ""} when safe.`;
  }
}

function neutralLink({ state }: BoardLinkView): boolean {
  return state === "connecting" || state === "awaitingReceipt";
}

export function linkNeedsAttention(link: BoardLinkView): boolean {
  return !neutralLink(link) && link.state !== "restarting";
}

function restartPendingFor({ state }: BoardLinkView): boolean {
  return state === "endUnconfirmed" || state === "restarting";
}

/** A bare Start would contradict a restart underway or a stop that still needs confirmation. */
export function restartPending(member: MemberView): boolean {
  return member.boardLinks?.some(restartPendingFor) ?? false;
}

/** Project Close keeps these incidents for inspection. Resume cannot clear them. */
export function heldOnResume({ state, action }: BoardLinkView): boolean {
  return action === "personInspect" && (state === "lost" || state === "unverified" || state === "restartFailed");
}

export function boardLinkLabels(member: MemberView, collapsed = false) {
  return (member.boardLinks ?? [])
    .filter((link) => !collapsed || !neutralLink(link))
    .map((link) => {
      // The list includes retained screens. The member's summary pane can belong to another task.
      const hasPane = member.terminals.some((one) => one.task === link.task);
      const words = boardLinkWords(member.name, link, "person", hasPane);
      const paused = member.off === "paused" && heldOnResume(link);
      return { ...link, words: paused ? `${words} Resume leaves this terminal on hold.` : words };
    });
}

// Mirror cf_engine::text::board_link_reason for clients that also get a typed
// entry. Never use this compatibility text to decide the state or action.
const linkInHeld: Record<BoardLinkView["state"], string> = {
  connecting: "board link connecting",
  awaitingReceipt: "board link connected; its first message is not read yet",
  promptHeld: "the board typed its first message but did not enter it",
  unverified: "its board tools have not connected since its first message (not proof of failure)",
  lost: "board link lost",
  restarting: "board link restarting; its terminal is being started again",
  endUnconfirmed: "board link restart held; its previous terminal could not be confirmed stopped",
  restartFailed: "board link restart failed",
};

function linkPrefixes(name: string, link: BoardLinkView): string[] {
  const reason = linkInHeld[link.state];
  switch (link.action) {
    case "none":
      return [reason];
    case "personInspect": {
      const look = link.state === "promptHeld" ? "check its prompt" : "see";
      return [
        `${reason}; ${look}: cf4 screen ${name}${link.task ? ` ${link.task}` : ""}`,
        `${reason}; only the user can inspect the terminal`,
        `${reason}; no screen is available; check ${memberStatusAndHolds}`,
        `${reason}; no screen is available; only the user can check ${memberStatusAndHolds}`,
      ];
    }
    case "personStopThenStart":
      return [
        `${reason}; ${stopThenStart(name, "person")}`,
        `${reason}; ${stopThenStart(name, "member")}`,
        // Older hosts did not spell out the need for confirmation.
        `${reason}; stop it, then start it: cf4 team stop ${name}, then cf4 team start ${name} (this stops all its terminals)`,
        `${reason}; only the user can stop it and start it`,
      ];
    case "boardRestartsWhenSafe":
      return link.state === "lost"
        ? [`${reason}; the board starts its terminal again on the same task once, when nothing is in flight`]
        : [reason];
  }
}

// Match the host's generic holds exactly. Show the CLI command unchanged, leaving any
// task-specific reason or additional instructions in the host's own words.
const THREAD_ADVICE = new Map([
  ["project is paused; resume with: cf4 project resume", "Resume this thread with cf4 project resume."],
  ["project is paused; only the user can resume it", "Only the user can resume this thread."],
  ["project is archived; restore with: cf4 project restore", "Restore this thread with cf4 project restore."],
  ["project is archived; only the user can restore it", "Only the user can restore this thread."],
]);

export const holdWords = (held: string): string => THREAD_ADVICE.get(held) ?? held;

/** Strip the exact fallback only on the matching key. Keep the rest, including any semicolons. */
function withoutLinkFallback({ name, paneId, terminals, boardLinks, held, off }: MemberView): string | null {
  if (!held || !boardLinks?.length) return held;
  const pane = terminals.find((one) => one.paneId === paneId);
  for (const link of boardLinks) {
    if (pane ? pane.task !== link.task : terminals.some((one) => one.task === link.task)) continue;
    for (const prefix of linkPrefixes(name, link)) {
      if (held === prefix) return null;
      if (held.startsWith(`${prefix}; `)) {
        const own = held.slice(prefix.length + 2);
        // Only this key's generic Resume advice conflicts with its typed hold; an archived
        // project's is to restore it first.
        if (off === "paused" && THREAD_ADVICE.has(own) && (heldOnResume(link) || restartPendingFor(link))) return null;
        return own;
      }
    }
  }
  return held;
}

// Mirrors cf_engine::delivery::Hold::gave_up: the board told a live terminal as often as it does,
// or could not tell it, and stopped trying. Every other hold on a live terminal ends by itself.
// The view has no typed field for it, so the host's own reason (Hold::reason) is matched whole.
const GAVE_UP: readonly string[] = [
  "notified twice without reading its inbox",
  "notified, but no turn started",
  "harness has not picked up the queued message",
  "notified once, and that notice is not confirmed; nothing more is sent until it reads its inbox, or after a stop and start",
  "its harness's own delivery command could not be started",
  "its harness has not reported its status since it started",
];

/** Why the board gave up getting a member's unread messages to one of its terminals, when it did. */
export function gaveUpWhy(member: MemberView): string | null {
  for (const held of [member.held, ...member.terminals.map((one) => one.held)]) {
    if (!held) continue;
    // A reason may hold a "; " of its own, so `held` is not split: fenced like its parts are, a
    // reason matches only whole, between the "; " of its board link before and its screen after.
    const fenced = `; ${held}; `;
    const why = GAVE_UP.find((reason) => fenced.includes(`; ${reason}; `));
    if (why) return why;
  }
  return null;
}

function stopStatus(member: MemberView): string {
  return restartPending(member) ? "Stop requested" : "Stopped";
}

/** Keep the task's own hold. While a start is blocked, omit the stop status
 * already on display and the older host's generic Start advice. */
export function heldBesideLink(member: MemberView, whole = member, statusShown = member.role !== "chief"): string | null {
  const held = withoutLinkFallback(member);
  if (held === "Blocked" && whole.availability.state === "blocked") return null;
  if (!held || !restartPending(whole)) return held;
  if (member.stopped && (held === "stopped by you" || held === `stopped by you; start again with: cf4 team start ${member.name}`)) {
    // The Chief's row has a lamp but no separate activity line.
    return statusShown ? null : stopStatus(member);
  }
  const exit = /^(terminal exited while T-\d+ is in progress); restart with: cf4 team start (.+)$/.exec(held);
  return exit?.[2] === member.name && exit[1] ? exit[1] : held;
}

/** Keep the harness's report and lamp independent of every terminal's board connection. */
export function memberNow(member: MemberView, nowMs = Date.now(), collapsed = false): {
  text: string; lamp: Lamp; links?: ReturnType<typeof boardLinkLabels>;
} {
  const activity = memberActivity(member, nowMs);
  const links = boardLinkLabels(member, collapsed);
  return links.length ? { ...activity, links } : activity;
}

function memberActivity(member: MemberView, nowMs: number): { text: string; lamp: Lamp } {
  const availability = member.availability;
  if (availability.state === "stopped") return { text: stopStatus(member), lamp: "stopped" };
  if (availability.state === "paused") return { text: "Paused", lamp: "paused" };
  const recovery = recoveryStatus(availability, nowMs);
  if (recovery) return { text: recovery, lamp: availability.state === "stopping" ? "waiting" : "cooldown" };
  if (!member.running) {
    // The host says why whenever no terminal runs; not said, the terminal is taken as closed.
    switch (member.off ?? "ended") {
      case "stopped":
        return { text: stopStatus(member), lamp: "stopped" };
      case "paused":
        return { text: "Paused", lamp: "paused" };
      case "starting":
        return { text: "Starting…", lamp: "unknown" };
      case "ready":
        return { text: "Ready", lamp: "ready" };
      case "ended":
        if (!member.paneId && member.boardLinks?.length) return { text: "No terminal to show", lamp: "unknown" };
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

/**
 * Heading and helper line shown inside a terminal card when the terminal is not running. An
 * `archived` project is paused as well, and is restored before anything of it is resumed: every
 * card of it says so, whatever else holds its member.
 */
export function notRunningWords(
  member: MemberView,
  paused = false,
  whole = member,
  { archived, closed }: { archived?: boolean; closed?: boolean } = {},
): [string, string] {
  const pausedLabel = closed ? "Thread closed." : "Thread paused.";
  if (restartPending(whole)) {
    // Every card already shows this key's status in its header.
    const why = heldBesideLink(member, whole, true) ?? (archived ? "Thread archived." : paused || member.off === "paused" ? pausedLabel : "");
    return ["No terminal to show.", why];
  }
  if (archived) {
    return ["Thread archived.", "Restore this thread to Closed before resuming."];
  }
  if (paused || member.off === "paused") {
    if (member.stopped || member.off === "stopped") {
      return ["Stopped.", "Resume the thread first. Stopped members stay stopped until you start them."];
    }
    // The card is scoped to one key. A different task's incident does not block this one.
    if (member.boardLinks?.some(heldOnResume)) {
      return [pausedLabel, heldBesideLink(member, whole) ?? ""];
    }
    if (member.off === "ready") {
      return ["No active task.", "Resume the thread. A terminal opens automatically when assigned a task."];
    }
    return [pausedLabel, "Resume the thread to start this terminal."];
  }
  if (member.stopped || member.off === "stopped") {
    return ["Stopped.", "Start it to resume delivery."];
  }
  if (!member.paneId && member.boardLinks?.length) {
    // The key survived the pane. Do not promise another start.
    return ["No terminal to show.", heldBesideLink(member, whole) ?? ""];
  }
  if (member.availability.state === "blocked") {
    const what = member.availability.kind === "credit" ? "Credits exhausted." : "Usage limit reached.";
    const why = member.availability.retrying ? "Retry in progress." : "No active terminal until recovery succeeds.";
    return [what, why];
  }
  if (member.availability.state === "stopping") return ["Waiting for the previous terminal to stop.", ""];
  if (member.off === "starting") {
    return ["Starting…", member.held ?? "Waiting for terminal to start."];
  }
  if (member.off === "ready" && member.role !== "chief" && member.role !== "counsel") {
    return ["No active task.", member.held ?? "Starts automatically when assigned a task."];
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
  grok: "Grok Build",
};

export function harnessName(harness: string, known?: ReadonlyArray<{ id: string; displayName?: string }>): string {
  const fromHost = known?.find((h) => h.id === harness)?.displayName;
  return fromHost || HARNESSES[harness] || harness;
}

/** Shown where Grok Build is picked, and where quotas are: its use is not measured, so no threshold stops it. */
export const GROK_BILLING_NOTE =
  "With pay as you go set to unlimited, Grok Build can bill you past your plan's quota. ConsensFlow does not cap it: set a limit or turn pay as you go off in your Grok account before you leave a team running.";

/** Single-line summary of a member's configured harness, model, and effort. */
export function memberLine(member: MemberView): string {
  const runsOn = [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");
  if (member.startedOn === null) {
    return runsOn;
  }
  if (member.restartsAtRest) {
    return `${runsOn} (restarts after turn)`;
  }
  return `${runsOn} (from next ${takesTasks(member.role) ? "task" : "start"})`;
}

/** From when a member changed just now runs on what it was changed to. */
export function changeStarts(member: MemberView): string {
  if (!takesTasks(member.role)) {
    return "from its next start";
  }
  return member.availability.state === "blocked"
    ? "from now, its held work included, except a turn under way"
    : "from its next task";
}

/** The harness and model the currently running terminal started on when settings changed mid-run. */
function startedOn(member: MemberView): { harness: string; model?: string | undefined } | null {
  if (member.startedOn === null) {
    return null;
  }
  const [, harness = member.startedOn, model] = /^(\S+)(?: \((.*)\))?$/.exec(member.startedOn) ?? [];
  return { harness, model };
}

/** The harness in the currently running terminal: until its next start, not the one a changed member is set to. */
export function runningHarness(member: MemberView): string {
  return startedOn(member)?.harness ?? member.harness;
}

/** What the currently running terminal started on when settings changed mid-run. */
export function runsNow(member: MemberView): string | null {
  const was = startedOn(member);
  if (!was) {
    return null;
  }
  const { harness, model } = was;
  return `Running ${[harnessName(harness), model].filter(Boolean).join(" · ")}`;
}

/** Task-scoped terminals of a taking member (oldest task first). */
export function taskTerminals(member: MemberView): TerminalView[] {
  return member.terminals.filter((terminal) => terminal.task !== null);
}

/** A key can outlast its pane during recovery. It has no screen to attach. */
export type TerminalSlot = TerminalView | { task: string; paneId: null; running: false; status: null; held: string | null; launchWarning?: undefined; harness?: undefined };

/** Rows and cards use the same keys, without treating a missing screen as a pane. */
export function taskTerminalSlots(member: MemberView): TerminalSlot[] {
  const slots: TerminalSlot[] = taskTerminals(member);
  const missing = member.boardLinks?.filter((link) => link.task !== null && !slots.some((one) => one.task === link.task));
  if (missing?.length) {
    // A stop guard can outlast the task itself. The first link need not belong to
    // the member's first open task. Leave ambiguous holds in the member's summary.
    const matches = member.paneId ? [] : missing.filter((link) => withoutLinkFallback({ ...member, boardLinks: [link] }) !== member.held);
    for (const link of missing) {
      if (link.task === null) continue;
      const held = matches.length === 1 && matches[0] === link ? member.held : null;
      slots.push({ task: link.task, paneId: null, running: false, status: null, held });
    }
  }
  const blockedTask = takesTasks(member.role) && member.availability.state === "blocked" ? member.availability.task : undefined;
  if (blockedTask !== undefined && !slots.some((one) => one.task === blockedTask)) {
    slots.push({ task: blockedTask, paneId: null, running: false, status: null, held: null });
  }
  return slots;
}

/** Projects a member view onto one of its task-scoped terminals. */
export function asTerminal(member: MemberView, terminal: TerminalSlot): MemberView {
  const { off: memberOff, boardLinks, limit, launchWarning: _, ...rest } = member;
  const link = boardLinks?.find((one) => one.task === terminal.task);
  const off: Off = member.stopped ? "stopped" : memberOff === "paused" ? "paused" : "ended";
  const own = !limit || limit.task === undefined || limit.task === terminal.task;
  const status = member.availability;
  const sibling =
    (status.state === "blocked" || status.state === "stopping") &&
    status.task !== terminal.task &&
    (terminal.running || status.task !== undefined);
  return {
    ...rest,
    availability: sibling ? { state: "available" } : status,
    paneId: terminal.paneId,
    running: terminal.running,
    status: terminal.status,
    held: terminal.held,
    ...(terminal.launchWarning === undefined ? {} : { launchWarning: terminal.launchWarning }),
    ...(link ? { boardLinks: [link] } : {}),
    ...(own && limit ? { limit } : {}),
    ...(terminal.running ? {} : { off }),
  };
}

/** Title for a task-scoped terminal card: `@w1 · T-2`. */
export function terminalTitle(member: MemberView, task: string): string {
  return `@${member.name} · ${task}`;
}

/** Avoids repeating an error message already displayed in `member.held`. */
export function unsaid(problem: string | null, member: MemberView): string | null {
  const held = heldBesideLink(member);
  return problem !== null && held !== null && problem.includes(held) ? null : problem;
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
