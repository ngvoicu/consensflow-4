// Board lanes and groups: permanent top Chief lane (unassigned/backlog tasks), followed by
// collapsible role groups (Leads first, then active taking roles), each with the lines that
// several of its members share. Counsel lives strictly in the left-hand CounselColumn and is
// omitted from the 6-column task table (`CCB-22`).

import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { Tier } from "../bindings/Tier";
import { roleGroupName, type SlotRole, SLOT_ROLES, slotRoleOf, TIERS } from "./projectForms";
import { hasTier } from "./roles";
import { asTerminal, columnOf, gaveUpWhy, heldBesideLink, inHand, linkNeedsAttention, taskTerminals } from "./words";

/** A row's tasks keyed by Kanban column state. */
export type Cells = Record<TaskState, TaskView[]>;

export interface Lane {
  member: MemberView;
  cells: Cells;
  /** Alternating zebra shade (backups inherit their primary's shade so pairs read together). */
  shade: "odd" | "even";
}

export interface ChiefLane {
  member: MemberView;
  cells: Cells;
}

/** A role with a band on the board: a legacy advisor's is the Architect / Advisor one. */
export type GroupRole = SlotRole;

/**
 * The line of a role and tier that several members hold: its routed tasks are no member's yet,
 * and each goes to the first of them to be free. No member's row, so the board's order of those
 * members does not move its cards.
 */
export interface SharedQueue {
  role: GroupRole;
  tier: Tier | null;
  /** The primary members that share it, in the board's order. */
  holders: string[];
  cells: Cells;
}

export interface Lanes {
  chief: ChiefLane | null;
  workers: Lane[];
  queues: SharedQueue[];
}

/** One collapsible role section on the board (Leads first, then active taking roles). */
export interface LaneGroup {
  role: GroupRole;
  label: string;
  /** Its shared lines, the most critical tier first: shown above its members. */
  queues: SharedQueue[];
  lanes: Lane[];
}

const GROUP_ORDER: readonly GroupRole[] = SLOT_ROLES.map((one) => one.role);

/** Display heading for a board role band: "Leads", "Workers", "Frontend designers", "Architects / Advisors". */
export const groupLabel = (role: GroupRole): string => roleGroupName(role);

/** A shared line's name: "Leads queue", "Complex workers queue", "Standard architects / advisors queue". */
export function queueLabel({ role, tier }: SharedQueue): string {
  const members = groupLabel(role);
  return tier === null ? `${members} queue` : `${tier[0]?.toUpperCase() ?? ""}${tier.slice(1)} ${members.toLowerCase()} queue`;
}

/**
 * Groups non-Chief, non-Counsel board lanes by role in canonical order (Leads first, then
 * `TAKING_ROLES`), sorts primaries by tier (`critical` → `light`) with each backup immediately
 * under its primary sharing its shade (`CCB-22`). Each group takes its role's shared lines.
 */
