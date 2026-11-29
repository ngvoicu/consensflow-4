import { describe, expect, it } from "vitest";
import { NOTHING_SHOWN, type ShownEvent, shownWork, workToAccept } from "./shownWork";

const after = (...events: ShownEvent[]) => events.reduce(shownWork, NOTHING_SHOWN);
const shown = (work: string): ShownEvent => ({ kind: "shown", work });
const looked: ShownEvent = { kind: "looked" };
const hidden: ShownEvent = { kind: "hidden" };

describe("the work on the screen", () => {
  it("is none until changes are drawn, and nothing is accepted meanwhile", () => {
    expect(workToAccept(NOTHING_SHOWN)).toBeNull();
    expect(workToAccept(after(hidden))).toBeNull();
    expect(workToAccept(after(looked))).toBeNull();
  });

  it("is the work that was opened, however often the same work is read again", () => {
    expect(workToAccept(after(shown("a")))).toBe("a");
    expect(workToAccept(after(shown("a"), shown("a"), shown("a")))).toBe("a");
  });

  it("is not accepted when it took the place of other work, until the person has looked", () => {
    const moved = after(shown("a"), shown("b"));
    expect(moved).toEqual({ work: "b", moved: true });
    expect(workToAccept(moved)).toBeNull();
    // Read again unchanged, it is still not looked at.
    expect(workToAccept(shownWork(moved, shown("b")))).toBeNull();
    expect(workToAccept(shownWork(moved, looked))).toBe("b");
    // It moves again after the look: the look was at the work before.
    expect(workToAccept(after(shown("a"), shown("b"), looked, shown("c")))).toBeNull();
    // Back to the work that was looked at first is a change under the person's eyes too.
    expect(workToAccept(after(shown("a"), shown("b"), shown("a")))).toBeNull();
  });

  it("is none while the changes are off the screen, and folding them shut is no way past looking", () => {
    expect(workToAccept(after(shown("a"), hidden))).toBeNull();
    // Shut and opened again on the same work: it is what was opened.
    expect(workToAccept(after(shown("a"), hidden, shown("a")))).toBe("a");
    // Shut while it had moved, and opened again: still to be looked at.
    expect(workToAccept(after(shown("a"), shown("b"), hidden, shown("b")))).toBeNull();
    // Shut, changed meanwhile, opened again: what the person opens is what they see.
    expect(workToAccept(after(shown("a"), hidden, shown("b")))).toBe("b");
  });
});
