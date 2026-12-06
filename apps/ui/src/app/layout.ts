// Multi-column resizable and collapsible workspace layout (`A2-14`, `#18`, `#30`).
//
// Adaptive left-to-right columns (to the right of the Projects sidebar):
//   [Leads (when >= 1 lead)] | [Chief (when Chief staffed)] | [Board (always)] | [Workers (when >= 1 shown)]
//
// Horizontal shares are persisted per visible column set (`shares.<cols>`) only on explicit
// user drags. Minimum widths (320px per terminal column, 280px for board) are always enforced;
// when minimums exceed room width (e.g. 960px window), non-focused columns degrade automatically
// to 34px slim rails via CSS display:none without writing derived rails to storage.

/** Vertical drag divider between adjacent workspace columns. */
export const DIVIDER = 12;
/** Width of a collapsed or auto-railed workspace column. */
export const RAIL_WIDTH = 34;
/** Minimum usable width of the Kanban board column. */
export const BOARD_LEAST = 280;
/** Minimum usable width of any terminal column (Leads, Chief, Workers; `#18`). */
export const TERMINAL_LEAST = 320;
/** Minimum usable height of each Lead pane inside the Leads column (`head + 10 rows`, `#18`). */
export const LEAD_MIN_HEIGHT = 190;
/** Height of the horizontal resize handle between stacked Lead panes. */
export const LEAD_DIVIDER = 10;

export type WorkspaceColumn = "leads" | "chief" | "board" | "workers";
export const COLUMN_ORDER: readonly WorkspaceColumn[] = ["leads", "chief", "board", "workers"];

export type Panel = "projects" | WorkspaceColumn;

export interface Folds {
  projects: boolean;
  leads: boolean;
  chief: boolean;
  board: boolean;
  workers: boolean;
}

export interface ColumnPresence {
  hasLeads: boolean;
  hasChief: boolean;
  hasShownWorkers: boolean;
}

export interface ResolvedColumn {
  id: WorkspaceColumn;
  /** Explicitly collapsed by the user (persisted). */
  userCollapsed: boolean;
  /** Automatically degraded to a rail due to narrow window width (never persisted). */
  autoRailed: boolean;
  /** Effectively shown as a slim rail (`userCollapsed || autoRailed`). */
  collapsed: boolean;
  /** Resolved column width in CSS pixels (`RAIL_WIDTH` when collapsed). */
  widthPx: number;
  /** Minimum expanded width in CSS pixels. */
  minPx: number;
}

export function minWidthOf(column: WorkspaceColumn): number {
  return column === "board" ? BOARD_LEAST : TERMINAL_LEAST;
}

/** Visible workspace columns in canonical left-to-right order. */
export function presentColumns({ hasLeads, hasChief, hasShownWorkers }: ColumnPresence): WorkspaceColumn[] {
  const cols: WorkspaceColumn[] = [];
  if (hasLeads) cols.push("leads");
  if (hasChief) cols.push("chief");
  cols.push("board");
  if (hasShownWorkers) cols.push("workers");
  return cols;
}

/**
 * Default horizontal width shares for a set of present columns:
 * - Leads + Chief + Board => 1/3 | 1/3 | 1/3
 * - Chief + Board or Leads + Board => 1/2 | 1/2
 * - Board alone => 1
 * - With Workers open => Workers gets 28%, base columns share the remaining 72% proportionally.
 */
export function defaultShares(present: readonly WorkspaceColumn[]): Record<WorkspaceColumn, number> {
  const result: Record<WorkspaceColumn, number> = { leads: 0, chief: 0, board: 0, workers: 0 };
  if (present.length === 0) {
    result.board = 1;
    return result;
  }
  const hasWorkers = present.includes("workers");
  const base = present.filter((c) => c !== "workers");
  if (hasWorkers && base.length > 0) {
    result.workers = 0.28;
    const each = (1 - 0.28) / base.length;
    for (const c of base) {
      result[c] = each;
    }
    return result;
  }
  const each = 1 / present.length;
  for (const c of present) {
    result[c] = each;
  }
  return result;
}

