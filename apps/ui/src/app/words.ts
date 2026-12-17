// Plain-English labels for board views. Nothing here decides state — the host does.

import type { BackupHold } from "../bindings/BackupHold";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { BoardReply } from "../bindings/BoardReply";
import type { Coverage } from "../bindings/Coverage";
import type { HarnessView } from "../bindings/HarnessView";
import type { HeldWhy } from "../bindings/HeldWhy";
import type { LimitKind } from "../bindings/LimitKind";
import type { MemberView } from "../bindings/MemberView";
import type { MoveView } from "../bindings/MoveView";
import type { NextTry } from "../bindings/NextTry";
import type { Off } from "../bindings/Off";
import type { SwitchStart } from "../bindings/SwitchStart";
import type { TaskOutcome } from "../bindings/TaskOutcome";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import { effectiveRole, outlivesTasks } from "./roles";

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

/** How a task came out, when that was not a success (`TO-01`): what its badge says. */
export type Shortfall = Exclude<TaskOutcome, "success">;
export function shortfall(task: TaskView | undefined): Shortfall | null {
  return task?.outcome === "partial" || task?.outcome === "blocked" ? task.outcome : null;
}

/** Done still awaits acceptance. Only a finished or checked success satisfies a need, as the host has it. */
export function satisfiesNeed(task: TaskView | undefined): boolean {
  return (task?.state === "finished" || task?.state === "checked") && !shortfall(task);
}

/**
 * Why waiting on a task will never meet a need: it was cancelled, or it finished short of a
 * success. Such a task holds what needs it until those needs are edited or it is cancelled.
 */
