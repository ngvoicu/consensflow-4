import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { acceptedAs, COLUMNS, cooldownWords, notRunningWords, runsNow, memberLine, memberNow, stoppedOrStartedBut, unsaid, stateWords } from "./words";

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
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, backupOf: null, terminals: [],
  tier: "standard",
  ...over,
});

describe("what the window says of an accept and of a member it was asked to change", () => {
  it("says under a terminal that is not running what it waits for, across every off state and role", () => {
    const off = (over: Partial<MemberView>, paused = false) => notRunningWords(member({ running: false, paneId: null, ...over }), paused);
    expect(off({ off: "ended" })).toEqual(["Terminal closed.", "Starts automatically when a message arrives."]);
    expect(off({ stopped: true, off: "stopped" })).toEqual(["Stopped.", "Start it to resume delivery."]);
    const gone = "its terminal is gone while T-1 is under way; start it again with: cf4 team start w1";
    expect(off({ off: "ended", held: gone })).toEqual(["Terminal closed.", gone]);
    expect(off({ off: "ended", held: "no such folder" })).toEqual(["Terminal closed.", "no such folder"]);
    expect(off({ off: "ready" })).toEqual(["No active task.", "Starts automatically when assigned a task."]);
    expect(off({ role: "lead", off: "ready" })).toEqual(["Ready on demand.", "Starts automatically on its first feature or message."]);
    expect(off({ role: "lead", backupOf: "lead1", off: "ready" })[0]).toBe("Ready on demand.");
    expect(off({ role: "chief", off: "ready" })[0]).toBe("Terminal closed.");
    expect(off({ role: "counsel", off: "ready" })[0]).toBe("Terminal closed.");
    expect(off({ role: "counsel", off: "paused" }, true)[0]).toBe("Project paused.");
    expect(off({ role: "lead", off: "ready" }, true)[0]).toBe("Ready on demand.");
    expect(off({ stopped: true, off: "stopped" }, true)[0]).toBe("Stopped.");
  });

  it("says when a start failed, and when a stop could not end everything", () => {
    const shown = member({ running: false });
    expect(stoppedOrStartedBut({ reply: "memberStarted", member: shown, failed: "no such folder" })).toBe(
      "failed to start: no such folder",
    );
    expect(stoppedOrStartedBut({ reply: "memberStarted", member: member({}), failed: null })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "memberStopped", member: shown, all_ended: true })).toBeNull();
    expect(stoppedOrStartedBut({ reply: "memberStopped", member: shown, all_ended: false })).toBe(
      "stopped, but some child processes could not be confirmed closed",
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
    expect(memberNow(member({})).text).toBe("No status");
    expect(memberNow(member({ status: { state: "working", msg: "Reading board inbox" } })).text).toBe("Working: Reading board inbox");
    expect(memberNow(member({ status: { state: "working" } })).text).toBe("Working");
    expect(memberNow(member({ status: { state: "blocked", kind: "permission", msg: "approve Bash: ls" } }))).toEqual({
      text: "Waiting for you: approve Bash: ls",
      lamp: "waiting",
    });
    expect(memberNow(member({ status: { state: "error", msg: "rate limit" } }))).toEqual({ text: "Error: rate limit", lamp: "out" });
    expect(memberNow(member({ status: { state: "done" } }))).toEqual({ text: "Idle", lamp: "idle" });
    expect(memberNow(member({ status: { state: "idle" } }))).toEqual({ text: "Idle", lamp: "idle" });
  });

  it("maps every non-running host off state to its exact lamp state", () => {
    const off = { running: false, paneId: null };
    expect(memberNow(member({ ...off, stopped: true, off: "stopped" }))).toEqual({ text: "Stopped", lamp: "stopped" });
    expect(memberNow(member({ ...off, off: "paused" }))).toEqual({ text: "Paused", lamp: "paused" });
    expect(memberNow(member({ ...off, off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
    expect(memberNow(member({ ...off, role: "lead", off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, role: "chief", off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
  });

  it("says why a member rests and how long is left, as cf4 does, and nothing once the rest is over", () => {
    const NOW = 1_000_000_000;
    const [MIN, HOUR, DAY] = [60_000, 3_600_000, 86_400_000];
    const left = (ms: number, reason = "quota reached") => cooldownWords(member({ cooldownReason: reason, cooldownUntilMs: NOW + ms }), NOW);
    expect(left(1)).toBe("quota reached, <1m left");
    expect(left(MIN - 1)).toBe("quota reached, <1m left");
    expect(left(MIN)).toBe("quota reached, ~1m left");
    expect(left(14 * MIN + 59_999)).toBe("quota reached, ~14m left");
    expect(left(HOUR)).toBe("quota reached, ~1h left");
    expect(left(2 * HOUR + 5 * MIN)).toBe("quota reached, ~2h 5m left");
    expect(left(DAY + 59 * MIN)).toBe("quota reached, ~1d left");
    expect(left(DAY + 22 * HOUR + 59 * MIN)).toBe("quota reached, ~1d 22h left");
    // The board's next try stands in for the provider's own, later reset.
    expect(left(14 * MIN, "quota reached; resets in about 70 h 5 min")).toBe("quota reached, ~14m left");
    // No end said: the reason as the host gave it. Over, or no cooldown: nothing.
    expect(cooldownWords(member({ cooldownReason: "quota reached; resets in about 1 h 5 min" }), NOW)).toBe("quota reached; resets in about 1 h 5 min");
    expect(left(0)).toBeNull();
    expect(left(-MIN)).toBeNull();
    expect(cooldownWords(member({ cooldownUntilMs: NOW + MIN }), NOW)).toBeNull();
  });

  it("does not call a resting member ready, and leaves every other state as it is", () => {
    const NOW = 1_000_000_000;
    const resting = { running: false, paneId: null, cooldownReason: "quota reached", cooldownUntilMs: NOW + 60_000 };
    expect(memberNow(member({ ...resting, off: "ready" }), NOW)).toEqual({ text: "Cooling down", lamp: "cooldown" });
    expect(memberNow(member({ ...resting, off: "ready" }), NOW + 60_000)).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...resting, off: "paused" }), NOW)).toEqual({ text: "Paused", lamp: "paused" });
    expect(memberNow(member({ ...resting, stopped: true, off: "stopped" }), NOW)).toEqual({ text: "Stopped", lamp: "stopped" });
    expect(memberNow(member({ ...resting, running: true, status: { state: "error", msg: "rate limit" } }), NOW)).toEqual({ text: "Error: rate limit", lamp: "out" });
  });

  it("lights a lamp for each thing a member can be doing", () => {
    expect(memberNow(member({})).lamp).toBe("unknown");
    expect(memberNow(member({ status: { state: "working" } })).lamp).toBe("working");
  });

  it("names a harness as its maker does, and one it does not know as it is given", () => {
    expect(memberLine(member({ harness: "claude", model: "opus" }))).toBe("Claude Code · opus");
    expect(memberLine(member({ harness: "codex", model: null }))).toBe("Codex");
    expect(memberLine(member({ harness: "muse", model: "m" }))).toBe("Muse Code · m");
    expect(memberLine(member({ harness: "agy", model: null }))).toBe("Antigravity");
    expect(memberLine(member({ harness: "newone", model: null }))).toBe("newone");
    // Its model as its list names it, and its effort.
    expect(memberLine(member({ harness: "pi", model: "openai/gpt-5.6-luna", modelName: "openai/gpt-5.6-luna", effort: "low" }))).toBe("Pi · openai/gpt-5.6-luna · low");
    expect(memberLine(member({ harness: "devin", model: "swe-2-1-low", modelName: "swe-2-1", effort: "low" }))).toBe("Devin · swe-2-1 · low");
  });

  it("says of a member changed while its terminal runs what that terminal runs, and what comes next", () => {
    // What it reports is the running terminal's: beside the new harness alone it would say
    // that one is idle before it has run.
    const changed = member({ harness: "pi", model: "big", startedOn: "codex (small)", status: { state: "idle" } });
    expect(memberLine(changed)).toBe("Pi · big (from next start)");
    expect(runsNow(changed)).toBe("Running Codex · small");
    expect(runsNow(member({ harness: "pi", startedOn: "claude" }))).toBe("Running Claude Code");
    // A member that runs what it is set to says nothing of it.
    expect(runsNow(member({}))).toBeNull();
    // A Chief or a lead changed within its harness: its terminal is started again once at rest.
    const atRest = member({ harness: "pi", model: "big", effort: "high", startedOn: "pi (small · low)", restartsAtRest: true });
    expect(memberLine(atRest)).toBe("Pi · big · high (restarts after turn)");
    expect(runsNow(atRest)).toBe("Running Pi · small · low");
    expect(memberLine(member({ harness: "pi", model: "big" }))).toBe("Pi · big");
  });

  it("says of an accept that the task is finished and that nothing in the project's folder was changed", () => {
    expect(acceptedAs("T-1")).toEqual([
      "T-1 accepted.",
      "Project files were already updated and were not changed by accepting.",
    ]);
  });
});

describe("a task given by role and tier", () => {
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-2", title: "Review B", brief: "", state: "lined", assignee: null, result: null, changedAtMs: 0, checked: null, routed: null, ...over });

  it("waits, while its slot's member is busy, in the slot's line, and says whose: the one member of the slot", () => {
    expect(stateWords(task({ routed: { role: "reviewer", tier: "complex", asked: "critical" } }))).toBe("Queued for complex reviewer");
    expect(stateWords(task({ routed: { role: "lead", tier: null, asked: null } }))).toBe("Queued for lead");
    expect(stateWords(task({ assignee: "w1" }), member({ name: "w1" }))).toBe("Queued for @w1");
    expect(stateWords(task({}))).toBe("Queued");
  });

  it("keeps the previous task alongside the assignee or route unless already shown as a need", () => {
    const assigned = task({ assignee: "w1", continueFrom: "T-1" });
    expect(stateWords(assigned, member({}))).toBe("Queued for @w1 (after T-1)");
    expect(stateWords(assigned, undefined, ["T-1"])).toBe("Queued for @w1");
    expect(stateWords(task({ routed: { role: "reviewer", tier: "critical", asked: null }, continueFrom: "T-1" }))).toBe("Queued for critical reviewer (after T-1)");
    expect(stateWords(task({ continueFrom: "T-1" }))).toBe("Queued (after T-1)");
  });
});

describe("a task waiting for an answer", () => {
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-3", title: "Ask", brief: "", state: "waiting", assignee: "w1", result: null, changedAtMs: 0, checked: null, routed: null, ...over });

  it("says Waiting until its answer is queued, then that the answer is queued", () => {
    expect(stateWords(task({}))).toBe("Waiting");
    expect(stateWords(task({ answerQueued: false }))).toBe("Waiting");
    expect(stateWords(task({ answerQueued: true }))).toBe("Answer queued");
  });
});
