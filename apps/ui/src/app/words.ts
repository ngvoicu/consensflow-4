// Plain-English labels for board views. Nothing here decides state — the host does.

import type { BoardLinkView } from "../bindings/BoardLinkView";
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
        // Only this key's generic Resume advice conflicts with its typed hold.
        const genericResume = own === "project is paused; resume with: cf4 project resume" ||
          own === "project is paused; only the user can resume it";
        if (off === "paused" && genericResume && (heldOnResume(link) || restartPendingFor(link))) return null;
        return own;
      }
    }
  }
  return held;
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
      case "ready":
        // Resting: new work goes past it to its backup, so it does not look ready.
        return cooldownWords(member, nowMs) !== null ? { text: "Cooling down", lamp: "cooldown" } : { text: "Ready", lamp: "ready" };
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

/** Heading and helper line shown inside a terminal card when the terminal is not running. */
export function notRunningWords(member: MemberView, paused = false, whole = member): [string, string] {
  if (restartPending(whole)) {
    // Every card already shows this key's status in its header.
    const why = heldBesideLink(member, whole, true) ?? (paused || member.off === "paused" ? "Project paused." : "");
    return ["No terminal to show.", why];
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
  const { off: memberOff, boardLinks, ...rest } = member;
  const link = boardLinks?.find((one) => one.task === terminal.task);
  const off: Off = member.stopped ? "stopped" : memberOff === "paused" ? "paused" : "ended";
  return {
    ...rest,
    paneId: terminal.paneId,
    running: terminal.running,
    status: terminal.status,
    held: terminal.held,
    ...(link ? { boardLinks: [link] } : {}),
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