function needHold(task: TaskView | undefined): "cancelled" | Shortfall | null {
  if (task?.state === "cancelled") return "cancelled";
  return task?.state === "finished" || task?.state === "checked" ? shortfall(task) : null;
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
      // An unassigned route can already be in a worker's row. A route kept as `advisor` is the architects'.
      const route = task.routed && [task.routed.tier, effectiveRole(task.routed.role)].filter(Boolean).join(" ");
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
 * it, so the words change once a minute, then once an hour. None for a finished, checked or
 * cancelled task, nor for one whose time the host has not set.
 */
export function taskAge(task: TaskView, nowMs: number): TaskAge | null {
  if (task.changedAtMs <= 0 || columnOf(task.state) === "finished") return null;
  // Another machine's clock may run a little ahead of this one: no age is below zero.
  const age = Math.max(0, nowMs - task.changedAtMs);
  const step = age < DAY_MS ? MINUTE_MS : HOUR_MS;
  const steps = Math.floor(age / step);
  const state = task.state === "reopened" ? "Reopened" : (COLUMNS.find((column) => column.state === columnOf(task.state))?.title ?? task.state);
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

const BACKUP_HOLD: Record<BackupHold, string> = { model: "model unavailable", errors: "repeated errors", other: "on hold" };

/** The host names the backup only where it recorded it (`HeldWhy`): no name is looked up in the team. */
function heldWhyWords(why: HeldWhy): string {
  switch (why.reason) {
    case "noBackup":
      return "no backup";
    case "backupLeft":
      return "backup left";
    case "backupStopped":
      return "backup stopped";
    case "backupBusy":
      return `backup busy with ${why.task}`;
    case "backupHeld":
      return `backup held: ${BACKUP_HOLD[why.hold] ?? "on hold"}`;
    case "alreadyMoved":
      return "already moved once";
    case "alreadySwapped":
      return "already swapped";
    case "moveNotCommitted":
      return `move to ${at(why.to)} not completed`;
    default:
      return "held by the board";
  }
}

/**
 * One phrase for each `Coverage` and `HeldWhy`, as the host recorded it (`QM-08`): the words of
 * `coverage_words` in `cf4`'s `render.rs`, begun as a line of their own. `task` is none for a
 * standing member's own attempt ("its work"). `short` leaves the task's number out, where its
 * own card says it.
 */
export function coverageWords(coverage: Coverage, task: string | null, short = false): string {
  const what = task ?? "its work";
  const first = task ?? "Its work";
  switch (coverage.state) {
    case "held":
      return `${short ? "On hold" : `${first} on hold`} · ${heldWhyWords(coverage.why)}`;
    case "moving":
      return short ? `Moving to ${at(coverage.to)}` : `Moving ${what} to ${at(coverage.to)}`;
    case "blocked":
      return `${short ? "Move" : `Move of ${what}`} to ${at(coverage.to)} blocked: its terminal did not confirm its stop`;
    case "moved": {
      if (!coverage.by) return `${short ? "Now" : `${first} now`} with ${at(coverage.to)} (backup)`;
      return `${short ? "Moved" : `${first} moved`} to ${at(coverage.to)} by ${mover(coverage.by)}`;
    }
    case "swapped":
      return `Seat now runs its backup's model; the refused runs are on ${at(coverage.runsOn)}`;
    default:
      return `${first}: recorded by the board`;
  }
}

/** One phrase for each `NextTry`: the host's slot rule, worded. Never a time, and nothing worked out here. */
function nextWords(next: NextTry | undefined, name: string): string | null {
  switch (next?.kind) {
    case "triesFirst":
      return `Its next new task tries @${name} first.`;
    case "afterTask":
      return `Takes new tasks once ${at(next.on)} finishes ${next.task}`;
    case "afterHeld":
      return `New tasks wait until ${next.task} is reassigned, resumed or cancelled`;
    default:
      return null;
  }
}

/**
 * A member's own limit in words: the one formatter every view reads (`QM-08`). Each field is
 * the host's fact, worded; none is worked out from another view.
 */
export interface LimitWords {
  kind: LimitKind;
  /** False for an older host, which sends `cooldownReason` and `cooldownUntilMs` only: a heading and a pause. */
  fromFacts: boolean;
  /** The host's fixed words, never the provider's text. */
  heading: string;
  /** "Fable limit reached · refused 13:05 on T-21 · provider resets 16:25". */
  line: Part[];
  /** What the host did with the refused attempt. None for a rate limit, a pause and an older host. */
  coverage: string | null;
  /** What its slot does with its next new task. */
  next: string | null;
  /** Its task, or its seat, stays with it and does not run until someone acts: the one amber case. */
  onHold: boolean;
  /** The board itself keeps new work from it until a time it set. */
  paused: boolean;
  /** The task the host named: the one refused, or rate limited now. */
  task: string | null;
  /**
   * Try again's accessible name, where the facts offer it: `tryAgainWords` of the member, then what
   * it does ("Try @w3 again now: resumes T-9"). A view still leaves it out while it cannot start.
   */
  retry: string | null;
}

/**
 * The words Try again shows, and the start of its accessible name: "Try @w3 again now". They name
 * the member it starts, a backup by the backup's own name, so that the words on a button are in its
 * name in one piece and saying them picks that button. Every view shows these and no words of its own.
 */
export const tryAgainWords = (name: string) => `Try @${name} again now`;

/**
 * An older host's hold by the kind its whole reason names, in the board's fixed words: the same
 * three as `legacy_hold_words` in `cf4`'s `render.rs` (`QM-A26`). It claims no refusal of the
 * member's own, since such a hold may have come from another member's, and the reason itself is
 * never shown.
 */
function olderHeading(reason: string): [LimitKind, string] {
  switch (reason) {
    case "model unavailable or moved":
    case "its model is unavailable or has been moved":
      return ["model", "Model unavailable"];
    case "repeated harness errors":
      return ["errors", "Paused after errors"];
    default:
      return ["legacy", "On hold"];
  }
}

/**
 * An older host says only that its board pauses the member, and until when: no task, reset,
 * coverage or next, and no Try again (`QM-A26`).
 */
function olderHostWords(member: MemberView, nowMs: number): LimitWords | null {
  const { cooldownReason, cooldownUntilMs: until } = member;
  if (!cooldownReason || (until !== undefined && until <= nowMs)) return null;
  const [kind, heading] = olderHeading(cooldownReason);
  return {
    kind,
    fromFacts: false,
    heading,
    line: until === undefined ? [heading] : [heading, " · Board pause ends ", clockTime(until, nowMs)],
    coverage: null,
    next: null,
    onHold: false,
    paused: true,
    task: null,
    retry: null,
  };
}

/**
 * The words for `member`'s own limit, or none. From the host's `limit` where it sends one;
 * else from an older host's `cooldownReason` and `cooldownUntilMs`. A board link is never read
 * here, and nothing here is read as one.
 */
export function limitWords(member: MemberView, nowMs: number): LimitWords | null {
  const limit = member.limit;
  if (!limit) return olderHostWords(member, nowMs);
  const { kind, heading } = limit;
  const task = limit.task ?? null;
  const next = nextWords(limit.next, member.name);
  const again = tryAgainWords(member.name);
  const words = { kind, fromFacts: true, heading, coverage: null, next, onHold: false, paused: false, task };
  if (kind === "usage" || kind === "credit") {
    const line: Part[] = [heading];
    if (limit.atMs !== undefined) {
      line.push(" · refused ", clockTime(limit.atMs, nowMs));
      if (task) line.push(` on ${task}`);
    } else if (task) {
      line.push(` · on ${task}`);
    }
    const reset = limit.providerResetMs;
    if (kind === "credit") {
      line.push(" · does not reset by itself");
    } else if (reset === undefined) {
      line.push(" · provider gave no reset time");
    } else if (reset > nowMs) {
      // Only what the provider stated. Once passed it is dated, never shown as still to come.
      line.push(" · provider resets ", clockTime(reset, nowMs));
    } else {
      line.push(" · provider's stated reset ", clockTime(reset, nowMs), " has passed");
    }
    const state = limit.coverage?.state;
    const kept = state === "held" || state === "blocked";
    // A standing member has no task: its own terminal was refused, and Try again is its retry. A
    // Lead's swap is done: its seat runs on, nothing is held and nothing waits to be tried. A later
    // refusal of the swapped seat is a hold like any other (`alreadySwapped`), and keeps its retry.
    const done = state === "moving" || state === "moved" || state === "swapped";
    const retry = task ? (kept ? `${again}: resumes ${task}` : null) : done ? null : again;
    return { ...words, line, coverage: limit.coverage ? coverageWords(limit.coverage, task) : null, onHold: kept, retry };
  }
  if (kind === "rate") {
    // Its terminal is live in its error: nothing is held, moved or covered.
    return { ...words, line: task ? [heading, ` on ${task}`] : [heading], retry: task ? `${again}: resumes ${task}` : null };
  }
  // A kind this window does not know: the host's heading, and nothing made of it.
  if (kind !== "model" && kind !== "errors" && kind !== "legacy") return { ...words, line: [heading], retry: null };
  // A model, repeated-errors or unrecognised hold: the board's own pause, with the time it set.
  const until = limit.pauseUntilMs;
  if (until !== undefined && until <= nowMs) return null;
  return {
    ...words,
    task: null,
    line: until === undefined ? [heading] : [heading, " · Board pause ends ", clockTime(until, nowMs)],
    paused: true,
    retry: `${again}: ends its board pause`,
  };
}

/** Both lines as text, as a row reads them: "Usage limit reached · refused 14:02 on T-9 · … / T-9 on hold · no backup". */
export function limitPlain(words: LimitWords): string {
  return [plain(words.line), words.coverage].filter(Boolean).join(" / ");
}

/** When the board's own pause of `member` ends, where it set a time: the one moment a view wakes for. */
export function pauseEndsMs(member: MemberView): number | undefined {
  return member.limit ? member.limit.pauseUntilMs : member.cooldownUntilMs;
}

/** Configuration identifies the affected member. Only the host's heading can name a breached limit. */
export function limitMember(name: string, member?: MemberView): string {
  const model = member && member.startedOn === null ? member.modelName || member.model : null;
  return model ? `@${name} · ${model}` : `@${name}`;
}

/**
 * The refused attempt a task carries, in words: on a task moved to another member, where it
 * came from ("from @fe2 · Fable limit reached 13:05"); on one still with the refused member,
 * what the host did with it. `detail` is the whole of it, for the drawer.
 */
export function taskRefusalWords(task: TaskView, nowMs: number): { card: Part[]; detail: Part[][]; onHold: boolean; canGive: boolean } | null {
  const refusal = task.refusal;
  if (!refusal) return null;
  const { coverage, heading, member } = refusal;
  const when = clockTime(refusal.atMs, nowMs);
  // The host's own word for it, as in `task_refusal_words` in `cf4`'s `render.rs`: nothing is read from who has the task.
  const moved = coverage.state === "moved";
  // A task that is over is not on hold, whatever is still recorded of its last attempt.
  const kept = (coverage.state === "held" || coverage.state === "blocked") && columnOf(task.state) !== "finished";
  const by = coverage.state === "moved" && coverage.by ? ` · moved by ${mover(coverage.by)}` : "";
  return {
    card: moved ? [`from ${at(member)} · ${heading} `, when, ...(by ? [by] : [])] : [coverageWords(coverage, task.id, true)],
    detail: [[`${heading} · refused `, when, ` on ${at(member)}`], [coverageWords(coverage, task.id)]],
    onHold: kept,
    // The host marks a held task: only that one can be given to another member (`QM-05`).
    canGive: kept,
  };
}

/** One task's move to a backup, as the host did it: mirrors `move_words` in `cf4`'s `render.rs`. */
export interface MoveWords {
  text: string;
  tone: "ok" | "pending" | "bad";
}

/** The asked-for backup (`to`) and who the board has the task with (`assignee`), each from its own field. */
export function moveWords(move: MoveView): MoveWords {
  const { task } = move;
  const [to, who] = [at(move.to), move.assignee ? `with @${move.assignee}` : "with no member"];
  const why = move.why ? `: ${move.why}` : "";
  switch (move.outcome) {
    case "moved":
      return move.assignee === move.to
        ? { tone: "ok", text: `Moved ${task} to ${to}.` }
        : { tone: "bad", text: `${task}: its move to ${to} was reported done, and the board has it ${who}.` };
    case "afterTurn":
      return { tone: "pending", text: `${task} moves to ${to} after this turn; it is ${who} until then.` };
    case "blocked":
      return { tone: "bad", text: `${task} was not moved to ${to} (blocked) and is ${who}${why}.` };
    default:
      return { tone: "bad", text: `${task} was not moved to ${to} (not eligible) and is ${who}${why}.` };
  }
}

/**
 * A worker's "move to backup" reply in words, one line for each task from `moves`. An older
 * host lists none and keeps a pause on the worker with no `limit`: that is said as it is,
 * without saying how each move went, which it does not tell.
 */
export function movesWords(member: MemberView, moves: readonly MoveView[] | undefined): MoveWords[] {
  if (moves?.length) return moves.map(moveWords);
  if (!member.limit && member.cooldownReason) {
    return [{
      tone: "pending",
      text: `@${member.name}'s tasks under way move to its backup, each as its terminal comes to rest, or now. This host does not say how each move went.`,
    }];
  }
  return [{ tone: "pending", text: `@${member.name} has no current task to move.` }];
}

/** The terminal `member` has for `task`, or its own for none: its pane, and whether it runs. */
function terminalFor(member: MemberView, task: string | null): { paneId: string | null; running: boolean } | null {
  const own = (member.terminals ?? []).find((one) => one.task === task);
  if (own) return own;
  // A member's own terminal is also its first, which the member itself carries.
  return task === null ? { paneId: member.paneId, running: member.running } : null;
}

/**
 * Whether a reply shows a new start of `task`'s terminal (or the member's own, for none): one
 * running in a pane the member did not have for it before. Every start has a pane of its own, so
 * the same pane running is the terminal that already ran, and a running flag alone says nothing.
 */
function startShown(before: MemberView, after: MemberView, task: string | null): "new" | "same" | "none" | "unknown" {
  const now = terminalFor(after, task);
  if (!now?.running) return "none";
  const was = terminalFor(before, task);
  if (now.paneId !== null && now.paneId !== (was?.paneId ?? null)) return "new";
  return was?.running ? "same" : "unknown";
}

/**
 * What Try again came to (`QM-09`), from the member as the window had it when it was pressed
 * (`before`) against the member in the host's reply. Each is said by its own evidence, apart from
 * the others: what was cleared (a limit that is gone), what was restarted (a new running terminal
 * for the task or the standing member tried), a start that failed (the host's own task and
 * reason), and what the host still records. Nothing is claimed that neither shows.
 */
export function triedAgainWords(before: MemberView | null, reply: Extract<BoardReply, { reply: "memberStarted" }>, nowMs: number): MoveWords[] {
  const { member } = reply;
  const who = `@${member.name}`;
  const tried = before && limitWords(before, nowMs);
  const after = limitWords(member, nowMs);
  const lines: MoveWords[] = [];
  if (tried && !after) {
    const cleared = tried.paused
      ? `Board pause ended for ${who}.`
      : tried.onHold
        ? `Hold cleared: ${tried.task ?? who}.`
        : `Cleared for ${who}: ${tried.heading}.`;
    lines.push({ tone: "ok", text: cleared });
  }
  // The terminal that was tried: its task's, or a standing member's own. A board pause holds no
  // attempt of its own, so ending one is only that.
  const key = !before || !tried || tried.paused ? undefined : (tried.task ?? (outlivesTasks(before.role) ? null : undefined));
  const shown = before && key !== undefined ? startShown(before, member, key) : "unknown";
  if (shown === "new") lines.push({ tone: "ok", text: key ? `${key} restarted on ${who}.` : `${who} restarted.` });
  const failed = stoppedOrStartedBut(reply);
  if (failed) {
    // The host's own reason: an unconfirmed stop and a failed launch each read as it gave them.
    lines.push({ tone: "bad", text: `${who} ${failed}` });
  } else if (shown === "same") {
    lines.push({ tone: "pending", text: `${key ? `${key} was already running on ${who}` : `${who} was already running`}: the board's reply shows no new start.` });
  } else if (shown === "none") {
    lines.push({ tone: "pending", text: `The board's reply shows no terminal running for ${key ? `${key} on ${who}` : who}.` });
  }
  // With a start that failed, a held task stays held: its hold is said as still there, never as cleared.
  if (after) lines.push({ tone: "pending", text: `Still showing for ${who}: ${limitPlain(after)}.` });
  return lines.length ? lines : [{ tone: "pending", text: `Asked the board to try ${who} again.` }];
}

/**
 * A Lead's switch to its backup, from the member the host replied with (`memberSwitched`): put off
 * to its turn's end while `switchingTo` says so, else done, on what the reply shows it on. Nothing
 * is taken from what was asked, and no launch is promised: a terminal still as it was started is
 * said as that.
 */
export function seatSwitchWords(member: MemberView): MoveWords {
  const who = `@${member.name}`;
  if (member.switchingTo) return { tone: "pending", text: `${who} changes to its backup's ${member.switchingTo} after its current turn.` };
  return member.startedOn === null
    ? { tone: "ok", text: `${who} is now on its backup's ${memberLine(member)}.` }
    : { tone: "pending", text: `${who} is set to its backup's ${memberLine(member)}.` };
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

/** Only the slot wait names the resting primaries. A routed task can be in a different member's row. */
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
    return [{ name, member, heading: (member && limitWords(member, nowMs)?.heading) ?? PAUSED }];
  });
}

