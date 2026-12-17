// Multi-column resizable and collapsible workspace layout (`A2-14`, `#18`, `#30`, `CCB-20`).
//
// Left-to-right columns (to the right of the Projects sidebar):
//   [Counsel (0..3, hidden when 0)] | [Chief (always)] | [Board (always)] | [Terminals (closed until clicked)]
//
// Horizontal shares persist per visible column set (`shares.<cols>`) only on explicit user drags.
// Minimum widths (320px per terminal column, 280px for board) are always enforced; when minimums
// exceed room width, non-focused columns auto-rail to 34px via CSS display:none without writing
// derived rails to storage.

/** Vertical drag divider between adjacent workspace columns. */
export const DIVIDER = 12;
/** Width of a collapsed or auto-railed workspace column. */
export const RAIL_WIDTH = 34;
/** Minimum usable width of the Kanban board column. */
export const BOARD_LEAST = 280;
/** Minimum usable width of any terminal column (Counsel, Chief, Terminals; `#18`). */
export const TERMINAL_LEAST = 320;
/** Minimum usable height of each Counsel pane inside the Counsel column (`head + 10 rows`, `#18`). */
export const COUNSEL_MIN_HEIGHT = 190;
/** Height of the horizontal resize handle between stacked Counsel panes. */
export const COUNSEL_DIVIDER = 10;

export type WorkspaceColumn = "counsel" | "chief" | "board" | "terminals";
export const COLUMN_ORDER: readonly WorkspaceColumn[] = ["counsel", "chief", "board", "terminals"];

export type Panel = "projects" | WorkspaceColumn;

export interface Folds {
  projects: boolean;
  counsel: boolean;
  chief: boolean;
  board: boolean;
  terminals: boolean;
}

export interface ColumnPresence {
  hasCounsel: boolean;
  hasShownTerminals: boolean;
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
export function presentColumns({ hasCounsel, hasShownTerminals }: ColumnPresence): WorkspaceColumn[] {
  const cols: WorkspaceColumn[] = [];
  if (hasCounsel) cols.push("counsel");
  cols.push("chief", "board");
  if (hasShownTerminals) cols.push("terminals");
  return cols;
}

/**
 * Default horizontal width shares for a set of present columns:
 * - Counsel + Chief + Board => 1/3 | 1/3 | 1/3
 * - Chief + Board => 1/2 | 1/2
 * - With Terminals open => Terminals gets 28%, base columns share the remaining 72% proportionally.
 */
export function defaultShares(present: readonly WorkspaceColumn[]): Record<WorkspaceColumn, number> {
  const result: Record<WorkspaceColumn, number> = { counsel: 0, chief: 0, board: 0, terminals: 0 };
  if (present.length === 0) {
    result.board = 1;
    return result;
  }
  const hasTerminals = present.includes("terminals");
  const base = present.filter((c) => c !== "terminals");
  if (hasTerminals && base.length > 0) {
    result.terminals = 0.28;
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
      return folds;
    }
  }
  return next;
}

/**
 * Degradation order when window width cannot satisfy all expanded minimums (lowest priority
 * first). Counsel rails before Terminals: terminals are open because the person opened them
 * (`R6`); the focused column is never railed while another can be.
 */
const DEGRADE_ORDER: readonly WorkspaceColumn[] = ["counsel", "terminals", "chief", "board"];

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
 * The side a column folds to: where its rail sits, and where the arrow on its fold points while
 * it is open (folded, the arrow is turned to where it opens). Away from the columns that stay
 * open: left with them all to its right, right with them all to its left. Between open columns,
 * or the only one open (hiding it opens the Board, or for the Board a column to its left),
 * Counsel and Chief fold left, the Board and Terminals right.
 */
export function foldsTo(resolved: readonly ResolvedColumn[], id: WorkspaceColumn): "left" | "right" {
  const at = resolved.findIndex((col) => col.id === id);
  const openLeft = resolved.slice(0, at).some((col) => !col.collapsed);
  const openRight = resolved.slice(at + 1).some((col) => !col.collapsed);
  if (openLeft !== openRight) {
    return openLeft ? "right" : "left";
  }
  return id === "board" || id === "terminals" ? "right" : "left";
}

/** As wide as a column floats while peeked at from its rail: the Board's kanban whole, with no sideways scroll. */
export const PEEK_WIDTH = 920;
/** What a peeked column leaves in view of the columns it floats over, at their far edge: it is seen to float. */
export const PEEK_GUTTER = 40;

