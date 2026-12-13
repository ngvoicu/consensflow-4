// Board lanes and groups: permanent top Chief lane (unassigned/backlog tasks), followed by
// collapsible role groups (Leads first, then active taking roles). Counsel lives strictly in the
// left-hand CounselColumn and is omitted from the 6-column task table (`CCB-22`).

import type { BoardView } from "../bindings/BoardView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import { roleName, TAKING_ROLES, TIERS } from "./projectForms";
import { hasTier } from "./roles";
import { asTerminal, columnOf, heldBesideLink, inHand, linkNeedsAttention, taskTerminals } from "./words";

/** A row's tasks keyed by Kanban column state. */
export type Cells = Record<TaskState, TaskView[]>;

export interface Lane {
  member: MemberView;
  cells: Cells;
  /** Alternating zebra shade (backups inherit their primary's shade so pairs read together). */
  shade: "odd" | "even";
}

export interface ChiefLane {
  member: MemberView | null;
  cells: Cells;
}

export interface Lanes {
  chief: ChiefLane | null;
  workers: Lane[];
}

export type GroupRole = Exclude<MemberRole, "chief" | "counsel">;

/** One collapsible role section on the board (Leads first, then active taking roles). */
export interface LaneGroup {
  role: GroupRole;
  label: string;
  lanes: Lane[];
}

const GROUP_ORDER: readonly GroupRole[] = ["lead", ...TAKING_ROLES.map((one) => one.role)];

/** Display heading for a board role band: "Leads", "Workers", "Frontend designers". */
export function groupLabel(role: GroupRole): string {
  if (role === "lead") {
    return "Leads";
  }
  const base = roleName(role);
  return `${base[0]?.toUpperCase() ?? ""}${base.slice(1)}s`;
}

/**
 * Groups non-Chief, non-Counsel board lanes by role in canonical order (Leads first, then
 * `TAKING_ROLES`), sorts primaries by tier (`critical` → `light`) with each backup immediately
 * under its primary sharing its shade (`CCB-22`).
 */
export function laneGroupsOf(lanes: Lane[]): LaneGroup[] {
  const byRole = new Map<GroupRole, Lane[]>();
  for (const lane of lanes) {
    if (lane.member.role === "chief" || lane.member.role === "counsel") {
      continue;
    }
    const role = lane.member.role;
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
    groups.push({ role, label: groupLabel(role), lanes: ordered });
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
  const slotHolder = (role: MemberView["role"], tier: MemberView["tier"]) =>
    workers.find(
      (lane) =>
        lane.member.backupOf === null &&
        lane.member.role === role &&
        (!hasTier(role) || lane.member.tier === tier),
    );
  const others = empty();
  let any = false;
  for (const task of board.tasks) {
    const lane =
      task.assignee !== null
        ? byName.get(task.assignee)
        : task.routed !== null
          ? slotHolder(task.routed.role, task.routed.tier)
          : undefined;
    if (lane) {
      lane.cells[columnOf(task.state)].push(task);
    } else {
      others[columnOf(task.state)].push(task);
      any = true;
    }
  }
  const chief = board.members.find((member) => member.role === "chief") ?? null;
  return { chief: chief !== null || any ? { member: chief, cells: others } : null, workers };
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

/** Summary status pills shown beside a collapsed role band header. */
export function groupMarks(board: BoardView, lanes: Lane[]): Array<{ mark: Mark; text: string }> {
  let working = 0;
  let waiting = 0;
  let attention = 0;
  let done = 0;
  for (const { member, cells } of lanes) {
    const state = member.running ? member.status?.state : undefined;
    if (state === "working") {
      working += 1;
    } else if (state === "blocked") {
      waiting += 1;
    }
    // The band counts members. A sibling's link must survive a working first pane,
    // but two bad links or a simultaneous harness error still count only once.
    const withoutPane = !member.paneId && member.boardLinks?.length;
    if (
      member.boardLinks?.some(linkNeedsAttention) ||
      state === "error" ||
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
    marks.push({ mark: "attention", text: `${attention} need${attention === 1 ? "s" : ""} attention` });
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

/** Items awaiting user action: blocked terminal prompts, unread inbox messages, and Counsel drafts. */
export function waitingForYou(board: BoardView): {
  inTerminal: InTerminal[];
  unread: number;
  pendingApprovals: MessageView[];
  inboxCount: number;
  count: number;
} {
  const inTerminal = board.members
    .flatMap((member): InTerminal[] => {
      const terminals = taskTerminals(member);
      if (terminals.length === 0) {
        return [{ member, task: null }];
      }
      return terminals.map((terminal) => ({ member: asTerminal(member, terminal), task: terminal.task }));
    })
    .filter(({ member }) => member.running && member.status?.state === "blocked");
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