/**
 * A routed task the host holds in line while this host's Architect / Advisor global rules conflict
 * (`SlotWait::RulesConflict`): no member's doing, and the person's to end in Settings. What is
 * said names the conflict and where it is resolved, never a word of the rules.
 */
export const heldByRulesConflict = (task: TaskView): boolean => task.state === "lined" && task.slotWait?.reason === "rulesConflict";

/** On its card. */
export const RULES_CONFLICT_CARD = "Held · Architect / Advisor rules conflict";
/** In its drawer, in full. */
export const RULES_CONFLICT_DETAIL =
  "Held in line: the Architect / Advisor global rules on this host conflict. Choose which to keep in Settings → Global rules, and this task is given out.";

/** What holds a waiting task's slot, as its card says it under its mark: the rules conflict, or the members the board pauses. */
export function slotWaitCardWords(task: TaskView, members: readonly MemberView[], nowMs: number): string | null {
  return heldByRulesConflict(task) ? RULES_CONFLICT_CARD : restingCardWords(task, members, nowMs);
}

/** The queue label already names an explicit assignee. A routed wait names each member, one to a line. */
export function restingCardWords(task: TaskView, members: readonly MemberView[], nowMs: number): string | null {
  if (task.state !== "lined" || task.slotWait?.reason !== "resting") return null;
  const lines = restingMembers(task, members, nowMs).map(({ name, heading }) => (name === task.assignee ? heading : `@${name} · ${heading}`));
  return lines.join("\n") || null;
}