/**
 * Where a folded column floats while it is peeked at from its rail (`useRailPeek`), and how wide:
 * flush against the rail, over the side its folded arrow points to (the one it does not fold
 * to), or over the other side when only that one has the room. It stays inside the workspace,
 * short of the far edge of the columns it floats over.
 */
export function peekPlacement(resolved: readonly ResolvedColumn[], id: WorkspaceColumn): { side: "left" | "right"; width: number } {
  const at = resolved.findIndex((col) => col.id === id);
  const roomOf = (cols: readonly ResolvedColumn[]) => cols.reduce((sum, col) => sum + col.widthPx + DIVIDER, 0);
  const room = { left: roomOf(resolved.slice(0, at)), right: roomOf(resolved.slice(at + 1)) };
  const [opens, other] = foldsTo(resolved, id) === "left" ? (["right", "left"] as const) : (["left", "right"] as const);
  const side = room[opens] >= Math.min(PEEK_WIDTH + PEEK_GUTTER, room[other]) ? opens : other;
  return { side, width: Math.min(PEEK_WIDTH, room[side] - PEEK_GUTTER) };
}

/**
 * Updates horizontal shares when the user drags the divider between `leftId` and `rightId`
 * by `deltaPx`, preserving saved shares of any currently collapsed columns (`CCB-20`).
 */
export function dragAdjacentShares(
  resolved: readonly ResolvedColumn[],
  leftId: WorkspaceColumn,
  rightId: WorkspaceColumn,
  deltaPx: number,
  previous?: Partial<Record<WorkspaceColumn, number>>,
): Record<WorkspaceColumn, number> {
  const present = resolved.map((c) => c.id);
  const defaults = defaultShares(present);
  const expanded = resolved.filter((c) => !c.collapsed);
  const collapsed = resolved.filter((c) => c.collapsed);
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
  const result: Record<WorkspaceColumn, number> = { counsel: 0, chief: 0, board: 0, terminals: 0 };
  let collapsedSum = 0;
  for (const c of collapsed) {
    const prev = previous?.[c.id];
    const share = typeof prev === "number" && Number.isFinite(prev) && prev > 0 ? prev : defaults[c.id];
    result[c.id] = share;
    collapsedSum += share;
  }
  const expandedBudget = collapsedSum < 0.99 ? 1 - collapsedSum : 1;
  if (totalPx > 0) {
    for (const c of expanded) {
      result[c.id] = ((nextWidths.get(c.id) ?? c.widthPx) / totalPx) * expandedBudget;
    }
  }
  const total = present.reduce((sum, id) => sum + result[id], 0);
  if (total > 0) {
    for (const id of present) {
      result[id] /= total;
    }
  }
  return result;
}

/** Default vertical split ratios for stacked Counsel panes, equal shares: `1 -> [1]`, `2 -> [1/2, 1/2]`, `3 -> [1/3, 1/3, 1/3]`. */
export function defaultCounselSplits(count: number): number[] {
  if (count <= 0) return [];
  return Array.from({ length: count }, () => 1 / count);
}

/**
 * The two stacked Counsel panes a divider resizes. Divider `divider` stands under pane
 * `divider`: it resizes that pane against the next open pane below it, past any folded between
 * them, so each two open panes that follow one another have one divider, however many are
 * folded. `null` where pane `divider` is folded or none below it is open: that divider only
 * spaces the panes.
 */
export function counselResizePair(folded: readonly boolean[], divider: number): { upper: number; lower: number } | null {
  if (folded[divider] !== false) return null;
  const lower = folded.findIndex((isFolded, at) => at > divider && !isFolded);
  return lower < 0 ? null : { upper: divider, lower };
}

/**
 * Moves the boundary between two open Counsel panes by `deltaPx`. `upper` and `lower` trade
 * share and keep their sum; every other pane's share stays as it was, a folded one between them
 * too. `pairPx` is the height the two fill together. Neither goes under `COUNSEL_MIN_HEIGHT`,
 * nor under a fifth of the pair where the two together are too short for that.
 */