export function laneGroupsOf(lanes: Lane[], queues: SharedQueue[] = []): LaneGroup[] {
  const byRole = new Map<GroupRole, Lane[]>();
  for (const lane of lanes) {
    const role = slotRoleOf(lane.member.role);
    if (role === null) {
      continue;
    }
    const list = byRole.get(role) ?? [];
    list.push(lane);
    byRole.set(role, list);
  }
  const tierRank = (tier: MemberView["tier"]) => {
    if (tier === null) {
      return TIERS.length;
    }
    const idx = TIERS.indexOf(tier);
    return idx === -1 ? TIERS.length : idx;
  };
  const groups: LaneGroup[] = [];
  for (const role of GROUP_ORDER) {
    const raw = byRole.get(role);
    if (!raw || raw.length === 0) {
      continue;
    }
    const primaries = raw
      .filter((lane) => lane.member.backupOf === null)
      .map((lane, idx) => ({ lane, idx }))
      .sort((a, b) => tierRank(a.lane.member.tier) - tierRank(b.lane.member.tier) || a.idx - b.idx)
      .map((entry) => entry.lane);
    const backupsByOwner = new Map<string, Lane[]>();
    const orphanBackups: Lane[] = [];
    const primaryNames = new Set(primaries.map((lane) => lane.member.name));
    for (const lane of raw) {
      if (lane.member.backupOf === null) {
        continue;
      }
      if (primaryNames.has(lane.member.backupOf)) {
        const list = backupsByOwner.get(lane.member.backupOf) ?? [];
        list.push(lane);
        backupsByOwner.set(lane.member.backupOf, list);
      } else {
        orphanBackups.push(lane);
      }
    }
    const ordered: Lane[] = [];
    let pairIndex = 0;
    for (const primary of primaries) {
      const shade: "odd" | "even" = pairIndex % 2 === 0 ? "odd" : "even";
      pairIndex += 1;
      ordered.push({ ...primary, shade });
      const backups = backupsByOwner.get(primary.member.name);
      if (backups) {
        for (const bk of backups) {
          ordered.push({ ...bk, shade });
        }
      }
    }
    for (const orphan of orphanBackups) {
      const shade: "odd" | "even" = pairIndex % 2 === 0 ? "odd" : "even";
      pairIndex += 1;
      ordered.push({ ...orphan, shade });
    }
    const shared = queues.filter((queue) => queue.role === role).sort((a, b) => tierRank(a.tier) - tierRank(b.tier));
    groups.push({ role, label: groupLabel(role), queues: shared, lanes: ordered });
  }
  return groups;
}

const empty = (): Cells => ({
  backlog: [],
  queued: [],
  lined: [],
  working: [],
  waiting: [],
  done: [],
  finished: [],
  checked: [],
  reopened: [],
  cancelled: [],
});

export function lanesOf(board: BoardView): Lanes {
  const workers: Lane[] = board.members
    .filter((member) => member.role !== "chief" && member.role !== "counsel")
    .map((member, at) => ({ member, cells: empty(), shade: at % 2 === 0 ? "odd" : "even" }));
  const byName = new Map(workers.map((lane) => [lane.member.name, lane]));
  const queues = new Map<string, SharedQueue>();
  // Where a task with no member yet waits, as the host lines it up: on the row of the one primary
  // that holds its role and tier, stopped or not, or in the line that several of them share.
  const routedTo = (routed: NonNullable<TaskView["routed"]>): Cells | undefined => {
    const role = slotRoleOf(routed.role);
    if (role === null) {
      return undefined;
    }
    const { tier } = routed;
    // One pool for both words: a route kept as `advisor` waits for the same members as `architect`.
    const holders = workers.filter(
      ({ member }) => member.backupOf === null && slotRoleOf(member.role) === role && (!hasTier(role) || member.tier === tier),
    );
    if (holders.length < 2) {
      return holders[0]?.cells;
    }
    const key = `${role} ${tier}`;
    const queue = queues.get(key) ?? { role, tier, holders: holders.map(({ member }) => member.name), cells: empty() };
    queues.set(key, queue);
    return queue.cells;
  };
  const others = empty();
  for (const task of board.tasks) {
    const cells = task.assignee !== null ? byName.get(task.assignee)?.cells : task.routed !== null ? routedTo(task.routed) : undefined;
    if (cells) {
      cells[columnOf(task.state)].push(task);
    } else {
      others[columnOf(task.state)].push(task);
    }
  }
  const chief = board.members.find((member) => member.role === "chief") ?? null;
  return { chief: chief && { member: chief, cells: others }, workers, queues: [...queues.values()] };
}

/** Max individual cards rendered in a cell before collapsing into a stack tile. */
export const CELL_HOLDS = 3;

export type Cell = { kind: "cards"; tasks: TaskView[] } | { kind: "stack"; tasks: TaskView[] };

const numberOf = (task: TaskView): number => Number.parseInt(task.id.replace(/^\D+/, ""), 10) || 0;

export function cellOf(tasks: TaskView[]): Cell {
  if (tasks.length <= CELL_HOLDS) {
    return { kind: "cards", tasks };
  }
  return { kind: "stack", tasks: [...tasks].sort((a, b) => numberOf(b) - numberOf(a)) };
}

