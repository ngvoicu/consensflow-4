import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { acceptedAs, COLUMNS, cooldownDetails, cooldownWords, notRunningWords, runsNow, memberLine, memberNow, stoppedOrStartedBut, unsaid, stateWords } from "./words";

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

  it("counts down the board's pause and says nothing once the rest is over", () => {
    const NOW = 1_000_000_000;
    const [MIN, HOUR, DAY] = [60_000, 3_600_000, 86_400_000];
    const left = (ms: number) => cooldownWords(member({ cooldownReason: "Fable limit reached", cooldownUntilMs: NOW + ms }), NOW);
    expect(left(1)).toBe("Reported · Fable limit reached · Board pause ends in <1m");
    expect(left(MIN - 1)).toBe("Reported · Fable limit reached · Board pause ends in <1m");
    expect(left(MIN)).toBe("Reported · Fable limit reached · Board pause ends in ~1m");
    expect(left(14 * MIN + 59_999)).toBe("Reported · Fable limit reached · Board pause ends in ~14m");
    expect(left(HOUR)).toBe("Reported · Fable limit reached · Board pause ends in ~1h");
    expect(left(2 * HOUR + 5 * MIN)).toBe("Reported · Fable limit reached · Board pause ends in ~2h 5m");
    expect(left(DAY + 59 * MIN)).toBe("Reported · Fable limit reached · Board pause ends in ~1d");
    expect(left(DAY + 22 * HOUR + 59 * MIN)).toBe("Reported · Fable limit reached · Board pause ends in ~1d 22h");
    expect(left(0)).toBeNull();
    expect(left(-MIN)).toBeNull();
    expect(cooldownWords(member({ cooldownUntilMs: NOW + MIN }), NOW)).toBeNull();
  });

  it("keeps the original provider estimate distinct from the board's deadline and omits absent details", () => {
    const why = (cooldownReason: string) => cooldownDetails(member({ cooldownReason }), 0);
    expect(why("quota reached; resets in about 1 h 5 min")).toEqual({
      reason: "quota reached (scope unknown)", pause: null, reset: "Provider reset ~1h 5m after refusal",
    });
    expect(why("Opus limit reached · routing pause 60 min · provider reset about 8 h 0 min after refusal")).toEqual({
      reason: "Opus limit reached", pause: null, reset: "Provider reset ~8h after refusal",
    });
    expect(why("account quota reached · routing pause 7 min · provider reset about 0 h 7 min after refusal")?.reset).toBe("Provider reset ~7m after refusal");
    expect(why("account out of credit · routing pause 60 min")).toEqual({ reason: "account out of credit", pause: null, reset: null });
    expect(why("harness reported an error: private details")).toEqual({ reason: "harness reported an error", pause: null, reset: null });
    expect(why("quota reached; resets in about unknown\nprivate details")?.reset).toBeNull();
  });

  it.each([
    ["Fable limit reached", "Fable limit reached", "Provider reset unknown"],
    ["Opus limit reached", "Opus limit reached", "Provider reset unknown"],
    ["Sonnet limit reached", "Sonnet limit reached", "Provider reset unknown"],
    ["Haiku limit reached", "Haiku limit reached", "Provider reset unknown"],
    ["account quota reached", "account quota reached", "Provider reset unknown"],
    ["account out of credit", "account out of credit", null],
    ["quota reached", "quota reached (scope unknown)", "Provider reset unknown"],
  ])("uses the current local deadline for the host heading %s", (heading, reason, reset) => {
    const now = 1_800_000_000_000;
    const who = member({ harness: "claude", cooldownReason: `${heading} · routing pause 60 min`, cooldownUntilMs: now + 42_000 });
    expect(cooldownDetails(who, now)).toEqual({ reason, pause: "Board pause ends in <1m", reset });
    expect(cooldownDetails(who, now + 42_000)).toBeNull();
  });

  it("describes a Google member's local pause when there is no task and no provider estimate", () => {
    const now = 1_800_000_000_000;
    const ad1 = member({
      name: "ad1", role: "advisor", harness: "pi", model: "google-ai-ultra/gemini-4-carbon",
      running: false, paneId: null, off: "ready", cooldownReason: "quota reached", cooldownUntilMs: now + 11 * 60_000,
    });
    expect(cooldownDetails(ad1, now)).toEqual({
      reason: "quota reached (scope unknown)", pause: "Board pause ends in ~11m", reset: "Provider reset unknown",
    });
    expect(cooldownWords(ad1, now)).toBe("Reported · quota reached (scope unknown) · Board pause ends in ~11m");
  });

  it("counts down the Fable pause independently of the provider estimate", () => {
    const now = 1_800_000_000_000;
    const fe2 = member({
      name: "fe2", harness: "claude", model: "claude-fable-5-2", cooldownUntilMs: now + 15 * 60_000,
      cooldownReason: "Fable limit reached · routing pause 60 min · provider reset about 70 h 5 min after refusal",
    });
    expect(cooldownDetails(fe2, now + 60_000)).toEqual({
      reason: "Fable limit reached", pause: "Board pause ends in ~14m", reset: "Provider reset ~70h 5m after refusal",
    });
    expect(cooldownWords(fe2, now)).toBe("Reported · Fable limit reached · Board pause ends in ~15m");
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
  const queued = task({ answerQueued: true });
  const terminal = { task: "T-3", paneId: "p3", running: true, status: { state: "idle", msg: "private details" }, held: null } as const;

  it("only hints at activity while the host reports a waiting task with a queued answer", () => {
    const holder = member({ terminals: [terminal] });
    expect(stateWords(task({}), holder)).toBe("Waiting for answer");
    expect(stateWords(task({ answerQueued: false }), holder)).toBe("Waiting for answer");
    expect(stateWords(queued, holder)).toBe("Answer queued · Idle");
    expect(stateWords({ ...queued, state: "working" }, holder)).toBe("Working");
  });

  it("uses only the assignee's one matching terminal, even when the member summary describes a different task", () => {
    const other = { ...terminal, task: "T-2", paneId: "p2", running: false };
    const holder = member({ running: false, status: null, terminals: [other, terminal] });
    expect(stateWords(queued, holder)).toBe("Answer queued · Idle");
    expect(stateWords(queued)).toBe("Answer queued");
    expect(stateWords(queued, member({ status: { state: "working" } }))).toBe("Answer queued");
    expect(stateWords(queued, member({ terminals: [{ ...terminal, task: null }, { ...other, running: true }] }))).toBe("Answer queued");
    expect(stateWords(queued, member({ terminals: [terminal, { ...terminal, paneId: "p4" }] }))).toBe("Answer queued");
    expect(stateWords(queued, member({ name: "w2", terminals: [terminal] }))).toBe("Answer queued");
    expect(stateWords({ ...queued, assignee: null }, holder)).toBe("Answer queued");
    expect(stateWords(queued, { ...holder, stopped: true })).toBe("Answer queued");
    expect(stateWords(queued, { ...holder, off: "stopped" })).toBe("Answer queued");
  });
});