export function dragCounselSplit(splits: readonly number[], upper: number, lower: number, deltaPx: number, pairPx: number): number[] {
  const upperShare = splits[upper] ?? 0;
  const pair = upperShare + (splits[lower] ?? 0);
  if (upper < 0 || lower <= upper || lower >= splits.length || pair <= 0 || pairPx <= 0) {
    return [...splits];
  }
  const least = pairPx >= 2 * COUNSEL_MIN_HEIGHT ? COUNSEL_MIN_HEIGHT : pairPx * 0.2;
  const upperPx = Math.max(least, Math.min(pairPx - least, (upperShare / pair) * pairPx + deltaPx));
  const next = [...splits];
  next[upper] = (upperPx / pairPx) * pair;
  next[lower] = pair - next[upper];
  return next;
}

// Local browser persistence (safe when storage is unavailable or refuses).

const PREFIX = "cf4.layout.";
const key = (name: string) => `${PREFIX}${name}`;

const LEGACY_KEYS = new Set(["col.leads", "col.workers"]);

/** Removes obsolete alpha.9 `cf4.layout.*` keys (`leads`/`workers`) once at app load (`CCB-20`). */
export function purgeLegacyLayoutKeys(): void {
  try {
    const storage = globalThis.localStorage;
    if (!storage) return;
    const toRemove: string[] = [];
    for (let i = 0; i < storage.length; i += 1) {
      const full = storage.key(i);
      if (!full || !full.startsWith(PREFIX)) continue;
      const suffix = full.slice(PREFIX.length);
      if (
        LEGACY_KEYS.has(suffix) ||
        suffix.startsWith("lead-splits.") ||
        suffix.startsWith("leads.folded.") ||
        (suffix.startsWith("shares.") && (suffix.includes("leads") || suffix.includes("workers")))
      ) {
        toRemove.push(full);
      }
    }
    for (const full of toRemove) {
      storage.removeItem(full);
    }
  } catch {
    // No storage.
  }
}

purgeLegacyLayoutKeys();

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
    const out: Record<WorkspaceColumn, number> = { counsel: 0, chief: 0, board: 0, terminals: 0 };
    for (const col of present) {
      const val = parsed[col];
      const weight = typeof val === "number" && Number.isFinite(val) && val > 0 ? val : defaults[col];
      out[col] = weight;
      sum += weight;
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
  const defaults = defaultShares(present);
  const payload: Partial<Record<WorkspaceColumn, number>> = {};
  let sum = 0;
  for (const col of present) {
    const val = shares[col];
    const weight = typeof val === "number" && Number.isFinite(val) && val > 0 ? val : defaults[col];
    if (weight > 0) {
      payload[col] = weight;
      sum += weight;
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
    counsel: kept("col.counsel") === "hidden",
    chief: kept("col.chief") === "hidden",
    board: kept("col.board") === "hidden",
    terminals: kept("col.terminals") === "hidden",
  };
}

export function keepFolds(folds: Folds): void {
  keep("projects", folds.projects ? "hidden" : "shown");
  for (const col of COLUMN_ORDER) {
    keep(`col.${col}`, folds[col] ? "hidden" : "shown");
  }
}

const counselSplitsKey = (project: string) => `counsel.split.${project}`;

/**
 * A project's kept Counsel splits, by how many Counsels each divides: hiring or firing one
 * leaves the splits of every other count as they were. A bare list, as kept before they were
 * told apart by count, is its own count's.
 */
function keptCounselSplitsByCount(project: string): Record<string, unknown> {
  const raw = kept(counselSplitsKey(project));
  if (!raw) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) return { [parsed.length]: parsed };
    return parsed !== null && typeof parsed === "object" ? { ...parsed } : {};
  } catch {
    return {};
  }
}

export function keptCounselSplits(project: string, count: number): number[] {
  const defaults = defaultCounselSplits(count);
  if (count <= 1) return defaults;
  const stored = keptCounselSplitsByCount(project)[count];
  if (!Array.isArray(stored) || stored.length !== count) return defaults;
  const nums = stored.map(Number);
  if (nums.some((n) => !Number.isFinite(n) || n <= 0)) return defaults;
  const sum = nums.reduce((a, b) => a + b, 0);
  return nums.map((n) => n / sum);
}

export function keepCounselSplits(project: string, count: number, splits: readonly number[]): void {
  if (count <= 1 || splits.length !== count) return;
  const sum = splits.reduce((a, b) => a + b, 0);
  if (sum <= 0) return;
  keep(counselSplitsKey(project), JSON.stringify({ ...keptCounselSplitsByCount(project), [count]: splits.map((n) => n / sum) }));
}
