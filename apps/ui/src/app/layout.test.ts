import { describe, expect, it } from "vitest";
import { boardWithin, keptShare, shareFor, toggled } from "./layout";

const shown = { projects: false, board: false, dock: false };

describe("folding a panel away", () => {
  it("folds the projects alone", () => {
    expect(toggled(shown, "projects")).toEqual({ projects: true, board: false, dock: false });
  });

  it("brings the terminals back when the board is folded, and the board when the terminals are", () => {
    expect(toggled({ ...shown, dock: true }, "board")).toEqual({ projects: false, board: true, dock: false });
    expect(toggled({ ...shown, board: true }, "dock")).toEqual({ projects: false, board: false, dock: true });
  });

  it("shows a folded panel again and leaves the others as they are", () => {
    expect(toggled({ projects: true, board: true, dock: false }, "board")).toEqual({ projects: true, board: false, dock: false });
  });
});

describe("the divider between the board and the terminals", () => {
  it("keeps the board its least width and leaves the terminals theirs", () => {
    expect(boardWithin(100, 1200)).toBe(280);
    expect(boardWithin(600, 1200)).toBe(600);
    expect(boardWithin(5000, 1200)).toBe(1200 - 300 - 18);
  });

  it("never asks for less than the board's least, in a room too narrow for both", () => {
    expect(boardWithin(400, 500)).toBe(280);
  });

  it("gives the terminals half of the window when the board has the other half less the projects", () => {
    // A window 1418 wide, projects 224: the room beside them is 1194. A board of 485 leaves
    // the terminals 691 of the 1400 that are not the divider.
    expect(shareFor(485, 1194, 1418)).toBeCloseTo(691 / 1400, 6);
  });

  it("holds the share between nothing and everything", () => {
    expect(shareFor(2000, 1000, 1200)).toBe(0);
    expect(shareFor(-5000, 1000, 1200)).toBe(1);
  });

  it("takes what this browser kept only when it is a share", () => {
    expect(keptShare("0.4")).toBe(0.4);
    expect(keptShare(null)).toBeNull();
    expect(keptShare("")).toBeNull();
    expect(keptShare("1")).toBeNull();
    expect(keptShare("nonsense")).toBeNull();
  });
});
