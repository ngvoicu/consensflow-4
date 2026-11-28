import { describe, expect, it } from "vitest";
import type { SeatView } from "../bindings/SeatView";
import { acceptedAs, COLUMNS, copyGoneAs, notRunningWords, seatNow, stoppedOrStartedBut } from "./words";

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

describe("what the window says of a copy and of a seat it was asked to change", () => {
  it("says a copy is removed only when it was, and names a branch that is left", () => {
    expect(copyGoneAs("T-1", { reason: "removed", branch_left: null })).toEqual(["T-1's copy is removed."]);
    expect(copyGoneAs("T-1", { reason: "removed", branch_left: "cf4/T-1 holds commits" })).toEqual([
      "T-1's copy is removed.",
      "Its branch is left: cf4/T-1 holds commits.",
    ]);
    const gone = copyGoneAs("T-1", { reason: "notThere", branch_deleted: "cf4/T-1", branch_left: null }).join(" ");
    expect(gone).toContain("no longer there");
    expect(gone).not.toContain("is removed");
    // What was done is said: the branch that was still there is deleted.
    expect(gone.toLowerCase()).not.toContain("nothing was removed");
    expect(gone).toContain("Its branch cf4/T-1, which holds nothing the project lacks, is deleted.");
  });

  it("says after an accept what became of the copy, each of the three ways", () => {
    const merged = { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false } as const;
    expect(acceptedAs("T-1", merged, { reason: "removed", branch_left: "cf4/T-1 holds commits" })).toEqual([
      "T-1 is merged into the project (0123456789).",
      "Its copy is removed.",
      "Its branch is left: cf4/T-1 holds commits.",
    ]);
    expect(acceptedAs("T-1", merged, { reason: "notThere", branch_deleted: null, branch_left: null })[1]).toBe(
      "Its copy was no longer there.",
    );
  });

  it("says under a terminal that is not running what it waits for, and not that something will come when nothing will", () => {
    const off = (over: Partial<SeatView>) => notRunningWords(seat({ running: false, paneId: null, ...over }));
    expect(off({})).toEqual(["Its terminal is not running.", "It is started when there is something for it to read."]);
    expect(off({ stopped: true })).toEqual(["You stopped it.", "It is not started for a message until you start it."]);
    // The board's own reason comes first: nothing waits to be read, so nothing would start it.
    const gone = "its terminal is gone while T-1 is under way; start it again with: cf4 seat start w1";
    expect(off({ held: gone })).toEqual(["Its terminal is not running.", gone]);
    expect(off({ held: "no such folder" })).toEqual(["Its terminal is not running.", "no such folder"]);
  });

  it("says when a start failed, and when a stop could not end everything", () => {
    const shown = seat({ running: false });
    expect(stoppedOrStartedBut({ reply: "seatStarted", seat: shown, failed: "no such folder" })).toBe(
      "it could not be started: no such folder",
    );
    expect(stoppedOrStartedBut({ reply: "seatStarted", seat: seat({}), failed: null })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "seatStopped", seat: shown, all_ended: true })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "seatStopped", seat: shown, all_ended: false })).toBe(
      "it is stopped, but not everything its terminal started is seen to be gone",
    );
  });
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
      acceptedAs("T-1", { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false }, { reason: "removed", branch_left: null }),
    ).toEqual(["T-1 is merged into the project (0123456789).", "Its copy is removed."]);
    expect(
      acceptedAs(
        "T-1",
        { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: true },
        { reason: "kept", explanation: "a program is still working in it (process 7)", blocking_paths: ["build/out"], anyway_removes: true },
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