/** Whether a member currently holds an active task in hand. */
export function holdsTask(board: BoardView, member: MemberView): boolean {
  return board.tasks.some((task) => task.assignee === member.name && inHand(task));
}

export type Mark = "working" | "waiting" | "attention" | "done";

/** How many members need the person, as a folded band and the collapsed Board's rail say it. */
export const attentionWords = (count: number) => `${count} need${count === 1 ? "s" : ""} attention`;

/**
 * The members of the role bands whose unread messages the board gave up delivering, each with
 * why: what the collapsed Board's rail counts, having no other words for them.
 */
export function gaveUpOn(members: readonly MemberView[]): Array<{ name: string; why: string }> {
  return members.flatMap((member) => {
    const why = member.role === "chief" || member.role === "counsel" ? null : gaveUpWhy(member);
    return why ? [{ name: member.name, why }] : [];
  });
}

/** Summary status pills shown beside a collapsed role band header. */
export function groupMarks(board: BoardView, lanes: Lane[]): Array<{ mark: Mark; text: string }> {
  let working = 0;
  let waiting = 0;
  let attention = 0;
  let done = 0;
  for (const { member, cells } of lanes) {
    // What each of its running terminals reports: a second task's terminal waits, works or
    // fails as the first does, and the member's own summary is only its oldest task's.
    const states = new Set(terminalsOf(member).map((one) => (one.member.running ? one.member.status?.state : undefined)));
    // The band counts members: once among those at work and once among those that wait, however
    // many of its terminals do either.
    if (states.has("working")) {
      working += 1;
    }
    if (states.has("blocked")) {
      waiting += 1;
    }
    // A sibling's link must survive a working first pane,
    // but two bad links or a simultaneous harness error still count only once. So does a
    // delivery the board gave up on: its terminal runs on, idle or at other work, and no
    // other hold on a live terminal is counted, since each of those ends by itself.
    const withoutPane = !member.paneId && member.boardLinks?.length;
    if (
      member.boardLinks?.some(linkNeedsAttention) ||
      states.has("error") ||
      gaveUpWhy(member) !== null ||
      (!member.running && ((!withoutPane && member.off === "ended") ||
        (!member.off && !member.stopped && heldBesideLink(member) !== null && holdsTask(board, member))))
    ) {
      attention += 1;
    }
    done += cells.done.length;
  }
  const marks: Array<{ mark: Mark; text: string }> = [];
  if (working > 0) {
    marks.push({ mark: "working", text: `${working} working` });
  }
  if (waiting > 0) {
    marks.push({ mark: "waiting", text: `${waiting} waiting` });
  }
  if (attention > 0) {
    marks.push({ mark: "attention", text: attentionWords(attention) });
  }
  if (done > 0) {
    marks.push({ mark: "done", text: `${done} done` });
  }
  return marks;
}

export interface InTerminal {
  member: MemberView;
  task: string | null;
}

/** A member as each of its task terminals, or as itself where it has none: what the board counts and shows of it. */
function terminalsOf(member: MemberView): InTerminal[] {
  const terminals = taskTerminals(member);
  return terminals.length === 0 ? [{ member, task: null }] : terminals.map((terminal) => ({ member: asTerminal(member, terminal), task: terminal.task }));
}

/** Items awaiting user action: blocked terminal prompts, unread inbox messages, and Counsel drafts. */
export function waitingForYou(board: BoardView): {
  inTerminal: InTerminal[];
  unread: number;
  pendingApprovals: MessageView[];
  inboxCount: number;
  count: number;
} {
  const inTerminal = board.members.flatMap(terminalsOf).filter(({ member }) => member.running && member.status?.state === "blocked");
  const pendingApprovals = board.pendingApprovals ?? [];
  const inboxCount = board.unreadForYou + pendingApprovals.length;
  return {
    inTerminal,
    unread: board.unreadForYou,
    pendingApprovals,
    inboxCount,
    count: inTerminal.length + inboxCount,
  };
}