/** Toggles a panel's user-collapse state, guaranteeing at least one present column stays open. */
export function toggled(folds: Folds, panel: Panel, present: readonly WorkspaceColumn[] = COLUMN_ORDER): Folds {
  if (panel === "projects") {
    return { ...folds, projects: !folds.projects };
  }
  if (folds[panel]) {
    return { ...folds, [panel]: false };
  }
  const next: Folds = { ...folds, [panel]: true };
  const anyExpanded = present.some((c) => !next[c]);
  if (!anyExpanded) {
    const fallback = present.find((c) => c !== panel && c === "board") ?? present.find((c) => c !== panel);
    if (fallback) {
      next[fallback] = false;
    } else {
      // Only column present cannot be collapsed.
      return folds;
    }
  }
  return next;
}

/** Degradation order when window width cannot satisfy all expanded minimums (lowest priority first). */
const DEGRADE_ORDER: readonly WorkspaceColumn[] = ["workers", "leads", "chief", "board"];

/**
 * Resolves exact pixel widths and non-persisted auto-rail degradation for the active columns.
 * Never mutates or writes clamped widths back to storage.
 */
export function resolveColumns(
  present: readonly WorkspaceColumn[],
  folds: Pick<Folds, WorkspaceColumn>,
  savedShares: Partial<Record<WorkspaceColumn, number>>,
  roomWidth: number,
  focused: WorkspaceColumn | null = null,
): ResolvedColumn[] {
  if (present.length === 0) {
    return [];
  }
  const defaults = defaultShares(present);
  const autoRailed = new Set<WorkspaceColumn>();
  const isCollapsed = (c: WorkspaceColumn) => folds[c] || autoRailed.has(c);

  // Ensure at least one present column is expanded even if persisted folds collapsed all.
  const expandedList = () => present.filter((c) => !isCollapsed(c));
  const initialExpanded = expandedList();
  const forceOpen: WorkspaceColumn | null =
    initialExpanded.length === 0 ? (present.includes("board") ? "board" : (present[0] ?? null)) : null;

  const effectivelyCollapsed = (c: WorkspaceColumn) => (c === forceOpen ? false : isCollapsed(c));
  const activeDividers = Math.max(0, present.length - 1);
  const dividersPx = activeDividers * DIVIDER;

  const neededPx = () => {
    let sum = dividersPx;
    for (const c of present) {
      sum += effectivelyCollapsed(c) ? RAIL_WIDTH : minWidthOf(c);
    }
    return sum;
  };

  // Auto-rail non-focused columns in degradation order until minimums fit or only 1 column remains.
  if (roomWidth > 0) {
    while (present.filter((c) => !effectivelyCollapsed(c)).length > 1 && neededPx() > roomWidth) {
      const candidate =
        DEGRADE_ORDER.find((c) => present.includes(c) && !effectivelyCollapsed(c) && c !== focused) ??
        DEGRADE_ORDER.find((c) => present.includes(c) && !effectivelyCollapsed(c));
      if (!candidate) {
        break;
      }
      autoRailed.add(candidate);
    }
  }

  const expanded = present.filter((c) => !effectivelyCollapsed(c));
  const railedCount = present.length - expanded.length;
  const available = Math.max(0, roomWidth - railedCount * RAIL_WIDTH - dividersPx);

  // Water-fill proportional distribution honoring each expanded column's minimum width.
  const weights = new Map<WorkspaceColumn, number>();
  let totalWeight = 0;
  for (const c of expanded) {
    const raw = savedShares[c];
    const w = typeof raw === "number" && Number.isFinite(raw) && raw > 0 ? raw : defaults[c] || 1;
    weights.set(c, w);
    totalWeight += w;
  }

  const widths = new Map<WorkspaceColumn, number>();
  const locked = new Set<WorkspaceColumn>();
  let remainingPx = available;
  let remainingWeight = totalWeight;

  // Iteratively lock any column whose proportional share falls below its minimum width.
  for (;;) {
    let lockedAny = false;
    for (const c of expanded) {
      if (locked.has(c)) continue;
      const w = weights.get(c) ?? 1;
      const proposed = remainingWeight > 0 ? (remainingPx * w) / remainingWeight : 0;
      const min = minWidthOf(c);
      if (proposed < min && remainingPx >= min) {
        widths.set(c, min);
        locked.add(c);
        remainingPx = Math.max(0, remainingPx - min);
        remainingWeight = Math.max(0, remainingWeight - w);
        lockedAny = true;
      }
    }
    if (!lockedAny) {
      break;
    }
  }

  const unlocked = expanded.filter((c) => !locked.has(c));
  let assigned = 0;
  for (let i = 0; i < unlocked.length; i += 1) {
    const c = unlocked[i]!;
    if (i === unlocked.length - 1) {
      widths.set(c, Math.max(0, Math.round(remainingPx - assigned)));
    } else {
      const w = weights.get(c) ?? 1;
      const px = Math.round(remainingWeight > 0 ? (remainingPx * w) / remainingWeight : remainingPx / unlocked.length);
      widths.set(c, Math.max(0, px));
      assigned += Math.max(0, px);
    }
  }

  return present.map((id) => {
    const collapsed = effectivelyCollapsed(id);
    return {
      id,
      userCollapsed: folds[id] && id !== forceOpen,
      autoRailed: autoRailed.has(id),
      collapsed,
      widthPx: collapsed ? RAIL_WIDTH : (widths.get(id) ?? minWidthOf(id)),
      minPx: minWidthOf(id),
    };
  });
}

