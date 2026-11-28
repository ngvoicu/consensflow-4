import { describe, expect, it } from "vitest";
import type { SeatView } from "../bindings/SeatView";
import { acceptedAs, COLUMNS, seatNow } from "./words";

const seat = (over: Partial<SeatView>): SeatView => ({
  name: "w1",
  role: "worker",
  harness: "codex",
  model: null,
  args: [],
  paneId: "p1",
  running: true,
  status: null,
  unread: 0,
  held: null,
  stopped: false,
  ...over,
});

describe("the window's words", () => {
  it("has a column for every state a task can be in, in the board's order", () => {
    expect(COLUMNS.map((column) => column.state)).toEqual(["backlog", "queued", "working", "waiting", "done", "finished"]);
  });

  it("says what a seat is doing from what its harness reports, and nothing it does not", () => {
    expect(seatNow(seat({ running: false })).text).toBe("not running");
    expect(seatNow(seat({ running: false, stopped: true })).text).toBe("stopped by you");
    expect(seatNow(seat({})).text).toBe("reports nothing");
    expect(seatNow(seat({ status: { state: "working", msg: "Reading board inbox" } })).text).toBe("working: Reading board inbox");
    expect(seatNow(seat({ status: { state: "blocked", kind: "permission", msg: "approve Bash: ls" } }))).toEqual({
      text: "waits for you: approve Bash: ls",
      tone: "warn",
    });
    expect(seatNow(seat({ status: { state: "done" } })).text).toBe("turn ended");
  });

  it("says what accepting came to, the copy that was kept and why included", () => {
    expect(
      acceptedAs("T-1", { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false }, { reason: "removed" }),
    ).toEqual(["T-1 is merged into the project (0123456789).", "Its copy is removed."]);
    expect(
      acceptedAs(
        "T-1",
        { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: true },
        { reason: "kept", explanation: "a program is still working in it (process 7)", blocking_paths: ["build/out"] },
      ),
    ).toEqual([
      "T-1 is merged into the project (0123456789).",
      "Its copy is kept: a program is still working in it (process 7).",
      "  build/out",
    ]);
    expect(acceptedAs("T-2", { status: "conflict", conflicting_paths: ["a.txt", "b.txt"], message: "" }, null)[0]).toBe(
      "T-2 was not merged: it conflicts with the project in a.txt, b.txt.",
    );
    expect(acceptedAs("T-3", { status: "headMoved", expected: "a", actual: "b" }, null)).toHaveLength(2);
  });
});
