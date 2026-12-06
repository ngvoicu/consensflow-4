import { describe, expect, it } from "vitest";
import {
  BOARD_LEAST,
  defaultLeadSplits,
  defaultShares,
  DIVIDER,
  dragAdjacentShares,
  dragLeadSplit,
  type Folds,
  LEAD_DIVIDER,
  LEAD_MIN_HEIGHT,
  presentColumns,
  RAIL_WIDTH,
  resolveColumns,
  shareStorageKey,
  TERMINAL_LEAST,
  toggled,
} from "./layout";

const open: Folds = { projects: false, leads: false, chief: false, board: false, workers: false };

describe("adaptive workspace columns and default shares", () => {
  it("computes visible columns in canonical order driven by leads, chief, and shown workers", () => {
    expect(presentColumns({ hasLeads: false, hasChief: false, hasShownWorkers: false })).toEqual(["board"]);
    expect(presentColumns({ hasLeads: false, hasChief: true, hasShownWorkers: false })).toEqual(["chief", "board"]);
    expect(presentColumns({ hasLeads: true, hasChief: true, hasShownWorkers: false })).toEqual(["leads", "chief", "board"]);
    expect(presentColumns({ hasLeads: true, hasChief: true, hasShownWorkers: true })).toEqual(["leads", "chief", "board", "workers"]);
    expect(presentColumns({ hasLeads: true, hasChief: false, hasShownWorkers: true })).toEqual(["leads", "board", "workers"]);
  });

  it("assigns 1/3|1/3|1/3 for 3 columns, 1/2|1/2 for 2 columns, and 28% proportional share for Workers", () => {
    const three = defaultShares(["leads", "chief", "board"]);
    expect(three.leads).toBeCloseTo(1 / 3, 5);
    expect(three.chief).toBeCloseTo(1 / 3, 5);
    expect(three.board).toBeCloseTo(1 / 3, 5);

    const two = defaultShares(["chief", "board"]);
    expect(two.chief).toBeCloseTo(0.5, 5);
    expect(two.board).toBeCloseTo(0.5, 5);

    const four = defaultShares(["leads", "chief", "board", "workers"]);
    expect(four.workers).toBeCloseTo(0.28, 5);
    expect(four.leads).toBeCloseTo(0.24, 5);
    expect(four.chief).toBeCloseTo(0.24, 5);
    expect(four.board).toBeCloseTo(0.24, 5);

    const withWorkers = defaultShares(["chief", "board", "workers"]);
    expect(withWorkers.workers).toBeCloseTo(0.28, 5);
    expect(withWorkers.chief).toBeCloseTo(0.36, 5);
    expect(withWorkers.board).toBeCloseTo(0.36, 5);
  });

  it("keys persisted shares per visible column set", () => {
    expect(shareStorageKey(["chief", "board"])).toBe("shares.chief+board");
    expect(shareStorageKey(["leads", "chief", "board", "workers"])).toBe("shares.leads+chief+board+workers");
  });
});

describe("collapsing panels and realistic minimum widths", () => {
  it("folds projects independently and prevents collapsing the last expanded column", () => {
    expect(toggled(open, "projects")).toEqual({ ...open, projects: true });
    const two = ["chief", "board"] as const;
    const chiefHidden = toggled(open, "chief", two);
    expect(chiefHidden).toEqual({ ...open, chief: true });
    // Collapsing board while chief is already collapsed brings chief back.
    expect(toggled(chiefHidden, "board", two)).toEqual({ ...open, chief: false, board: true });
    // Single-column board stays open.
    expect(toggled(open, "board", ["board"])).toEqual(open);
  });

  it("enforces 320px minimum per terminal column and 280px for board", () => {
    const present = ["leads", "chief", "board"] as const;
    // Skewed saved shares trying to crush leads below 320px.
    const cols = resolveColumns(present, open, { leads: 0.05, chief: 0.45, board: 0.5 }, 1200, "board");
    expect(cols.every((c) => !c.collapsed)).toBe(true);
    expect(cols.find((c) => c.id === "leads")!.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(cols.find((c) => c.id === "chief")!.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(cols.find((c) => c.id === "board")!.widthPx).toBeGreaterThanOrEqual(BOARD_LEAST);
    const totalWidth = cols.reduce((s, c) => s + c.widthPx, 0) + (present.length - 1) * DIVIDER;
    expect(totalWidth).toBe(1200);
  });

  it("auto-rails non-focused columns at 960px window width without marking userCollapsed", () => {
    const present = ["leads", "chief", "board", "workers"] as const;
    // 4 columns need 3*320 + 280 + 3*12 = 1276px > 960px; workers and leads auto-rail so chief + board fit.
    const cols = resolveColumns(present, open, defaultShares(present), 960, "chief");
    const workers = cols.find((c) => c.id === "workers")!;
    const leads = cols.find((c) => c.id === "leads")!;
    const chief = cols.find((c) => c.id === "chief")!;
    const board = cols.find((c) => c.id === "board")!;
    expect(workers.autoRailed).toBe(true);
    expect(workers.userCollapsed).toBe(false);
    expect(workers.widthPx).toBe(RAIL_WIDTH);
    expect(leads.autoRailed).toBe(true);
    expect(leads.widthPx).toBe(RAIL_WIDTH);
    expect(chief.collapsed).toBe(false);
    expect(chief.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(board.collapsed).toBe(false);
    expect(board.widthPx).toBeGreaterThanOrEqual(BOARD_LEAST);
  });

  it("keeps focused column expanded even when it is normally first to degrade", () => {
    const present = ["leads", "chief", "board", "workers"] as const;
    const cols = resolveColumns(present, open, defaultShares(present), 960, "workers");
    expect(cols.find((c) => c.id === "workers")!.collapsed).toBe(false);
    expect(cols.find((c) => c.id === "leads")!.autoRailed).toBe(true);
    expect(cols.find((c) => c.id === "chief")!.autoRailed).toBe(true);
  });

  it("clamps adjacent column drag to minimums without altering unrelated columns", () => {
    const present = ["leads", "chief", "board"] as const;
    const cols = resolveColumns(present, open, defaultShares(present), 1500, null);
    const dragged = dragAdjacentShares(cols, "leads", "chief", -400);
    // Leads clamped to 320px, board share unchanged.
    const totalExpanded = cols.reduce((s, c) => s + c.widthPx, 0);
    expect(dragged.leads * totalExpanded).toBeCloseTo(TERMINAL_LEAST, 1);
    expect(dragged.board * totalExpanded).toBeCloseTo(cols[2]!.widthPx, 1);
  });
});

describe("stacked Lead vertical splits", () => {
  it("defaults to [1], [0.5, 0.5], [1/3, 1/3, 1/3]", () => {
    expect(defaultLeadSplits(1)).toEqual([1]);
    expect(defaultLeadSplits(2)).toEqual([0.5, 0.5]);
    const three = defaultLeadSplits(3);
    expect(three).toHaveLength(3);
    for (const s of three) expect(s).toBeCloseTo(1 / 3, 5);
  });

  it("enforces LEAD_MIN_HEIGHT (head + 10 rows) when dragging lead vertical divider", () => {
    const totalHeight = 600;
    const usable = totalHeight - LEAD_DIVIDER;
    const dragged = dragLeadSplit([0.5, 0.5], 0, -400, totalHeight);
    expect(dragged[0]! * usable).toBeCloseTo(LEAD_MIN_HEIGHT, 1);
    expect(dragged[0]! + dragged[1]!).toBeCloseTo(1, 5);
  });
});
