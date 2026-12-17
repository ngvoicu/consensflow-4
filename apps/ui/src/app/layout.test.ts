import { describe, expect, it } from "vitest";
import {
  BOARD_LEAST,
  COUNSEL_MIN_HEIGHT,
  counselResizePair,
  defaultCounselSplits,
  defaultShares,
  DIVIDER,
  dragAdjacentShares,
  dragCounselSplit,
  type Folds,
  foldsTo,
  keepCounselSplits,
  keptCounselSplits,
  PEEK_GUTTER,
  PEEK_WIDTH,
  peekPlacement,
  presentColumns,
  purgeLegacyLayoutKeys,
  RAIL_WIDTH,
  resolveColumns,
  type ResolvedColumn,
  shareStorageKey,
  TERMINAL_LEAST,
  toggled,
  type WorkspaceColumn,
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
  it("defaults to equal shares: [1], [1/2, 1/2] and [1/3, 1/3, 1/3]", () => {
    expect(defaultCounselSplits(0)).toEqual([]);
    expect(defaultCounselSplits(1)).toEqual([1]);
    expect(defaultCounselSplits(2)).toEqual([0.5, 0.5]);
    expect(defaultCounselSplits(3)).toEqual([1 / 3, 1 / 3, 1 / 3]);
  });

  it("gives a divider the next open pane below its own, past folded ones, and none where a side has no open pane", () => {
    const pairs = (folded: boolean[]) => folded.slice(0, -1).map((_, divider) => counselResizePair(folded, divider));
    const [open, shut] = [false, true];
    expect(pairs([open, open])).toEqual([{ upper: 0, lower: 1 }]);
    expect(pairs([open, shut])).toEqual([null]);
    expect(pairs([open, open, open])).toEqual([{ upper: 0, lower: 1 }, { upper: 1, lower: 2 }]);
    // The middle of three folded: the first divider is the top and bottom panes'.
    expect(pairs([open, shut, open])).toEqual([{ upper: 0, lower: 2 }, null]);
    expect(pairs([shut, open, open])).toEqual([null, { upper: 1, lower: 2 }]);
    expect(pairs([open, open, shut])).toEqual([{ upper: 0, lower: 1 }, null]);
    for (const oneOpenOrNone of [[shut, shut, open], [shut, open, shut], [open, shut, shut], [shut, shut, shut]]) {
      expect(pairs(oneOpenOrNone)).toEqual([null, null]);
    }
  });

  it("enforces COUNSEL_MIN_HEIGHT (head + 10 rows) when dragging counsel vertical divider", () => {
    const pairPx = 590;
    const up = dragCounselSplit([0.5, 0.5], 0, 1, -400, pairPx);
    expect(up[0]! * pairPx).toBeCloseTo(COUNSEL_MIN_HEIGHT, 1);
    expect(up[0]! + up[1]!).toBeCloseTo(1, 5);
    const down = dragCounselSplit([0.5, 0.5], 0, 1, 400, pairPx);
    expect(down[1]! * pairPx).toBeCloseTo(COUNSEL_MIN_HEIGHT, 1);
    // Two panes too short for that each keep a fifth of what they share.
    const short = dragCounselSplit([0.5, 0.5], 0, 1, -400, 300);
    expect(short[0]!).toBeCloseTo(0.2, 5);
  });

  it("moves share between the two panes named alone, by the pixels dragged of the height they fill", () => {
    // The outer two of three, the middle folded between them: 850px between the two.
    const thirds = [1 / 3, 1 / 3, 1 / 3];
    const dragged = dragCounselSplit(thirds, 0, 2, 100, 850);
    expect(dragged[1]).toBe(1 / 3);
    expect(dragged[0]! + dragged[2]!).toBeCloseTo(2 / 3, 10);
    expect(dragged[0]! / (dragged[0]! + dragged[2]!)).toBeCloseTo(525 / 850, 10);
    // Neighbours with the third open: its share is not touched either.
    const neighbours = dragCounselSplit(thirds, 1, 2, -50, 600);
    expect(neighbours[0]).toBe(1 / 3);
    expect(neighbours[1]! / (neighbours[1]! + neighbours[2]!)).toBeCloseTo(250 / 600, 10);
    // A pair that is none, or has no height yet, moves nothing.
    expect(dragCounselSplit(thirds, 2, 2, 50, 600)).toEqual(thirds);
    expect(dragCounselSplit(thirds, 0, 3, 50, 600)).toEqual(thirds);
    expect(dragCounselSplit(thirds, 0, 1, 50, 0)).toEqual(thirds);
  });

  it("keeps a project's splits by how many Counsels they divide, and reads a list kept before that as its own count's", () => {
    const bag = new Map<string, string>();
    const orig = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: { getItem: (k: string) => bag.get(k) ?? null, setItem: (k: string, v: string) => void bag.set(k, v) },
    });
    try {
      expect(keptCounselSplits("demo", 3)).toEqual([1 / 3, 1 / 3, 1 / 3]);
      // Kept as a bare list of two, before a third Counsel could be hired.
      bag.set("cf4.layout.counsel.split.demo", "[0.7,0.3]");
      expect(keptCounselSplits("demo", 2)).toEqual([0.7, 0.3]);
      expect(keptCounselSplits("demo", 3)).toEqual([1 / 3, 1 / 3, 1 / 3]);
      // A third is hired and its panes resized: the two's splits are there when it is fired again.
      keepCounselSplits("demo", 3, [0.5, 0.25, 0.25]);
      expect(JSON.parse(bag.get("cf4.layout.counsel.split.demo")!)).toEqual({ 2: [0.7, 0.3], 3: [0.5, 0.25, 0.25] });
      expect(keptCounselSplits("demo", 3)).toEqual([0.5, 0.25, 0.25]);
      expect(keptCounselSplits("demo", 2)).toEqual([0.7, 0.3]);
      keepCounselSplits("demo", 2, [0.4, 0.6]);
      expect(keptCounselSplits("demo", 2)).toEqual([0.4, 0.6]);
      expect(keptCounselSplits("demo", 3)).toEqual([0.5, 0.25, 0.25]);
      // What is not a usable list of that count is passed over for the equal shares.
      bag.set("cf4.layout.counsel.split.demo", JSON.stringify({ 3: [0.5, 0.5], 2: [1, -1] }));
      expect(keptCounselSplits("demo", 3)).toEqual([1 / 3, 1 / 3, 1 / 3]);
      expect(keptCounselSplits("demo", 2)).toEqual([0.5, 0.5]);
      bag.set("cf4.layout.counsel.split.demo", "not json");
      expect(keptCounselSplits("demo", 2)).toEqual([0.5, 0.5]);
      // One Counsel has nothing to split, and nothing is kept for it.
      keepCounselSplits("demo", 1, [1]);
      expect(bag.get("cf4.layout.counsel.split.demo")).toBe("not json");
    } finally {
      if (orig) Object.defineProperty(globalThis, "localStorage", orig);
      else delete (globalThis as { localStorage?: Storage }).localStorage;
    }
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

describe("the side a column folds to (BUC-A3)", () => {
  const SETS = [false, true].flatMap((hasCounsel) => [false, true].map((hasShownTerminals) => presentColumns({ hasCounsel, hasShownTerminals })));
  const railed = (present: readonly WorkspaceColumn[], folded: readonly WorkspaceColumn[]): ResolvedColumn[] =>
    present.map((id) => ({ id, userCollapsed: folded.includes(id), autoRailed: false, collapsed: folded.includes(id), widthPx: 0, minPx: 0 }));
  /** Every way a set's columns can be open or railed, with one open at the least. */
  const states = (present: readonly WorkspaceColumn[]) =>
    Array.from({ length: 2 ** present.length - 1 }, (_, bits) => railed(present, present.filter((_, at) => bits & (1 << at))));
  const sides = (resolved: readonly ResolvedColumn[]) => Object.fromEntries(resolved.map((col) => [col.id, foldsTo(resolved, col.id)]));

  it("is away from the open columns, wherever they are all on one side: for an open column and for a rail", () => {
    let decided = 0;
    for (const resolved of SETS.flatMap(states)) {
      resolved.forEach((col, at) => {
        const openLeft = resolved.slice(0, at).some((one) => !one.collapsed);
        const openRight = resolved.slice(at + 1).some((one) => !one.collapsed);
        if (openLeft === openRight) return;
        decided += 1;
        expect(foldsTo(resolved, col.id), `${col.id} in ${JSON.stringify(resolved.map((one) => [one.id, one.collapsed]))}`).toBe(openLeft ? "right" : "left");
      });
    }
    expect(decided).toBeGreaterThan(0);
  });

  it("is the side its rail goes to when the only open column is hidden, by the column the layout opens in its place", () => {
    for (const present of SETS) {
      for (const only of present) {
        const folds: Folds = { ...open, ...Object.fromEntries(present.filter((id) => id !== only).map((id) => [id, true])) };
        const before = resolveColumns(present, folds, {}, 2400);
        expect(before.filter((col) => !col.collapsed).map((col) => col.id)).toEqual([only]);
        const after = resolveColumns(present, toggled(folds, only, present), {}, 2400);
        const opened = after.findIndex((col) => !col.collapsed);
        expect(after[present.indexOf(only)]?.collapsed).toBe(true);
        expect(foldsTo(before, only), `${only} of ${present.join("+")}`).toBe(opened < present.indexOf(only) ? "right" : "left");
        // The rail it leaves has the same side: its arrow, turned, points to where it opens.
        expect(foldsTo(after, only)).toBe(foldsTo(before, only));
      }
    }
  });

  it("keeps Counsel and Chief to the left and the Board and Terminals to the right between open columns", () => {
    expect(sides(railed(["counsel", "chief", "board", "terminals"], []))).toEqual({ counsel: "left", chief: "left", board: "right", terminals: "right" });
    expect(sides(railed(["counsel", "chief", "board"], ["chief"]))).toEqual({ counsel: "left", chief: "left", board: "right" });
    expect(sides(railed(["chief", "board", "terminals"], ["board"]))).toEqual({ chief: "left", board: "right", terminals: "right" });
  });

  it("is always left for Counsel and always right for Terminals, as their columns draw it", () => {
    for (const resolved of SETS.flatMap(states)) {
      const all = sides(resolved);
      if ("counsel" in all) expect(all.counsel).toBe("left");
      if ("terminals" in all) expect(all.terminals).toBe("right");
    }
  });

  it("turns the Chief and the Board to the right edge they are at: the cases a fixed left arrow got wrong", () => {
    // The Board is last without Terminals: open beside the Chief, railed, and the only one open.
    expect(sides(railed(["chief", "board"], []))).toEqual({ chief: "left", board: "right" });
    expect(sides(railed(["chief", "board"], ["board"]))).toEqual({ chief: "left", board: "right" });
    expect(sides(railed(["chief", "board"], ["chief"]))).toEqual({ chief: "left", board: "right" });
    // The Chief with the Board railed at its right and Counsel open at its left.
    expect(sides(railed(["counsel", "chief", "board"], ["board"]))).toEqual({ counsel: "left", chief: "right", board: "right" });
    expect(sides(railed(["counsel", "chief", "board"], ["chief", "board"]))).toEqual({ counsel: "left", chief: "right", board: "right" });
    // The Board goes left once everything open is at its right.
    expect(sides(railed(["chief", "board", "terminals"], ["chief"]))).toEqual({ chief: "left", board: "left", terminals: "right" });
  });

  it("follows a narrow window's own rails as it does the person's", () => {
    const narrow = (present: WorkspaceColumn[], room: number, focused: WorkspaceColumn) => {
      const resolved = resolveColumns(present, open, {}, room, focused);
      return [resolved.filter((col) => col.autoRailed).map((col) => col.id), sides(resolved)];
    };
    expect(narrow(["counsel", "chief", "board"], 700, "board")).toEqual([["counsel"], { counsel: "left", chief: "left", board: "right" }]);
    expect(narrow(["counsel", "chief", "board"], 700, "counsel")).toEqual([["chief"], { counsel: "left", chief: "left", board: "right" }]);
    expect(narrow(["counsel", "chief", "board"], 420, "chief")).toEqual([["counsel", "board"], { counsel: "left", chief: "left", board: "right" }]);
    expect(narrow(["counsel", "chief", "board", "terminals"], 1040, "terminals")).toEqual([["counsel"], { counsel: "left", chief: "left", board: "right", terminals: "right" }]);
    // The Chief railed for the Terminals in focus: the Board, with all that is open at its right, goes left.
    expect(narrow(["chief", "board", "terminals"], 700, "terminals")).toEqual([["chief"], { chief: "left", board: "left", terminals: "right" }]);
  });
});

describe("where a folded Board floats while it is peeked at (T-1071)", () => {
  const SETS = [false, true].flatMap((hasCounsel) => [false, true].map((hasShownTerminals) => presentColumns({ hasCounsel, hasShownTerminals })));
  const folded = (...ids: WorkspaceColumn[]): Folds => ({ ...open, ...Object.fromEntries(ids.map((id) => [id, true])) });
  /** The room on each side of a column's rail: the columns there, and the splitters between. */
  const rooms = (resolved: readonly ResolvedColumn[], id: WorkspaceColumn) => {
    const at = resolved.findIndex((col) => col.id === id);
    const of = (cols: readonly ResolvedColumn[]) => cols.reduce((sum, col) => sum + col.widthPx + DIVIDER, 0);
    return { left: of(resolved.slice(0, at)), right: of(resolved.slice(at + 1)) };
  };

  it("floats over the open columns beside it, on the side its folded arrow points to, as wide as the kanban needs", () => {
    // At the right edge, the Chief open to its left: over the Chief.
    expect(peekPlacement(resolveColumns(["chief", "board"], folded("board"), {}, 1216), "board")).toEqual({ side: "left", width: PEEK_WIDTH });
    // Everything to its left folded: over Terminals.
    expect(peekPlacement(resolveColumns(["chief", "board", "terminals"], folded("chief", "board"), {}, 1216), "board")).toEqual({ side: "right", width: PEEK_WIDTH });
    expect(peekPlacement(resolveColumns(["counsel", "chief", "board", "terminals"], folded("counsel", "chief", "board"), {}, 1600), "board").side).toBe("right");
    expect(peekPlacement(resolveColumns(["counsel", "chief", "board", "terminals"], folded("board", "terminals"), {}, 1600), "board").side).toBe("left");
  });

  it("stays short of the far edge of what it floats over, where that is narrower than the kanban", () => {
    const resolved = resolveColumns(["chief", "board", "terminals"], folded("board"), {}, 1216);
    const chief = resolved[0]?.widthPx ?? 0;
    expect(chief).toBeLessThan(PEEK_WIDTH);
    expect(peekPlacement(resolved, "board")).toEqual({ side: "left", width: chief + DIVIDER - PEEK_GUTTER });
  });

  it("floats over the other side between two open columns when only that one has the room", () => {
    // A narrow Chief and wide Terminals: the arrow points left, and the room is to the right.
    const narrowChief = resolveColumns(["chief", "board", "terminals"], folded("board"), { chief: 0.2, terminals: 0.8 }, 1600);
    expect(foldsTo(narrowChief, "board")).toBe("right");
    const { left, right } = rooms(narrowChief, "board");
    expect(left).toBeLessThan(right);
    expect(peekPlacement(narrowChief, "board")).toEqual({ side: "right", width: PEEK_WIDTH });
    // Room enough on the side the arrow points to: it floats there, though the other side is wider.
    const wide = resolveColumns(["chief", "board", "terminals"], folded("board"), { chief: 0.45, terminals: 0.55 }, 2400);
    expect(rooms(wide, "board").left).toBeLessThan(rooms(wide, "board").right);
    expect(peekPlacement(wide, "board")).toEqual({ side: "left", width: PEEK_WIDTH });
  });

  it("stays inside the workspace and is never narrower than the Board may be, however the columns stand", () => {
    let seen = 0;
    for (const present of SETS) {
      for (const roomWidth of [960, 1216, 1700, 2400]) {
        for (let bits = 0; bits < 2 ** present.length; bits += 1) {
          const folds = folded(...present.filter((_, at) => bits & (1 << at)));
          for (const focused of present) {
            const resolved = resolveColumns(present, folds, {}, roomWidth, focused);
            if (!resolved.find((col) => col.id === "board")?.collapsed) continue;
            seen += 1;
            const { side, width } = peekPlacement(resolved, "board");
            expect(width, `${JSON.stringify(resolved.map((col) => [col.id, col.widthPx]))}`).toBeGreaterThanOrEqual(BOARD_LEAST);
            expect(width).toBeLessThanOrEqual(PEEK_WIDTH);
            expect(width + PEEK_GUTTER).toBeLessThanOrEqual(rooms(resolved, "board")[side]);
          }
        }
      }
    }
    expect(seen).toBeGreaterThan(0);
  });
});
