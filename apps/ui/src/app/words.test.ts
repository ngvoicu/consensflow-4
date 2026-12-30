import { describe, expect, it } from "vitest";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { Coverage } from "../bindings/Coverage";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import {
  acceptedAs, asTerminal, blockedTimingWords, boardLinkWords, changeStarts, COLUMNS, coverageWords, gaveUpWhy, heldBesideLink, limitWords, memberLine, memberNow,
  notRunningWords, pauseEndsMs, pendingSwitchWords, plain, restingCardWords, restingSlotWords,
  runningHarness, runsNow,
  stateWords, stoppedOrStartedBut, switchOutcomeWords, taskAge, taskRefusalWords, taskTerminalSlots, unsaid,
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
  stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, terminals: [],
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
    expect(notRunningWords(closed, false, who)).toEqual(["Thread paused.", detail]);
    expect(notRunningWords({ ...closed, off: "ended" }, true, who)).toEqual(["Thread paused.", detail]);
    expect(notRunningWords(asTerminal(who, first), true, who)).toEqual(["Thread paused.", "Resume the thread to start this terminal."]);
    expect(notRunningWords(member({ running: false, paneId: null, off: "paused", held: "board link lost" }))).toEqual([
      "Thread paused.", "Resume the thread to start this terminal.",
    ]);
    const active = { ...closed, off: "ended" as const };
    expect(notRunningWords(active)).toEqual(["No terminal to show.", detail]);
    expect(memberNow(active).links?.[0]?.words).not.toContain("Resume");
  });

  it.each([
    ["project is paused; resume with: cf4 project resume", "check"],
    ["project is paused; only the user can resume it", "only the user can check"],
    // An archived project is paused too: its advice is to restore it first (`m-4335`).
    ["project is archived; restore with: cf4 project restore", "check"],
    ["project is archived; only the user can restore it", "only the user can check"],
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
    expect(off({ role: "designer", off: "ready" })).toEqual(["No active task.", "Starts automatically when assigned a task."]);
    expect(off({ role: "chief", off: "ready" })[0]).toBe("Terminal closed.");
    expect(off({ role: "counsel", off: "ready" })[0]).toBe("Terminal closed.");
    expect(off({ role: "counsel", off: "paused" }, true)[0]).toBe("Thread paused.");
    expect(off({ role: "designer", off: "ready" }, true)[0]).toBe("No active task.");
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

describe("why the board gave up on a live terminal", () => {
  it("is said for a harness that never reported, and not for one that is still starting", () => {
    const never = "its harness has not reported its status since it started";
    expect(gaveUpWhy(member({ held: never }))).toBe(never);
    expect(gaveUpWhy(member({ held: `${never}; see: cf4 screen w1` }))).toBe(never);
    expect(gaveUpWhy(member({ held: "waiting for harness to become ready" }))).toBeNull();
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
    expect(memberNow(member({ ...off, off: "starting" }))).toEqual({ text: "Starting…", lamp: "unknown" });
    expect(notRunningWords(member({ ...off, off: "starting", held: "terminal has not started yet" }))).toEqual([
      "Starting…",
      "terminal has not started yet",
    ]);
    expect(memberNow(member({ ...off, off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
    expect(memberNow(member({ ...off, role: "designer", off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, role: "chief", off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
  });

  // QM-08: one formatter over the host's facts. Times are local clock times, built here from
  // local parts so that they read the same in every time zone: Wednesday 13 January 2027.
  const clockAt = (hour: number, minute: number, days = 0) => new Date(2027, 0, 13 + days, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  it("uses the current block even when the last terminal was ready", () => {
    const blocked = member({ off: "ready", running: false, availability: {
      state: "blocked", kind: "credit", sinceMs: NOW, key: { incident: 3, version: 1 }, task: "T-1", retryAtMs: clockAt(16, 25),
    } });
    expect(memberNow(blocked, NOW)).toEqual({ lamp: "cooldown", text: "Blocked · Credits exhausted · T-1 · Retry at 16:25" });
    expect(notRunningWords(blocked)).toEqual(["Credits exhausted.", "No active terminal until recovery succeeds."]);
    expect(notRunningWords({ ...blocked, availability: { ...blocked.availability, kind: "usage", retrying: true } as MemberView["availability"] })).toEqual([
      "Usage limit reached.",
      "Retry in progress.",
    ]);
    expect(limitWords(blocked, NOW)?.retry).toBeNull();
    expect(pauseEndsMs(blocked)).toBeUndefined();
    expect(coverageWords({ state: "held", notMovedTo: "w2" }, "T-1")).toBe("T-1 on hold · Not moved to @w2");
    const sibling = asTerminal(blocked, { task: "T-2", running: true, paneId: "p2", status: { state: "working" }, held: null });
    expect(memberNow(sibling, NOW).lamp).toBe("working");
    // A pane-less sibling (e.g. lost board link) does not inherit T-1's block either.
    const lostSibling = asTerminal(
      { ...blocked, boardLinks: [{ task: "T-2", state: "lost", action: "personInspect", sinceMs: 1 }] },
      { task: "T-2", running: false, paneId: null, status: null, held: null },
    );
    expect(lostSibling.availability).toEqual({ state: "available" });
    expect(memberNow(lostSibling, NOW).text).toBe("No terminal to show");
    expect(notRunningWords(lostSibling)).toEqual(["No terminal to show.", ""]);
    // taskTerminalSlots synthesizes a pane-less slot for the blocked task alongside running or lost-link siblings.
    const runningSibling = { task: "T-2", running: true, paneId: "p2", status: { state: "working" as const }, held: null };
    expect(taskTerminalSlots({ ...blocked, terminals: [runningSibling] }).map((s) => [s.task, s.paneId])).toEqual([
      ["T-2", "p2"],
      ["T-1", null],
    ]);
    expect(
      taskTerminalSlots({
        ...blocked,
        boardLinks: [{ task: "T-2", state: "lost", action: "personInspect", sinceMs: 1 }],
      }).map((s) => [s.task, s.paneId]),
    ).toEqual([
      ["T-2", null],
      ["T-1", null],
    ]);
    // Standing seats do not get synthetic task terminal slots.
    expect(taskTerminalSlots({ ...blocked, role: "chief", tier: null })).toEqual([]);
  });

  it("keeps an active rate limit distinct from a block or timed rest", () => {
    const rate = member({ limit: { kind: "rate", task: "T-9", heading: "Rate limited" } });
    expect(limitWords(rate, NOW)).toMatchObject({ onHold: false, retry: "Try @w1 again now: resumes T-9" });
    const rest = member({ availability: { state: "resting", untilMs: clockAt(15, 20), kind: "model" } });
    expect(memberNow(rest, NOW).text).toBe("Model unavailable · Paused until 15:20");
    expect(pauseEndsMs(rest)).toBe(clockAt(15, 20));
    expect(limitWords(member({}), NOW)).toBeNull();
  });

  it("formats concise blocked-since and provider-reset timing cues without inventing timestamps", () => {
    const baseKey = { incident: 3, version: 1 };
    const blockedWith = (
      over: Partial<Extract<MemberView["availability"], { state: "blocked" }>> = {},
      limit?: MemberView["limit"],
    ) =>
      member({
        running: false,
        paneId: null,
        availability: { state: "blocked", kind: "usage", sinceMs: clockAt(14, 20), key: baseKey, ...over },
        ...(limit ? { limit } : {}),
      });

    // Future provider reset (same limit kind).
    const future = blockedWith({}, { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(16, 0) });
    expect(blockedTimingWords(future, NOW)).toBe("Blocked since 14:20 · Est. reset 16:00");
    expect(blockedTimingWords(future, NOW, { compact: true })).toBe("Since 14:20 · Est. reset 16:00");

    // Past provider reset (strictly before and equal to nowMs).
    const past = blockedWith({}, { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(14, 45) });
    expect(blockedTimingWords(past, NOW)).toBe("Blocked since 14:20 · Est. reset passed (14:45)");
    const atNow = blockedWith({}, { kind: "usage", heading: "Usage limit reached", providerResetMs: NOW });
    expect(blockedTimingWords(atNow, NOW)).toBe("Blocked since 14:20 · Est. reset passed (15:00)");

    // Unknown reset or mismatched limit kind keeps only Blocked since.
    expect(blockedTimingWords(blockedWith(), NOW)).toBe("Blocked since 14:20");
    expect(blockedTimingWords(blockedWith({}, { kind: "usage", heading: "Usage limit reached" }), NOW)).toBe("Blocked since 14:20");
    expect(
      blockedTimingWords(
        blockedWith({ kind: "credit" }, { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(16, 0) }),
        NOW,
      ),
    ).toBe("Blocked since 14:20");

    // Cross-day formatting delegates to clockTime.
    expect(
      blockedTimingWords(
        blockedWith({ sinceMs: clockAt(22, 10, -1) }, { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(9, 0, 1) }),
        NOW,
      ),
    ).toBe("Blocked since Tue 22:10 · Est. reset Thu 09:00");

    // Unusable sinceMs with valid reset keeps only reset; neither usable returns null.
    expect(
      blockedTimingWords(
        blockedWith({ sinceMs: 0 }, { kind: "usage", heading: "Usage limit reached", providerResetMs: clockAt(16, 0) }),
        NOW,
      ),
    ).toBe("Est. reset 16:00");
    expect(blockedTimingWords(blockedWith({ sinceMs: 0 }), NOW)).toBeNull();

    // Non-blocked availability states always return null, even if a limit record is present.
    const staleLimit = { kind: "usage" as const, heading: "Usage limit reached", providerResetMs: clockAt(16, 0) };
    for (const availability of [
      { state: "available" as const },
      { state: "resting" as const, kind: "model" as const, untilMs: clockAt(15, 20) },
      { state: "stopping" as const },
      { state: "paused" as const },
      { state: "stopped" as const },
    ]) {
      expect(blockedTimingWords(member({ availability, limit: staleLimit }), NOW)).toBeNull();
    }
  });

  it("words the refused attempt a task carries: its origin on a moved task, its hold on a held one (QM-A22)", () => {
    const task = (over: Partial<TaskView>): TaskView => ({
      id: "T-21", title: "t", brief: "", state: "working", assignee: "fe2-b", result: null, changedAtMs: 0, routed: null, ...over,
    });
    const refusal = (coverage: Coverage) => ({ member: "fe2", heading: "Fable limit reached", atMs: clockAt(13, 5), coverage });
    const moved = taskRefusalWords(task({ refusal: refusal({ state: "moved", to: "fe2-b" }) }), NOW)!;
    expect(plain(moved.card)).toBe("from @fe2 · Fable limit reached 13:05");
    expect(moved.detail.map(plain)).toEqual(["Fable limit reached · refused 13:05 on @fe2", "T-21 now with @fe2-b"]);
    expect(moved).toMatchObject({ onHold: false, canGive: false });
    // A move someone asked for says who, in the same words as `cf4` (`task_refusal_words`).
    const given = taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "moved", to: "w4", by: "you" }) }), NOW)!;
    expect(plain(given.card)).toBe("from @fe2 · Fable limit reached 13:05 · moved by you");
    expect(given.detail.map(plain)).toEqual(["Fable limit reached · refused 13:05 on @fe2", "T-21 moved to @w4 by you"]);
    expect(plain(taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "moved", to: "w4", by: "chief" }) }), NOW)!.card)).toBe(
      "from @fe2 · Fable limit reached 13:05 · moved by @chief",
    );
    // The host's own word decides, never who has the task: a hold it still records reads as a hold.
    expect(taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "held" }) }), NOW)).toMatchObject({ onHold: true, canGive: true });
    const held = taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "held" }) }), NOW)!;
    expect(plain(held.card)).toBe("On hold");
    expect(held).toMatchObject({ onHold: true, canGive: true });
    expect(taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "blocked", to: "fe2-b" }) }), NOW)).toMatchObject({ onHold: true, canGive: true });
    expect(taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "moving", to: "fe2-b" }) }), NOW)).toMatchObject({ onHold: false, canGive: false });
    expect(plain(taskRefusalWords(task({ refusal: { ...refusal({ state: "moved", to: "fe2-b" }), atMs: clockAt(13, 5, -1) } }), NOW)!.card)).toBe("from @fe2 · Fable limit reached Tue 13:05");
    // A task that is over is not on hold, and cannot be given: only its record is kept.
    for (const state of ["cancelled", "finished"] as const) {
      expect(taskRefusalWords(task({ state, assignee: "fe2", refusal: refusal({ state: "held" }) }), NOW)).toMatchObject({ onHold: false, canGive: false });
    }
    // An older host sends none, and a rate limit never puts one on its task.
    expect(taskRefusalWords(task({}), NOW)).toBeNull();
  });

  it("names each member a slot's wait rests on by that member's own heading, one to a line", () => {
    const lined = (over: Partial<TaskView> = {}): TaskView => ({
      id: "T-5", title: "t", brief: "", state: "lined", assignee: null, result: null, changedAtMs: 0,
      routed: { role: "frontend", tier: "standard", asked: null }, slotWait: { reason: "resting", member: "fe2, fe3", until_ms: clockAt(15, 40) }, ...over,
    });
    const fe2 = member({ name: "fe2", availability: { state: "resting", kind: "model", untilMs: clockAt(15, 40) }, limit: { kind: "model", heading: "Model unavailable", pauseUntilMs: clockAt(15, 40) } });
    const fe3 = member({ name: "fe3", model: "small" });
    expect(restingCardWords(lined(), [fe2, fe3], NOW)).toBe("@fe2 · Model unavailable\n@fe3 · Board pause");
    expect(restingCardWords(lined({ assignee: "fe2", routed: null, slotWait: { reason: "resting", member: "fe2" } }), [fe2], NOW)).toBe("Model unavailable");
    expect(restingSlotWords(lined(), [fe2, fe3], NOW)?.map(plain)).toEqual(["@fe2", "Model unavailable", "@fe3 · small", "Board pause", "Board pause ends 15:40"]);
    // Once the member's own pause is over, the wait no longer names it.
    expect(restingCardWords(lined(), [fe2, fe3], clockAt(15, 40))).toBeNull();
    expect(restingCardWords(lined({ slotWait: { reason: "busy", member: "fe2", holding: ["T-1"] } }), [fe2], NOW)).toBeNull();
    // Quota threshold waits name the paused member(s) cleanly on cards and in the drawer.
    const quotaWait = lined({ slotWait: { reason: "quotaThreshold", member: "fe2" } });
    expect(restingCardWords(quotaWait, [fe2], NOW)).toBe("Paused at quota threshold (fe2)");
    expect(restingSlotWords(quotaWait, [fe2], NOW)?.map(plain)).toEqual(["Paused at quota threshold (fe2)"]);
    const multiQuotaWait = lined({ slotWait: { reason: "quotaThreshold", member: "fe2, fe3" } });
    expect(restingCardWords(multiQuotaWait, [fe2, fe3], NOW)).toBe("Paused at quota threshold (fe2, fe3)");
    expect(restingSlotWords(multiQuotaWait, [fe2, fe3], NOW)?.map(plain)).toEqual(["Paused at quota threshold (fe2, fe3)"]);
    // Non-lined tasks do not show a card slot wait.
    expect(restingCardWords(lined({ state: "working", slotWait: { reason: "quotaThreshold", member: "fe2" } }), [fe2], NOW)).toBeNull();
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
    expect(memberLine(member({ harness: "grok", model: "m", effort: "high" }))).toBe("Grok Build · m · high");
    expect(memberLine(member({ harness: "newone", model: null }))).toBe("newone");
    // Its model as its list names it, and its effort.
    expect(memberLine(member({ harness: "pi", model: "openai/gpt-5.6-luna", modelName: "openai/gpt-5.6-luna", effort: "low" }))).toBe("Pi · openai/gpt-5.6-luna · low");
    expect(memberLine(member({ harness: "devin", model: "swe-2-1-low", modelName: "swe-2-1", effort: "low" }))).toBe("Devin · swe-2-1 · low");
  });

  it("says of a member changed while its terminal runs what that terminal runs, and what comes next", () => {
    // What it reports is the running terminal's: beside the new harness alone it would say
    // that one is idle before it has run.
    const changed = member({ harness: "pi", model: "big", startedOn: "codex (small)", status: { state: "idle" } });
    expect(memberLine(changed)).toBe("Pi · big (from next task)");
    expect(runsNow(changed)).toBe("Running Codex · small");
    expect(runsNow(member({ harness: "pi", startedOn: "claude" }))).toBe("Running Claude Code");
    expect(runningHarness(changed)).toBe("codex");
    expect(runningHarness(member({ harness: "pi", startedOn: "claude" }))).toBe("claude");
    expect(runningHarness(member({ harness: "pi" }))).toBe("pi");
    // A member that runs what it is set to says nothing of it.
    expect(runsNow(member({}))).toBeNull();
    // A Chief or Counsel changed within its harness: its terminal is started again once at rest.
    const atRest = member({ harness: "pi", model: "big", effort: "high", startedOn: "pi (small · low)", restartsAtRest: true });
    expect(memberLine(atRest)).toBe("Pi · big · high (restarts after turn)");
    expect(runsNow(atRest)).toBe("Running Pi · small · low");
    expect(memberLine(member({ harness: "pi", model: "big" }))).toBe("Pi · big");
  });

  it("says from when a changed member runs on that: its next task, or now where a limit holds its work", () => {
    const blocked = { state: "blocked", kind: "usage", key: { incident: 2, version: 1 }, sinceMs: 1, actions: [] } as const;
    expect(changeStarts(member({}))).toBe("from its next task");
    expect(changeStarts(member({ availability: { ...blocked, actions: [] } }))).toBe("from now, its held work included, except a turn under way");
    expect(changeStarts(member({ role: "chief" }))).toBe("from its next start");
  });

  it("says of an accept that the task is finished and that nothing in the project's folder was changed", () => {
    expect(acceptedAs("T-1")).toEqual([
      "T-1 accepted.",
      "Project files were already updated and were not changed by accepting.",
    ]);
  });
});

