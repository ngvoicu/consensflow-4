import { describe, expect, it } from "vitest";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import {
  acceptedAs, asTerminal, boardLinkWords, COLUMNS, cooldownDetails, cooldownWords, heldBesideLink, notRunningWords,
  runsNow, memberLine, memberNow, stoppedOrStartedBut, unsaid, stateWords,
} from "./words";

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

describe("board link words", () => {
  const link = (state: BoardLinkView["state"], action: BoardLinkView["action"]): BoardLinkView =>
    ({ task: "T-9", state, action, sinceMs: 1_800_000_000_000 });

  it.each([
    ["connecting", "Board link connecting"],
    ["awaitingReceipt", "Board link connected. Waiting for the first read."],
    ["promptHeld", "The board typed its first message but did not enter it."],
    ["unverified", "Board link unverified since the first message. This does not prove the link failed."],
    ["lost", "Board link lost."],
    ["restarting", "The board is restarting this terminal."],
    ["endUnconfirmed", "The board could not confirm that the previous terminal stopped."],
    ["restartFailed", "The board could not restart this terminal."],
  ] as const)("uses only the typed action for %s, for the person and for a member", (state, words) => {
    const said = (action: BoardLinkView["action"], reader: "person" | "member") => boardLinkWords("w1", link(state, action), reader);
    const line = `@w1 · T-9 · ${words}`;
    for (const reader of ["person", "member"] as const) {
      expect(said("none", reader)).toBe(line);
      expect(said("boardRestartsWhenSafe", reader)).toBe(state === "lost"
        ? `${line} The board can restart this terminal once on the same task when safe.` : line);
    }
    expect(said("personInspect", "person")).toBe(`${line} ${state === "promptHeld" ? "Check the prompt." : "Check this terminal."}`);
    expect(said("personInspect", "member")).toBe(`${line} Only the user can inspect this terminal.`);
    expect(said("personStopThenStart", "person")).toBe(`${line} Run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms all have stopped.`);
    expect(said("personStopThenStart", "member")).toBe(`${line} Only the user can stop all its terminals and start it again after the board confirms all have stopped.`);
  });

  it("keeps running status and the board link separate, on the right task and on a standing seat", () => {
    const first = { paneId: "p1", task: "T-1", held: null, status: { state: "working" }, running: true } as const;
    const second = { ...first, paneId: "p9", task: "T-9" };
    const lost = link("lost", "personInspect");
    const who = member({ status: first.status, terminals: [first, second], boardLinks: [lost] });
    expect(memberNow(asTerminal(who, first))).toEqual({ text: "Working", lamp: "working" });
    expect(memberNow(asTerminal(who, second), 0)).toEqual({
      text: "Working", lamp: "working", links: [{ ...lost, words: "@w1 · T-9 · Board link lost. Check this terminal." }],
    });
    expect(memberNow(who, lost.sinceMs + 999_999)).toEqual(memberNow(who, 0));
    expect(boardLinkWords("chief", { ...lost, task: null })).toBe("@chief · Board link lost. Check this terminal.");
  });

  it.each([
    ["unverified", "T-9", "@w1 · T-9 · Board link unverified since the first message. This does not prove the link failed."],
    ["lost", "T-9", "@w1 · T-9 · Board link lost."],
    ["restartFailed", null, "@chief · The board could not restart this terminal."],
  ] as const)("directs both readers to the Board for %s without a screen", (state, task, line) => {
    const name = task === null ? "chief" : "w1";
    const entry = { ...link(state, "personInspect"), task };
    expect(boardLinkWords(name, entry, "person", false)).toBe(
      `${line} No screen is available. Check this member's status and holds on the Board.`,
    );
    expect(boardLinkWords(name, entry, "member", false)).toBe(
      `${line} No screen is available. Only the user can check this member's status and holds on the Board.`,
    );
    expect(boardLinkWords(name, entry, "member", true)).toBe(`${line} Only the user can inspect this terminal.`);
  });

  it.each(["lost", "unverified", "restartFailed"] as const)("keeps %s on hold through Resume without changing its sibling's advice", (state) => {
    const entry = link(state, "personInspect");
    const first = { paneId: "p1", task: "T-1", held: null, status: null, running: false };
    const who = member({ running: false, off: "paused", terminals: [first], boardLinks: [entry] });
    const detail = "could not start the terminal; no such file";
    const closed = asTerminal(who, { task: "T-9", paneId: null, running: false, status: null, held: detail });
    expect(notRunningWords(closed, false, who)).toEqual(["Project paused.", detail]);
    expect(notRunningWords({ ...closed, off: "ended" }, true, who)).toEqual(["Project paused.", detail]);
    expect(notRunningWords(asTerminal(who, first), true, who)).toEqual(["Project paused.", "Resume the project to start this terminal."]);
    expect(notRunningWords(member({ running: false, paneId: null, off: "paused", held: "board link lost" }))).toEqual([
      "Project paused.", "Resume the project to start this terminal.",
    ]);
    const active = { ...closed, off: "ended" as const };
    expect(notRunningWords(active)).toEqual(["No terminal to show.", detail]);
    expect(memberNow(active).links?.[0]?.words).not.toContain("Resume");
  });

  it.each([
    ["project is paused; resume with: cf4 project resume", "check"],
    ["project is paused; only the user can resume it", "only the user can check"],
  ] as const)("omits only the paused key's exact generic advice (%s)", (pause, check) => {
    const prefix = `board link lost; no screen is available; ${check} this member's status and holds on the Board`;
    const held = `${prefix}; ${pause}`;
    const who = member({ paneId: null, running: false, off: "paused", held, boardLinks: [link("lost", "personInspect")] });
    expect(heldBesideLink(who)).toBeNull();
    expect(heldBesideLink({ ...who, held: pause })).toBe(pause); // Unmatched first key.
    expect(heldBesideLink({ ...who, off: "ended" })).toBe(pause);
    expect(heldBesideLink({ ...who, held: `${held} later` })).toBe(`${pause} later`);
  });

  it("does not use an unkeyed member pane as evidence for a task's screen", () => {
    const who = member({ paneId: "p1", terminals: [], boardLinks: [link("lost", "personInspect")] });
    expect(memberNow(who).links?.[0]?.words).toContain("No screen is available.");
  });

  it.each([
    "board link lost; no screen is available; check this member's status and holds on the Board",
    "board link lost; no screen is available; only the user can check this member's status and holds on the Board",
  ])("removes only the exact no-screen fallback beside its typed entry (%s)", (prefix) => {
    const own = "could not start the terminal; no such file";
    const held = `${prefix}; ${own}`;
    const who = member({ paneId: null, running: false, boardLinks: [link("lost", "personInspect")], held });
    expect(heldBesideLink(who)).toBe(own);
    expect(heldBesideLink({ ...who, held: prefix })).toBeNull();
    expect(heldBesideLink({ ...who, held: `${prefix} today` })).toBe(`${prefix} today`);
    expect(heldBesideLink({ ...who, boardLinks: [link("lost", "boardRestartsWhenSafe")] })).toBe(held);
    expect(heldBesideLink(member({ held }))).toBe(held);
    const other = { task: "T-1", paneId: "p1", running: true, held, status: null };
    expect(heldBesideLink({ ...who, ...other, terminals: [other] })).toBe(held);
  });

  it.each([
    ["connecting", "none", "board link connecting"],
    ["awaitingReceipt", "none", "board link connected; its first message is not read yet"],
    ["promptHeld", "personInspect", "the board typed its first message but did not enter it; check its prompt: cf4 screen w1 T-9"],
    ["unverified", "personInspect", "its board tools have not connected since its first message (not proof of failure); see: cf4 screen w1 T-9"],
    ["lost", "personInspect", "board link lost; see: cf4 screen w1 T-9"],
    ["lost", "personInspect", "board link lost; only the user can inspect the terminal"],
    ["lost", "boardRestartsWhenSafe", "board link lost; the board starts its terminal again on the same task once, when nothing is in flight"],
    ["restarting", "none", "board link restarting; its terminal is being started again"],
    ["endUnconfirmed", "personStopThenStart", "board link restart held; its previous terminal could not be confirmed stopped; stop it, then start it: cf4 team stop w1, then cf4 team start w1 (this stops all its terminals)"],
    ["endUnconfirmed", "personStopThenStart", "board link restart held; its previous terminal could not be confirmed stopped; only the user can stop it and start it"],
    ["restartFailed", "personInspect", "board link restart failed; see: cf4 screen w1 T-9"],
  ] as const)("removes just the %s fallback for %s, keeping the terminal's own reason", (state, action, prefix) => {
    const held = "you have unsent text in its terminal; clear it when ready";
    const who = member({ boardLinks: [link(state, action)], held: prefix });
    expect(heldBesideLink(who)).toBeNull();
    expect(heldBesideLink({ ...who, held: `${prefix}; ${held}` })).toBe(held);
    expect(heldBesideLink({ ...who, held })).toBe(held);
    expect(heldBesideLink(member({ held: prefix }))).toBe(prefix);
  });

  it.each([
    "run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms all have stopped",
    "only the user can stop all its terminals and start it again after the board confirms all have stopped",
  ])("removes the exact confirmation instruction only beside its own guarded key (%s)", (action) => {
    const held = `board link restart held; its previous terminal could not be confirmed stopped; ${action}`;
    const entry = link("endUnconfirmed", "personStopThenStart");
    const other = { task: "T-1", paneId: "p1", running: false, status: null, held };
    const who = member({ paneId: null, running: false, boardLinks: [entry], held });
    expect(heldBesideLink(who)).toBeNull();
    expect(heldBesideLink({ ...who, held: `${held}; separate reason; details` })).toBe("separate reason; details");
    expect(heldBesideLink({ ...who, held: `${held} today` })).toBe(`${held} today`);
    // With no typed action only the state prefix matches. The following text is independent.
    expect(heldBesideLink({ ...who, boardLinks: [link("endUnconfirmed", "none")] })).toBe(action);
    expect(heldBesideLink({ ...who, boardLinks: [link("endUnconfirmed", "personInspect")] })).toBe(held);
    expect(heldBesideLink({ ...who, paneId: other.paneId, terminals: [other] })).toBe(held);
    if (action.includes("w1")) expect(heldBesideLink({ ...who, name: "w2" })).toBe(held);
  });

  it("never treats a matching phrase on a healthy sibling as a link entry", () => {
    const held = "board link lost; see: cf4 screen w1 T-1";
    const who = member({
      held, boardLinks: [link("lost", "personInspect")],
      terminals: [{ task: "T-1", paneId: "p1", running: true, held, status: null }],
    });
    expect(heldBesideLink(who)).toBe(held);
  });

  it("only drops the exact stop report when the member is stopped and a guard blocks Start", () => {
    const held = "stopped by you";
    const who = member({ running: false, paneId: null, off: "stopped", stopped: true, unread: 1, held });
    const guarded = { ...who, boardLinks: [link("endUnconfirmed", "personStopThenStart")] };
    expect(heldBesideLink(guarded)).toBeNull();
    expect(heldBesideLink(who)).toBe(held);
    expect(heldBesideLink({ ...who, boardLinks: [link("restartFailed", "personInspect")] })).toBe(held);
    expect(heldBesideLink({ ...guarded, off: "ended", stopped: false })).toBe(held);
    for (const other of ["stopped by the user", "stopped by you; another hold", "stopped by you; start again with: cf4 team start w2"]) {
      expect(heldBesideLink({ ...guarded, held: other })).toBe(other);
    }
  });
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