/**
 * Updates horizontal shares when the person drags the divider between `leftId` and `rightId`
 * by `deltaPx`, clamping both sides to their minimum widths without altering unrelated columns.
 */
export function dragAdjacentShares(
  resolved: readonly ResolvedColumn[],
  leftId: WorkspaceColumn,
  rightId: WorkspaceColumn,
  deltaPx: number,
): Record<WorkspaceColumn, number> {
  const expanded = resolved.filter((c) => !c.collapsed);
  const left = expanded.find((c) => c.id === leftId);
  const right = expanded.find((c) => c.id === rightId);
  const totalPx = expanded.reduce((sum, c) => sum + c.widthPx, 0);
  const nextWidths = new Map(expanded.map((c) => [c.id, c.widthPx]));
  if (left && right && totalPx > 0) {
    const pairPx = left.widthPx + right.widthPx;
    const minLeft = Math.min(left.minPx, pairPx);
    const maxLeft = Math.max(minLeft, pairPx - right.minPx);
    const clampedLeft = Math.max(minLeft, Math.min(maxLeft, left.widthPx + deltaPx));
    nextWidths.set(leftId, clampedLeft);
    nextWidths.set(rightId, pairPx - clampedLeft);
  }
  const result: Record<WorkspaceColumn, number> = { leads: 0, chief: 0, board: 0, workers: 0 };
  if (totalPx > 0) {
    for (const c of expanded) {
      result[c.id] = (nextWidths.get(c.id) ?? c.widthPx) / totalPx;
    }
  }
  return result;
}

/** Default vertical split ratios for 1..3 stacked Lead panes (`1 -> [1]`, `2 -> [0.5, 0.5]`, `3 -> [1/3, 1/3, 1/3]`). */
export function defaultLeadSplits(count: number): number[] {
  if (count <= 0) return [];
  return Array.from({ length: count }, () => 1 / count);
}