describe("a task given by role and tier", () => {
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-2", title: "Review B", brief: "", state: "lined", assignee: null, result: null, changedAtMs: 0, routed: null, ...over });

  it("waits, while its slot's member is busy, in the slot's line, and says whose: the one member of the slot", () => {
    expect(stateWords(task({ routed: { role: "reviewer", tier: "complex", asked: "critical" } }))).toBe("Queued for complex reviewer");
    expect(stateWords(task({ routed: { role: "designer", tier: "standard", asked: null } }))).toBe("Queued for standard designer");
    expect(stateWords(task({ routed: { role: "designer", tier: "complex", asked: "critical" } }))).toBe("Queued for complex designer");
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

  it("reads a route kept as advisor as the architects', whichever way the host sends it", () => {
    const words = "Queued for complex architect";
    expect(stateWords(task({ routed: { role: "architect", tier: "complex", asked: null } }))).toBe(words);
    expect(stateWords(task({ routed: { role: "advisor", tier: "complex", asked: null } }))).toBe(words);
    expect(stateWords(task({ routed: { role: "architect", tier: "complex", asked: null, storedRole: "advisor" } }))).toBe(words);
  });
});

describe("a task waiting for an answer", () => {
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-3", title: "Ask", brief: "", state: "waiting", assignee: "w1", result: null, changedAtMs: 0, routed: null, ...over });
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

describe("how long a task has been in its state", () => {
  // Wednesday 13 January 2027, 15:00, on this computer's clock.
  const clockAt = (hour: number, minute: number, days = 0) => new Date(2027, 0, 13 + days, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  const SEC = 1_000;
  const MIN = 60 * SEC;
  const HOUR = 60 * MIN;
  const DAY = 24 * HOUR;
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-4", title: "t", brief: "", state: "working", assignee: "w1", result: null, changedAtMs: NOW, routed: null, ...over });
  /** The age said of a task that came to its state `ms` ago. */
  const aged = (ms: number) => taskAge(task({ changedAtMs: NOW - ms }), NOW)!;

  it("says under a minute, then minutes, then hours and minutes, then days and hours", () => {
    const said = (ms: number) => aged(ms).text;
    expect([said(0), said(20 * SEC), said(MIN - 1)]).toEqual(["<1m", "<1m", "<1m"]);
    expect([said(MIN), said(14 * MIN + 59 * SEC), said(HOUR - 1)]).toEqual(["1m", "14m", "59m"]);
    // A unit that is zero is not said: "1h", never "1h 0m".
    expect([said(HOUR), said(HOUR + MIN - 1), said(HOUR + 5 * MIN), said(DAY - 1)]).toEqual(["1h", "1h", "1h 5m", "23h 59m"]);
    // From a day on the minutes are left out.
    expect([said(DAY), said(DAY + HOUR - 1), said(DAY + HOUR), said(2 * DAY + 3 * HOUR + 59 * MIN), said(142 * DAY + 23 * HOUR)]).toEqual([
      "1d", "1d", "1d 1h", "2d 3h", "142d 23h",
    ]);
  });

  it("names the instant its words next change: the next whole minute for a day, then the next whole hour", () => {
    const next = (ms: number) => aged(ms).changesAtMs - NOW;
    expect([next(0), next(20 * SEC), next(MIN), next(14 * MIN + 59 * SEC), next(HOUR - 1)]).toEqual([MIN, 40 * SEC, MIN, SEC, 1]);
    expect([next(DAY - 1), next(DAY), next(DAY + 10 * MIN), next(142 * DAY + 23 * HOUR + 59 * MIN)]).toEqual([1, HOUR, 50 * MIN, MIN]);
    // Whatever the age, the words hold until that instant and are others at it.
    for (const ms of [0, 59 * SEC, MIN, 59 * MIN + 30 * SEC, HOUR, 23 * HOUR + 59 * MIN, DAY, DAY + 59 * MIN, 9 * DAY + 23 * HOUR + 1]) {
      const { text, changesAtMs } = aged(ms);
      const at = (nowMs: number) => taskAge(task({ changedAtMs: NOW - ms }), nowMs)!.text;
      expect([ms, at(changesAtMs - 1)]).toEqual([ms, text]);
      expect([ms, at(changesAtMs)]).not.toEqual([ms, text]);
    }
  });

  it("says under a minute of a task another machine's clock dates a little ahead, until a minute after that", () => {
    const ahead = taskAge(task({ changedAtMs: NOW + 90 * SEC }), NOW)!;
    expect([ahead.text, ahead.changesAtMs - NOW]).toEqual(["<1m", 150 * SEC]);
  });

  it("tells its state and the clock time it began, for a tip", () => {
    const tip = (over: Partial<TaskView>) => taskAge(task(over), NOW)!.title;
    expect(tip({ changedAtMs: clockAt(14, 46) })).toBe("Working since 14:46");
    expect(tip({ state: "lined", changedAtMs: clockAt(13, 5, -1) })).toBe("Queued since Tue 13:05");
    expect(tip({ state: "working", changedAtMs: clockAt(9, 30, -20) })).toBe("Working since 24 Dec 2026 09:30");
    expect((["backlog", "queued", "waiting", "done"] as const).map((state) => tip({ state, changedAtMs: clockAt(14, 46) }))).toEqual([
      "Backlog since 14:46", "Queued since 14:46", "Waiting since 14:46", "Done since 14:46",
    ]);
  });

  it("says none of a finished or cancelled task, nor of one whose time the host has not set", () => {
    for (const state of ["finished", "cancelled"] as const) {
      expect([state, taskAge(task({ state, changedAtMs: NOW - HOUR }), NOW)]).toEqual([state, null]);
    }
    expect(taskAge(task({ changedAtMs: 0 }), NOW)).toBeNull();
    for (const state of ["backlog", "lined", "queued", "working", "waiting", "done"] as const) {
      expect([state, taskAge(task({ state, changedAtMs: NOW - HOUR }), NOW)?.text]).toEqual([state, "1h"]);
    }
  });
});

describe("pending switch and SwitchStart outcome words (SW-02, SW-04)", () => {
  it("formats pendingSwitchWords with waitingOn and falls back cleanly to switchingTo", () => {
    expect(pendingSwitchWords({ switchingTo: null })).toBeNull();
    expect(pendingSwitchWords({ switchingTo: "pi (openai/luna)" })).toBe("Switching to pi (openai/luna) after this turn");
    expect(
      pendingSwitchWords({
        switchingTo: "pi (openai/luna)",
        pendingSwitch: { to: "pi (openai/luna)", skipHistory: false, waitingOn: "working" },
      }),
    ).toBe("Switching to pi (openai/luna) after this turn — working");
    expect(
      pendingSwitchWords({
        switchingTo: null,
        pendingSwitch: { to: "claude (opus)", skipHistory: true },
      }),
    ).toBe("Switching to claude (opus) after this turn");
  });

  it("formats every SwitchStart variant honestly with matching tones", () => {
    const chief = member({ name: "chief", role: "chief", tier: null, harness: "pi", model: "openai/luna", modelName: "openai/luna", effort: "low" });
    expect(
      switchOutcomeWords(
        { ...chief, switchingTo: "pi (openai/luna)", pendingSwitch: { to: "pi (openai/luna)", skipHistory: false, waitingOn: "working" } },
        { kind: "deferred" },
      ),
    ).toEqual({
      tone: "pending",
      text: "Switching @chief to pi (openai/luna) after the current turn ends — working.",
    });
    expect(switchOutcomeWords(chief, { kind: "handoverQueued" })).toEqual({
      tone: "pending",
      text: "Switched @chief to Pi · openai/luna · low; handover queued, starting terminal.",
    });
    expect(switchOutcomeWords(chief, { kind: "spawned" }, { same: true, skipHistory: true })).toEqual({
      tone: "ok",
      text: "Started a new session for @chief on Pi · openai/luna · low, with no handover.",
    });
    expect(switchOutcomeWords(chief, { kind: "spawned" })).toEqual({
      tone: "ok",
      text: "Switched @chief to Pi · openai/luna · low; new terminal started.",
    });
    expect(switchOutcomeWords(chief, { kind: "notStarted", why: "project is paused" })).toEqual({
      tone: "pending",
      text: "Switched @chief to Pi · openai/luna · low; terminal not started (project is paused).",
    });
    expect(switchOutcomeWords(chief, { kind: "startFailed", why: "pi is not installed" })).toEqual({
      tone: "bad",
      text: "Switched @chief to Pi · openai/luna · low, but its terminal failed to start: pi is not installed",
    });
    // Legacy host reply without `start`.
    expect(switchOutcomeWords(chief, undefined)).toEqual({
      tone: "ok",
      text: "Switched @chief to Pi · openai/luna · low on a fresh session.",
    });
  });
});
