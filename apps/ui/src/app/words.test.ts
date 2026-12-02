import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { acceptedAs, COLUMNS, notRunningWords, runsNow, memberLine, memberNow, stoppedOrStartedBut, unsaid, stateWords } from "./words";

const member = (over: Partial<MemberView>): MemberView => ({
  name: "w1",
  role: "worker",
  harness: "codex",
  model: null, effort: null, modelName: null,
  args: [],
  paneId: "p1",
  running: true,
  status: null,
  unread: 0,
  held: null,
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, roles: [], backupOf: null, terminals: [],
  tier: "standard",
  ...over,
});

describe("what the window says of an accept and of a member it was asked to change", () => {
  it("says under a terminal that is not running what it waits for, and not that something will come when nothing will", () => {
    const off = (over: Partial<MemberView>) => notRunningWords(member({ running: false, paneId: null, ...over }));
    expect(off({})).toEqual(["Its terminal is not running.", "It is started when there is something for it to read."]);
    expect(off({ stopped: true })).toEqual(["You stopped it.", "It is not started for a message until you start it."]);
    // The board's own reason comes first: nothing waits to be read, so nothing would start it.
    const gone = "its terminal is gone while T-1 is under way; start it again with: cf4 team start w1";
    expect(off({ held: gone })).toEqual(["Its terminal is not running.", gone]);
    expect(off({ held: "no such folder" })).toEqual(["Its terminal is not running.", "no such folder"]);
    // A worker with no task has nowhere to work: that is said, not that a message would start it.
    expect(notRunningWords(member({ running: false, paneId: null }), false)).toEqual(["It holds no task.", "Its terminal is started when it is given one."]);
    expect(notRunningWords(member({ running: false, paneId: null, role: "chief" }), false)[0]).toBe("Its terminal is not running.");
  });

  it("says when a start failed, and when a stop could not end everything", () => {
    const shown = member({ running: false });
    expect(stoppedOrStartedBut({ reply: "memberStarted", member: shown, failed: "no such folder" })).toBe(
      "it could not be started: no such folder",
    );
    expect(stoppedOrStartedBut({ reply: "memberStarted", member: member({}), failed: null })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "memberStopped", member: shown, all_ended: true })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "memberStopped", member: shown, all_ended: false })).toBe(
      "it is stopped, but not everything its terminal started is seen to be gone",
    );
  });
});

describe("what is said once", () => {
  it("leaves out a failed start's reason where the member's own line says it already", () => {
    const why = "its copy's folder, /copies/T-3, is not a folder";
    expect(unsaid(`it could not be started: ${why}`, member({ running: false, held: why }))).toBeNull();
    // Until the board says it of the member, or when it says something else, it is said.
    expect(unsaid(`it could not be started: ${why}`, member({ running: false }))).toBe(`it could not be started: ${why}`);
    expect(unsaid("it is stopped, but not everything its terminal started is seen to be gone", member({ running: false, held: why }))).not.toBeNull();
    expect(unsaid(null, member({ held: why }))).toBeNull();
  });
});