/** Drawer detail, a line each. A backup can free the slot earlier than the named member's own pause ends. */
export function restingSlotWords(task: TaskView, members: readonly MemberView[], nowMs: number): Part[][] | null {
  const wait = task.slotWait;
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
        const genericResume = own === "project is paused; resume with: cf4 project resume" ||
          own === "project is paused; only the user can resume it" ||
          own === "project is archived; restore with: cf4 project restore" ||
          own === "project is archived; only the user can restore it";
        if (off === "paused" && genericResume && (heldOnResume(link) || restartPendingFor(link))) return null;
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
        // The board's own pause sends new work past it, so it does not look ready. A usage,
        // credit or rate limit pauses nothing: its next task tries it.
        return limitWords(member, nowMs)?.paused ? { text: PAUSED, lamp: "cooldown" } : { text: "Ready", lamp: "ready" };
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
export function notRunningWords(member: MemberView, paused = false, whole = member, archived = false): [string, string] {
  if (restartPending(whole)) {
    // Every card already shows this key's status in its header.
    const why = heldBesideLink(member, whole, true) ?? (archived ? "Project archived." : paused || member.off === "paused" ? "Project paused." : "");
    return ["No terminal to show.", why];
  }
  if (archived) {
    return ["Project archived.", "Restore this project to Closed before resuming."];
  }
  if (paused || member.off === "paused") {
    if (member.stopped || member.off === "stopped") {
      return ["Stopped.", "Resume the project first; stopped members stay stopped until you start them."];
    }
    // The card is scoped to one key. A different task's incident does not block this one.
    if (member.boardLinks?.some(heldOnResume)) {
      return ["Project paused.", heldBesideLink(member) ?? ""];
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
  if (!member.paneId && member.boardLinks?.length) {
    // The key survived the pane. Do not promise another start.
    return ["No terminal to show.", heldBesideLink(member) ?? ""];
  }
  const kept = member.limit?.coverage;
  if (kept?.state === "held" || kept?.state === "blocked") {
    // Its terminal was ended at the hold. No message, timer or pass starts it again.
    return ["On hold.", `${coverageWords(kept, member.limit?.task ?? null)}. Nothing retries it by itself.`];
  }
  if (member.off === "starting") {
    return ["Starting…", member.held ?? "Waiting for terminal to start."];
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

/** A key can outlast its pane during recovery. It has no screen to attach. */
export type TerminalSlot = TerminalView | { task: string; paneId: null; running: false; status: null; held: string | null };

/** Rows and cards use the same keys, without treating a missing screen as a pane. */
export function taskTerminalSlots(member: MemberView): TerminalSlot[] {
  const slots: TerminalSlot[] = taskTerminals(member);
  const missing = member.boardLinks?.filter((link) => link.task !== null && !slots.some((one) => one.task === link.task));
  if (!missing?.length) return slots;
  // A stop guard can outlast the task itself. The first link need not belong to
  // the member's first open task. Leave ambiguous holds in the member's summary.
  const matches = member.paneId ? [] : missing.filter((link) => withoutLinkFallback({ ...member, boardLinks: [link] }) !== member.held);
  for (const link of missing) {
    if (link.task === null) continue;
    const held = matches.length === 1 && matches[0] === link ? member.held : null;
    slots.push({ task: link.task, paneId: null, running: false, status: null, held });
  }
  return slots;
}

/** Projects a member view onto one of its task-scoped terminals. */
export function asTerminal(member: MemberView, terminal: TerminalSlot): MemberView {
  const { off: memberOff, boardLinks, limit, cooldownReason, cooldownUntilMs, ...rest } = member;
  const link = boardLinks?.find((one) => one.task === terminal.task);
  const off: Off = member.stopped ? "stopped" : memberOff === "paused" ? "paused" : "ended";
  // A limit the host put on one task is that task's alone. A pause is the member's, on each of
  // its terminals. Another task's limit leaves nothing behind here to be read as an older host's.
  const own = !limit || limit.task === undefined || limit.task === terminal.task;
  return {
    ...rest,
    paneId: terminal.paneId,
    running: terminal.running,
    status: terminal.status,
    held: terminal.held,
    ...(link ? { boardLinks: [link] } : {}),
    ...(own && limit ? { limit } : {}),
    ...(own && cooldownReason !== undefined ? { cooldownReason } : {}),
    ...(own && cooldownUntilMs !== undefined ? { cooldownUntilMs } : {}),
    ...(terminal.running ? {} : { off }),
  };
}

/** A task's move that waits for its turn to end, as the host keeps it on that terminal (`movingTo`). */
export function movingWords(terminal: TerminalSlot | null): string | null {
  const to = terminal && "movingTo" in terminal ? terminal.movingTo : undefined;
  return to && terminal?.task ? `${terminal.task} moves to @${to} after this turn` : null;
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
