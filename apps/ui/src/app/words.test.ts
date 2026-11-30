import { describe, expect, it } from "vitest";
import type { SeatView } from "../bindings/SeatView";
import { acceptedAs, COLUMNS, copyGoneAs, notRunningWords, runsNow, seatLine, seatNow, stoppedOrStartedBut, unsaid } from "./words";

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
  stopped: false, startedOn: null, note: null,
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
    const merged = { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false, nothing_landed: false } as const;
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
    // A worker with no task has nowhere to work: that is said, not that a message would start it.
    expect(notRunningWords(seat({ running: false, paneId: null }), false)).toEqual(["It holds no task.", "Its terminal is started when it is given one."]);
    expect(notRunningWords(seat({ running: false, paneId: null, role: "chief" }), false)[0]).toBe("Its terminal is not running.");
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

describe("what is said once", () => {
  it("leaves out a failed start's reason where the seat's own line says it already", () => {
    const why = "its copy's folder, /copies/T-3, is not a folder";
    expect(unsaid(`it could not be started: ${why}`, seat({ running: false, held: why }))).toBeNull();
    // Until the board says it of the seat, or when it says something else, it is said.
    expect(unsaid(`it could not be started: ${why}`, seat({ running: false }))).toBe(`it could not be started: ${why}`);
    expect(unsaid("it is stopped, but not everything its terminal started is seen to be gone", seat({ running: false, held: why }))).not.toBeNull();
    expect(unsaid(null, seat({ held: why }))).toBeNull();
  });
});

describe("the window's words", () => {
  it("has a column for every state a task can be in, in the board's order", () => {
    expect(COLUMNS.map((column) => column.state)).toEqual(["backlog", "queued", "working", "waiting", "done", "finished"]);
  });

  it("says what a seat is doing from what its harness reports, and nothing it does not", () => {
    expect(seatNow(seat({})).text).toBe("Reports nothing");
    expect(seatNow(seat({ status: { state: "working", msg: "Reading board inbox" } })).text).toBe("Working: Reading board inbox");
    expect(seatNow(seat({ status: { state: "working" } })).text).toBe("Working");
    expect(seatNow(seat({ status: { state: "blocked", kind: "permission", msg: "approve Bash: ls" } }))).toEqual({
      text: "Waiting for you: approve Bash: ls",
      lamp: "waiting",
    });
    expect(seatNow(seat({ status: { state: "error", msg: "rate limit" } }))).toEqual({ text: "Error: rate limit", lamp: "out" });
    expect(seatNow(seat({ status: { state: "done" } }))).toEqual({ text: "Turn ended", lamp: "idle" });
    expect(seatNow(seat({ status: { state: "idle" } }))).toEqual({ text: "Idle", lamp: "idle" });
  });

  it("says of a seat with no terminal whether it was stopped, is free, or lost its terminal", () => {
    const off = { running: false, paneId: null };
    expect(seatNow(seat({ ...off, stopped: true }))).toEqual({ text: "Stopped by you", lamp: "closed" });
    // A worker that holds no task has no terminal, and wants none.
    expect(seatNow(seat(off), false)).toEqual({ text: "Ready for a task", lamp: "closed" });
    expect(seatNow(seat({ ...off, stopped: true }), false).text).toBe("Stopped by you");
    // With a task in hand, or the Chief: its terminal is what is missing.
    expect(seatNow(seat(off), true)).toEqual({ text: "Terminal closed", lamp: "closed" });
    expect(seatNow(seat({ ...off, role: "chief" }), false).text).toBe("Terminal closed");
  });

  it("lights a lamp for each thing a seat can be doing", () => {
    expect(seatNow(seat({})).lamp).toBe("unknown");
    expect(seatNow(seat({ status: { state: "working" } })).lamp).toBe("working");
  });

  it("names a harness as its maker does, and one it does not know as it is given", () => {
    expect(seatLine(seat({ harness: "claude", model: "opus" }))).toBe("Claude Code · opus");
    expect(seatLine(seat({ harness: "codex", model: null }))).toBe("Codex");
    expect(seatLine(seat({ harness: "muse", model: "m" }))).toBe("Muse Code · m");
    expect(seatLine(seat({ harness: "agy", model: null }))).toBe("agy");
    expect(seatLine(seat({ harness: "newone", model: null }))).toBe("newone");
  });

  it("says of a seat changed while its terminal runs what that terminal runs, and what comes next", () => {
    // What it reports is the running terminal's: beside the new harness alone it would say
    // that one is idle before it has run.
    const changed = seat({ harness: "pi", model: "big", startedOn: "codex (small)", status: { state: "idle" } });
    expect(seatLine(changed)).toBe("Pi · big, from its next start");
    expect(runsNow(changed)).toBe("Its terminal runs Codex · small");
    expect(runsNow(seat({ harness: "pi", startedOn: "claude" }))).toBe("Its terminal runs Claude Code");
    // A seat that runs what it is set to says nothing of it.
    expect(runsNow(seat({}))).toBeNull();
    expect(seatLine(seat({ harness: "pi", model: "big" }))).toBe("Pi · big");
  });

  it("says what accepting came to, the copy that was kept and why included", () => {
    expect(
      acceptedAs("T-1", { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false, nothing_landed: false }, { reason: "removed", branch_left: null }),
    ).toEqual(["T-1 is merged into the project (0123456789).", "Its copy is removed."]);
    // With nothing to land, no merge was made, and none is said.
    expect(
      acceptedAs("T-1", { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: false, nothing_landed: true }, { reason: "removed", branch_left: null }),
    ).toEqual([
      "T-1 is accepted. Its work changes nothing in the project, so no commit was made in the project (it is at 0123456789).",
      "Its copy is removed.",
    ]);
    expect(
      acceptedAs(
        "T-1",
        { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: true, nothing_landed: false },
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