describe("the window's words", () => {
  it("has a column for every state a task can be in, in the board's order", () => {
    expect(COLUMNS.map((column) => column.state)).toEqual(["backlog", "queued", "working", "waiting", "done", "finished"]);
  });

  it("says what a member is doing from what its harness reports, and nothing it does not", () => {
    expect(memberNow(member({})).text).toBe("Reports nothing");
    expect(memberNow(member({ status: { state: "working", msg: "Reading board inbox" } })).text).toBe("Working: Reading board inbox");
    expect(memberNow(member({ status: { state: "working" } })).text).toBe("Working");
    expect(memberNow(member({ status: { state: "blocked", kind: "permission", msg: "approve Bash: ls" } }))).toEqual({
      text: "Waiting for you: approve Bash: ls",
      lamp: "waiting",
    });
    expect(memberNow(member({ status: { state: "error", msg: "rate limit" } }))).toEqual({ text: "Error: rate limit", lamp: "out" });
    expect(memberNow(member({ status: { state: "done" } }))).toEqual({ text: "Turn ended", lamp: "idle" });
    expect(memberNow(member({ status: { state: "idle" } }))).toEqual({ text: "Idle", lamp: "idle" });
  });

  it("says of a member with no terminal whether it was stopped, is free, or lost its terminal", () => {
    const off = { running: false, paneId: null };
    expect(memberNow(member({ ...off, stopped: true }))).toEqual({ text: "Stopped by you", lamp: "closed" });
    // A worker that holds no task has no terminal, and wants none.
    expect(memberNow(member(off), false)).toEqual({ text: "Ready for a task", lamp: "closed" });
    expect(memberNow(member({ ...off, stopped: true }), false).text).toBe("Stopped by you");
    // With a task in hand, or the Chief: its terminal is what is missing.
    expect(memberNow(member(off), true)).toEqual({ text: "Terminal closed", lamp: "closed" });
    expect(memberNow(member({ ...off, role: "chief" }), false).text).toBe("Terminal closed");
  });

  it("lights a lamp for each thing a member can be doing", () => {
    expect(memberNow(member({})).lamp).toBe("unknown");
    expect(memberNow(member({ status: { state: "working" } })).lamp).toBe("working");
  });

  it("names a harness as its maker does, and one it does not know as it is given", () => {
    expect(memberLine(member({ harness: "claude", model: "opus" }))).toBe("Claude Code · opus");
    expect(memberLine(member({ harness: "codex", model: null }))).toBe("Codex");
    expect(memberLine(member({ harness: "muse", model: "m" }))).toBe("Muse Code · m");
    expect(memberLine(member({ harness: "agy", model: null }))).toBe("agy");
    expect(memberLine(member({ harness: "newone", model: null }))).toBe("newone");
    // Its model as its list names it, and its effort.
    expect(memberLine(member({ harness: "pi", model: "openai/gpt-5.6-luna", modelName: "openai/gpt-5.6-luna", effort: "low" }))).toBe("Pi · openai/gpt-5.6-luna · low");
    expect(memberLine(member({ harness: "devin", model: "swe-2-1-low", modelName: "swe-2-1", effort: "low" }))).toBe("Devin · swe-2-1 · low");
  });

  it("says of a member changed while its terminal runs what that terminal runs, and what comes next", () => {
    // What it reports is the running terminal's: beside the new harness alone it would say
    // that one is idle before it has run.
    const changed = member({ harness: "pi", model: "big", startedOn: "codex (small)", status: { state: "idle" } });
    expect(memberLine(changed)).toBe("Pi · big, from its next start");
    expect(runsNow(changed)).toBe("Its terminal runs Codex · small");
    expect(runsNow(member({ harness: "pi", startedOn: "claude" }))).toBe("Its terminal runs Claude Code");
    // A member that runs what it is set to says nothing of it.
    expect(runsNow(member({}))).toBeNull();
    // A Chief or a lead changed within its harness: its terminal is started again once at rest.
    const atRest = member({ harness: "pi", model: "big", effort: "high", startedOn: "pi (small · low)", restartsAtRest: true });
    expect(memberLine(atRest)).toBe("Pi · big · high, as soon as its terminal is at rest");
    expect(runsNow(atRest)).toBe("Its terminal runs Pi · small · low");
    expect(memberLine(member({ harness: "pi", model: "big" }))).toBe("Pi · big");
  });

  it("says of an accept that the task is finished and that nothing in the project's folder was changed", () => {
    expect(acceptedAs("T-1")).toEqual(["T-1 is accepted: it is finished.", "Nothing in the project's folder was changed by accepting it."]);
  });
});

describe("a task given by role and tier", () => {
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-2", title: "Review B", brief: "", state: "lined", assignee: null, result: null, changedAtMs: 0, checked: null, routed: null, ...over });

  it("waits, while its slot's member is busy, in the slot's line, and says whose: the one member of the slot", () => {
    expect(stateWords(task({ routed: { role: "reviewer", tier: "complex", asked: "critical" } }))).toBe("In line for the complex reviewer");
    expect(stateWords(task({ assignee: "w1" }), member({ name: "w1" }))).toBe("In line for @w1");
    expect(stateWords(task({}))).toBe("In line");
  });
});

describe("the roles and tiers a task may be given by", () => {
  it("are those the team has, of members that take tasks, by role and the most critical first", async () => {
    const { routesOf } = await import("./Dialogs");
    const board = {
      project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
      members: [
        member({ name: "lead1", role: "lead", tier: null }),
        member({ name: "r1", role: "reviewer", tier: "complex" }),
        member({ name: "w2", role: "worker", tier: "light" }),
        member({ name: "w1", role: "worker", tier: "standard" }),
        member({ name: "w3", role: "worker", tier: "standard" }),
      ],
      tasks: [],
      unreadForYou: 0,
      change: 1,
    };
    expect(routesOf(board)).toEqual([
      { role: "worker", tier: "standard" },
      { role: "worker", tier: "light" },
      { role: "reviewer", tier: "complex" },
    ]);
  });
});
