import { describe, expect, it } from "vitest";
import { mostSeen, nextOf, restFor, restsOf, seen, settleTo, viewOf } from "./dockRests";

// A row 600 wide with 8 of padding: the Chief's card is the whole row (584), each other
// card two-thirds of it (389), 8 between them.
const PADDING = 8;
const ROOM = 600;
const CHIEF = { left: 8, right: 592 };
const FIRST = { left: 600, right: 989 };
const SECOND = { left: 997, right: 1386 };
const WIDTH = 1394;
const END = WIDTH - ROOM;
const RESTS = restsOf([CHIEF.left, FIRST.left, SECOND.left], PADDING, END);

describe("where the row of terminals rests", () => {
  it("rests with a card's start at the row's padding, or at the row's end", () => {
    expect(RESTS).toEqual([0, 592, 794]);
  });

  it("has one resting place for a card alone", () => {
    expect(restsOf([8], PADDING, 0)).toEqual([0]);
  });

  it("goes to the nearest place from which a card is whole in view", () => {
    // From the Chief, the first card is whole at its own start.
    expect(restFor(FIRST, RESTS, 0, ROOM, PADDING, END)).toBe(592);
    // From the row's end the first card is cut off on the left (it starts at 600, the row
    // shows from 794): the row goes to the card's own start.
    expect(restFor(FIRST, RESTS, 794, ROOM, PADDING, END)).toBe(592);
    expect(restFor(SECOND, RESTS, 0, ROOM, PADDING, END)).toBe(794);
    expect(restFor(CHIEF, RESTS, 794, ROOM, PADDING, END)).toBe(0);
  });

  it("goes to the start of a card wider than the row", () => {
    expect(restFor({ left: 600, right: 1400 }, [0, 592], 0, ROOM, PADDING, 800)).toBe(592);
  });
});

describe("where a swipe leaves the row", () => {
  it("goes back for a slip of the hand", () => {
    expect(settleTo({ from: 0, went: 20 }, 20, RESTS)).toBe(0);
    expect(settleTo({ from: 592, went: -23 }, 569, RESTS)).toBe(592);
  });

  it("comes to rest at the next card on the way, a whole card at a time", () => {
    expect(settleTo({ from: 0, went: 60 }, 60, RESTS)).toBe(592);
    expect(settleTo({ from: 592, went: 30 }, 622, RESTS)).toBe(794);
    expect(settleTo({ from: 794, went: -40 }, 754, RESTS)).toBe(592);
    expect(settleTo({ from: 592, went: -300 }, 292, RESTS)).toBe(0);
  });

  it("stays at an end it was pushed past", () => {
    expect(settleTo({ from: 794, went: 80 }, 794, RESTS)).toBe(794);
    expect(settleTo({ from: 0, went: -80 }, 0, RESTS)).toBe(0);
  });
});

describe("how much of a card is in view", () => {
  it("is all of it, part of it or none", () => {
    expect(seen({ left: 8, width: 584 }, { left: 0, right: 600 })).toEqual([0, 1]);
    expect(viewOf(0, 1)).toBe("whole");
    const [from, to] = seen({ left: 300, width: 400 }, { left: 0, right: 600 });
    expect([from, to]).toEqual([0, 0.75]);
    expect(viewOf(from, to)).toBe("part");
    expect(viewOf(...seen({ left: 700, width: 400 }, { left: 0, right: 600 }))).toBe("none");
    expect(seen({ left: 0, width: 0 }, { left: 0, right: 600 })).toEqual([0, 0]);
  });

  it("names the card most in view, and the first when none is", () => {
    expect(
      mostSeen([
        [0.9, 1],
        [0, 0.8],
        [0, 0],
      ]),
    ).toBe(1);
    expect(mostSeen([])).toBe(0);
  });
});

describe("going from window to window with the keyboard", () => {
  it("goes to the next and the one before, round past either end", () => {
    expect(nextOf(0, 3, false)).toBe(1);
    expect(nextOf(2, 3, false)).toBe(0);
    expect(nextOf(0, 3, true)).toBe(2);
    expect(nextOf(1, 3, true)).toBe(0);
  });
});