/** Adjusts adjacent vertical Lead pane ratios by `deltaPx`, enforcing `LEAD_MIN_HEIGHT` (`head + 10 rows`). */
export function dragLeadSplit(splits: readonly number[], index: number, deltaPx: number, totalHeight: number): number[] {
  if (splits.length < 2 || index < 0 || index >= splits.length - 1) {
    return [...splits];
  }
  const dividers = (splits.length - 1) * LEAD_DIVIDER;
  const usable = Math.max(1, totalHeight - dividers);
  const next = [...splits];
  const pair = (next[index] ?? 0) + (next[index + 1] ?? 0);
  const minShare = usable >= splits.length * LEAD_MIN_HEIGHT ? LEAD_MIN_HEIGHT / usable : pair * 0.2;
  const clamped = Math.max(minShare, Math.min(pair - minShare, (next[index] ?? 0) + deltaPx / usable));
  next[index] = clamped;
  next[index + 1] = pair - clamped;
  return next;
}

// Local browser persistence (safe when storage is unavailable or refuses).

const key = (name: string) => `cf4.layout.${name}`;

export function kept(name: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key(name)) ?? null;
  } catch {
    return null;
  }
}

export function keep(name: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key(name), value);
  } catch {
    // No storage.
  }
}

export function shareStorageKey(present: readonly WorkspaceColumn[]): string {
  return `shares.${present.join("+")}`;
}

export function keptShares(present: readonly WorkspaceColumn[]): Record<WorkspaceColumn, number> {
  const defaults = defaultShares(present);
  const raw = kept(shareStorageKey(present));
  if (!raw) {
    return defaults;
  }
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    let sum = 0;
    const out: Record<WorkspaceColumn, number> = { leads: 0, chief: 0, board: 0, workers: 0 };
    for (const col of present) {
      const val = parsed[col];
      if (typeof val !== "number" || !Number.isFinite(val) || val <= 0) {
        return defaults;
      }
      out[col] = val;
      sum += val;
    }
    if (sum <= 0) return defaults;
    for (const col of present) {
      out[col] = out[col] / sum;
    }
    return out;
  } catch {
    return defaults;
  }
}

export function keepShares(present: readonly WorkspaceColumn[], shares: Partial<Record<WorkspaceColumn, number>>): void {
  const payload: Partial<Record<WorkspaceColumn, number>> = {};
  let sum = 0;
  for (const col of present) {
    const val = shares[col];
    if (typeof val === "number" && Number.isFinite(val) && val > 0) {
      payload[col] = val;
      sum += val;
    }
  }
  if (sum <= 0) return;
  for (const col of present) {
    if (payload[col] !== undefined) {
      payload[col] = payload[col]! / sum;
    }
  }
  keep(shareStorageKey(present), JSON.stringify(payload));
}

export function keptFolds(): Folds {
  return {
    projects: kept("projects") === "hidden",
    leads: kept("col.leads") === "hidden",
    chief: kept("col.chief") === "hidden",
    board: kept("col.board") === "hidden",
    workers: kept("col.workers") === "hidden",
  };
}

export function keepFolds(folds: Folds): void {
  keep("projects", folds.projects ? "hidden" : "shown");
  for (const col of COLUMN_ORDER) {
    keep(`col.${col}`, folds[col] ? "hidden" : "shown");
  }
}

export function keptLeadSplits(count: number): number[] {
  const defaults = defaultLeadSplits(count);
  if (count <= 1) return defaults;
  const raw = kept(`lead-splits.${count}`);
  if (!raw) return defaults;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed) || parsed.length !== count) return defaults;
    const nums = parsed.map(Number);
    if (nums.some((n) => !Number.isFinite(n) || n <= 0)) return defaults;
    const sum = nums.reduce((a, b) => a + b, 0);
    return sum > 0 ? nums.map((n) => n / sum) : defaults;
  } catch {
    return defaults;
  }
}

export function keepLeadSplits(count: number, splits: readonly number[]): void {
  if (count <= 1 || splits.length !== count) return;
  const sum = splits.reduce((a, b) => a + b, 0);
  if (sum <= 0) return;
  keep(`lead-splits.${count}`, JSON.stringify(splits.map((n) => n / sum)));
}
