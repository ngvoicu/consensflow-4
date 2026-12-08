import { describe, expect, it } from "vitest";
import {
  BOARD_LEAST,
  COUNSEL_DIVIDER,
  COUNSEL_MIN_HEIGHT,
  defaultCounselSplits,
  defaultShares,
  DIVIDER,
  dragAdjacentShares,
  dragCounselSplit,
  type Folds,
  presentColumns,
  purgeLegacyLayoutKeys,
  RAIL_WIDTH,
  resolveColumns,
  shareStorageKey,
  TERMINAL_LEAST,
  toggled,
} from "./layout";

const open: Folds = { projects: false, counsel: false, chief: false, board: false, terminals: false };

describe("adaptive workspace columns and default shares", () => {
  it("computes visible columns in canonical order driven by counsel and shown terminals", () => {
    expect(presentColumns({ hasCounsel: false, hasShownTerminals: false })).toEqual(["chief", "board"]);
    expect(presentColumns({ hasCounsel: true, hasShownTerminals: false })).toEqual(["counsel", "chief", "board"]);
    expect(presentColumns({ hasCounsel: false, hasShownTerminals: true })).toEqual(["chief", "board", "terminals"]);
    expect(presentColumns({ hasCounsel: true, hasShownTerminals: true })).toEqual(["counsel", "chief", "board", "terminals"]);
  });

  it("assigns 1/3|1/3|1/3 for 3 columns, 1/2|1/2 for 2 columns, and 28% proportional share for Terminals", () => {
    const three = defaultShares(["counsel", "chief", "board"]);
    expect(three.counsel).toBeCloseTo(1 / 3, 5);
    expect(three.chief).toBeCloseTo(1 / 3, 5);
    expect(three.board).toBeCloseTo(1 / 3, 5);

    const two = defaultShares(["chief", "board"]);
    expect(two.chief).toBeCloseTo(0.5, 5);
    expect(two.board).toBeCloseTo(0.5, 5);

    const four = defaultShares(["counsel", "chief", "board", "terminals"]);
    expect(four.terminals).toBeCloseTo(0.28, 5);
    expect(four.counsel).toBeCloseTo(0.24, 5);
    expect(four.chief).toBeCloseTo(0.24, 5);
    expect(four.board).toBeCloseTo(0.24, 5);

    const withTerminals = defaultShares(["chief", "board", "terminals"]);
    expect(withTerminals.terminals).toBeCloseTo(0.28, 5);
    expect(withTerminals.chief).toBeCloseTo(0.36, 5);
    expect(withTerminals.board).toBeCloseTo(0.36, 5);
  });

  it("keys persisted shares per visible column set", () => {
    expect(shareStorageKey(["chief", "board"])).toBe("shares.chief+board");
    expect(shareStorageKey(["counsel", "chief", "board", "terminals"])).toBe("shares.counsel+chief+board+terminals");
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
    const present = ["counsel", "chief", "board"] as const;
    const cols = resolveColumns(present, open, { counsel: 0.05, chief: 0.45, board: 0.5 }, 1200, "board");
    expect(cols.every((c) => !c.collapsed)).toBe(true);
    expect(cols.find((c) => c.id === "counsel")!.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(cols.find((c) => c.id === "chief")!.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(cols.find((c) => c.id === "board")!.widthPx).toBeGreaterThanOrEqual(BOARD_LEAST);
    const totalWidth = cols.reduce((s, c) => s + c.widthPx, 0) + (present.length - 1) * DIVIDER;
    expect(totalWidth).toBe(1200);
  });

  it("auto-rails non-focused columns at 960px window width without marking userCollapsed", () => {
    const present = ["counsel", "chief", "board", "terminals"] as const;
    const cols = resolveColumns(present, open, defaultShares(present), 960, "chief");
    const terminals = cols.find((c) => c.id === "terminals")!;
    const counsel = cols.find((c) => c.id === "counsel")!;
    const chief = cols.find((c) => c.id === "chief")!;
    const board = cols.find((c) => c.id === "board")!;
    expect(terminals.autoRailed).toBe(true);
    expect(terminals.userCollapsed).toBe(false);
    expect(terminals.widthPx).toBe(RAIL_WIDTH);
    expect(counsel.autoRailed).toBe(true);
    expect(counsel.widthPx).toBe(RAIL_WIDTH);
    expect(chief.collapsed).toBe(false);
    expect(chief.widthPx).toBeGreaterThanOrEqual(TERMINAL_LEAST);
    expect(board.collapsed).toBe(false);
    expect(board.widthPx).toBeGreaterThanOrEqual(BOARD_LEAST);
  });

  it("rails Counsel before opened Terminals at a 1440px window, unless Counsel is the one focused (R6)", () => {
    const present = ["counsel", "chief", "board", "terminals"] as const;
    const room = 1440 - 224;
    const railed = (focused: "counsel" | "chief" | "board" | "terminals") =>
      resolveColumns(present, open, defaultShares(present), room, focused)
        .filter((c) => c.autoRailed)
        .map((c) => c.id);
    expect(railed("board")).toEqual(["counsel"]);
    expect(railed("chief")).toEqual(["counsel"]);
    expect(railed("terminals")).toEqual(["counsel"]);
    expect(railed("counsel")).toEqual(["terminals"]);
  });

  it("keeps focused column expanded even when it is normally first to degrade", () => {
    const present = ["counsel", "chief", "board", "terminals"] as const;
    const cols = resolveColumns(present, open, defaultShares(present), 960, "terminals");
    expect(cols.find((c) => c.id === "terminals")!.collapsed).toBe(false);
    expect(cols.find((c) => c.id === "counsel")!.autoRailed).toBe(true);
    expect(cols.find((c) => c.id === "chief")!.autoRailed).toBe(true);
  });

  it("clamps adjacent column drag to minimums without altering unrelated columns", () => {
    const present = ["counsel", "chief", "board"] as const;
    const cols = resolveColumns(present, open, defaultShares(present), 1500, null);
    const dragged = dragAdjacentShares(cols, "counsel", "chief", -400);
    const totalExpanded = cols.reduce((s, c) => s + c.widthPx, 0);
    expect(dragged.counsel * totalExpanded).toBeCloseTo(TERMINAL_LEAST, 1);
    expect(dragged.board * totalExpanded).toBeCloseTo(cols[2]!.widthPx, 1);
  });

  it("preserves collapsed column share when dragging expanded adjacent columns", () => {
    const present = ["counsel", "chief", "board"] as const;
    const previous = { counsel: 0.3, chief: 0.35, board: 0.35, terminals: 0 };
    const cols = resolveColumns(present, { ...open, counsel: true }, previous, 1200, null);
    const dragged = dragAdjacentShares(cols, "chief", "board", 100, previous);
    expect(dragged.counsel).toBeCloseTo(0.3, 5);
    expect(dragged.chief + dragged.board).toBeCloseTo(0.7, 5);
    expect(dragged.chief).toBeGreaterThan(dragged.board);
  });
});

describe("stacked Counsel vertical splits and legacy key purge", () => {
  it("defaults to [1] and [0.5, 0.5]", () => {
    expect(defaultCounselSplits(0)).toEqual([]);
    expect(defaultCounselSplits(1)).toEqual([1]);
    expect(defaultCounselSplits(2)).toEqual([0.5, 0.5]);
  });

  it("enforces COUNSEL_MIN_HEIGHT (head + 10 rows) when dragging counsel vertical divider", () => {
    const totalHeight = 600;
    const usable = totalHeight - COUNSEL_DIVIDER;
    const dragged = dragCounselSplit([0.5, 0.5], 0, -400, totalHeight);
    expect(dragged[0]! * usable).toBeCloseTo(COUNSEL_MIN_HEIGHT, 1);
    expect(dragged[0]! + dragged[1]!).toBeCloseTo(1, 5);
  });

  it("purges legacy alpha.9 leads/workers localStorage keys while keeping current keys", () => {
    const bag = new Map<string, string>([
      ["cf4.layout.col.leads", "1"],
      ["cf4.layout.col.workers", "1"],
      ["cf4.layout.lead-splits.demo", "[0.5,0.5]"],
      ["cf4.layout.leads.folded.demo", "[\"lead1\"]"],
      ["cf4.layout.shares.leads+chief+board", "{}"],
      ["cf4.layout.shares.chief+board+workers", "{}"],
      ["cf4.layout.shares.chief+board", "{\"chief\":0.5,\"board\":0.5}"],
      ["cf4.layout.counsel.split.demo", "[0.5,0.5]"],
      ["cf4.other", "keep"],
    ]);
    const orig = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        get length() {
          return bag.size;
        },
        key(index: number) {
          return [...bag.keys()][index] ?? null;
        },
        removeItem(k: string) {
          bag.delete(k);
        },
      },
    });
    try {
      purgeLegacyLayoutKeys();
    } finally {
      if (orig) Object.defineProperty(globalThis, "localStorage", orig);
      else delete (globalThis as { localStorage?: Storage }).localStorage;
    }
    expect([...bag.keys()].sort()).toEqual([
      "cf4.layout.counsel.split.demo",
      "cf4.layout.shares.chief+board",
      "cf4.other",
    ]);
  });
});
