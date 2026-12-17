import { describe, expect, it } from "vitest";
import type { BoardLinkView } from "../bindings/BoardLinkView";
import type { Coverage } from "../bindings/Coverage";
import type { LimitView } from "../bindings/LimitView";
import type { MemberView } from "../bindings/MemberView";
import type { MoveView } from "../bindings/MoveView";
import type { SlotWait } from "../bindings/SlotWait";
import type { TaskView } from "../bindings/TaskView";
import {
  acceptedAs, asTerminal, boardLinkWords, clockTime, COLUMNS, coverageWords, heldBesideLink, limitPlain, limitWords, memberLine, memberNow,
  heldByRulesConflict, moveWords, movesWords, movingWords, notRunningWords, pauseEndsMs, pendingSwitchWords, plain, restingCardWords, restingSlotWords,
  RULES_CONFLICT_CARD, RULES_CONFLICT_DETAIL, runsNow, seatSwitchWords, slotWaitCardWords,
  stateWords, stoppedOrStartedBut, switchOutcomeWords, taskAge, taskRefusalWords, triedAgainWords, tryAgainWords, unsaid,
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
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, backupOf: null, terminals: [],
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
    expect(memberNow(member({ ...off, off: "starting" }))).toEqual({ text: "Starting…", lamp: "unknown" });
    expect(notRunningWords(member({ ...off, off: "starting", held: "terminal has not started yet" }))).toEqual([
      "Starting…",
      "terminal has not started yet",
    ]);
    expect(memberNow(member({ ...off, off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
    expect(memberNow(member({ ...off, role: "lead", off: "ready" }))).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...off, role: "chief", off: "ended" }))).toEqual({ text: "Terminal closed", lamp: "out" });
  });

  // QM-08: one formatter over the host's facts. Times are local clock times, built here from
  // local parts so that they read the same in every time zone: Wednesday 13 January 2027.
  const clockAt = (hour: number, minute: number, days = 0) => new Date(2027, 0, 13 + days, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  const usage = (over: Partial<LimitView> = {}): LimitView => ({
    kind: "usage", heading: "Usage limit reached", atMs: clockAt(14, 2), task: "T-9",
    coverage: { state: "held", why: { reason: "noBackup" } }, next: { kind: "afterHeld", task: "T-9" }, ...over,
  });
  const said = (limit: LimitView, name = "w3", now = NOW) => limitWords(member({ name, limit }), now);

  it("says nothing where nothing is recorded, and sets no words for an ended pause (QM-A21)", () => {
    expect(limitWords(member({}), NOW)).toBeNull();
    expect(limitWords(member({ cooldownUntilMs: NOW + 60_000 }), NOW)).toBeNull();
    expect(limitWords(member({ cooldownReason: "quota reached", cooldownUntilMs: NOW }), NOW)).toBeNull();
    expect(pauseEndsMs(member({}))).toBeUndefined();
  });

  it("words a refusal whose task its backup took, with the reset its provider stated (QM-A22)", () => {
    const words = said({
      kind: "usage", heading: "Fable limit reached", atMs: clockAt(13, 5), task: "T-21", providerResetMs: clockAt(16, 25),
      coverage: { state: "moved", to: "fe2-b" }, next: { kind: "afterTask", task: "T-21", on: "fe2-b" },
    }, "fe2")!;
    expect(limitPlain(words)).toBe("Fable limit reached · refused 13:05 on T-21 · provider resets 16:25 / T-21 now with @fe2-b (backup)");
    expect(words).toMatchObject({
      kind: "usage", fromFacts: true, heading: "Fable limit reached", task: "T-21", onHold: false, paused: false, retry: null,
      next: "Takes new tasks once @fe2-b finishes T-21",
    });
    // Each time is a clock time with its instant, for `<time datetime>`: nothing is a duration.
    expect(words.line.filter((part) => typeof part !== "string")).toEqual([
      { ms: clockAt(13, 5), text: "13:05" }, { ms: clockAt(16, 25), text: "16:25" },
    ]);
    expect(words.line[0]).toBe("Fable limit reached");
  });

  it("words a held task with no reset, in amber's one case, and names Try again by its task (QM-A23)", () => {
    const words = said(usage())!;
    expect(limitPlain(words)).toBe("Usage limit reached · refused 14:02 on T-9 · provider gave no reset time / T-9 on hold · no backup");
    expect(words).toMatchObject({
      onHold: true, paused: false, task: "T-9", retry: "Try @w3 again now: resumes T-9",
      next: "New tasks wait until T-9 is reassigned, resumed or cancelled",
    });
    expect(limitPlain(words)).not.toMatch(/pause|countdown|in ~|min\b|cooldown|Reported|scope unknown/i);
  });

  it("dates a stated reset that has passed and a refusal from an earlier day (QM-A25)", () => {
    const words = said(usage({ atMs: clockAt(14, 2, -1), providerResetMs: clockAt(16, 25) }), "w3", clockAt(17, 0))!;
    expect(plain(words.line)).toBe("Usage limit reached · refused Tue 14:02 on T-9 · provider's stated reset 16:25 has passed");
    // The same reset before it has passed, and one on another day.
    expect(plain(said(usage({ providerResetMs: clockAt(16, 25) }))!.line)).toContain("provider resets 16:25");
    expect(plain(said(usage({ providerResetMs: clockAt(9, 30, 2) }))!.line)).toContain("provider resets Fri 09:30");
    // Beyond a week a weekday would be ambiguous: a date, with its year where that differs.
    expect(clockTime(clockAt(9, 5, -20), NOW).text).toBe("24 Dec 2026 09:05");
    expect(clockTime(clockAt(9, 5, -8), NOW).text).toBe("5 Jan 09:05");
    expect(clockTime(Number.NaN, NOW).text).toBe("an unknown time");
  });

  it("says that credit does not reset by itself, and shows a reset only where one was stated", () => {
    const credit = said(usage({ kind: "credit", heading: "Out of credit" }))!;
    expect(plain(credit.line)).toBe("Out of credit · refused 14:02 on T-9 · does not reset by itself");
    // Credit is never given a reset, whatever time came beside it; and a refusal with no time still names its task.
    expect(plain(said(usage({ kind: "credit", heading: "Out of credit", providerResetMs: clockAt(18, 0) }))!.line)).toBe(
      "Out of credit · refused 14:02 on T-9 · does not reset by itself",
    );
    const undated = usage();
    delete undated.atMs;
    expect(plain(said(undated)!.line)).toBe("Usage limit reached · on T-9 · provider gave no reset time");
  });

  it.each<[Coverage, string]>([
    [{ state: "held", why: { reason: "noBackup" } }, "T-9 on hold · no backup"],
    [{ state: "held", why: { reason: "backupLeft" } }, "T-9 on hold · backup left"],
    [{ state: "held", why: { reason: "backupStopped" } }, "T-9 on hold · backup stopped"],
    [{ state: "held", why: { reason: "backupBusy", task: "T-11" } }, "T-9 on hold · backup busy with T-11"],
    [{ state: "held", why: { reason: "backupHeld", hold: "model" } }, "T-9 on hold · backup held: model unavailable"],
    [{ state: "held", why: { reason: "backupHeld", hold: "errors" } }, "T-9 on hold · backup held: repeated errors"],
    [{ state: "held", why: { reason: "backupHeld", hold: "other" } }, "T-9 on hold · backup held: on hold"],
    [{ state: "held", why: { reason: "alreadyMoved" } }, "T-9 on hold · already moved once"],
    [{ state: "held", why: { reason: "alreadySwapped" } }, "T-9 on hold · already swapped"],
    [{ state: "held", why: { reason: "moveNotCommitted", to: "w1-b" } }, "T-9 on hold · move to @w1-b not completed"],
    [{ state: "moving", to: "w1-b" }, "Moving T-9 to @w1-b"],
    [{ state: "blocked", to: "w1-b" }, "Move of T-9 to @w1-b blocked: its terminal did not confirm its stop"],
    [{ state: "moved", to: "w1-b" }, "T-9 now with @w1-b (backup)"],
    [{ state: "moved", to: "w4", by: "chief" }, "T-9 moved to @w4 by @chief"],
    [{ state: "moved", to: "w4", by: "you" }, "T-9 moved to @w4 by you"],
  ])("has one phrase for the coverage %j", (coverage, phrase) => {
    expect(coverageWords(coverage, "T-9")).toBe(phrase);
    expect(said(usage({ coverage }))?.coverage).toBe(phrase);
    // Only a task that stays with its member, not running, is on hold: held, or its move blocked.
    expect(said(usage({ coverage }))?.onHold).toBe(coverage.state === "held" || coverage.state === "blocked");
  });

  it("words a standing seat with no task, a card's short form, and a member the ledger let go of", () => {
    expect(coverageWords({ state: "swapped", runsOn: "lead1-b" }, null)).toBe("Seat now runs its backup's model; the refused runs are on @lead1-b");
    expect(coverageWords({ state: "held", why: { reason: "noBackup" } }, null)).toBe("Its work on hold · no backup");
    expect(coverageWords({ state: "blocked", to: "lead1-b" }, null)).toBe("Move of its work to @lead1-b blocked: its terminal did not confirm its stop");
    expect(coverageWords({ state: "held", why: { reason: "backupBusy", task: "T-11" } }, "T-9", true)).toBe("On hold · backup busy with T-11");
    expect(coverageWords({ state: "moving", to: "w1-b" }, "T-9", true)).toBe("Moving to @w1-b");
    expect(coverageWords({ state: "moved", to: "" }, "T-9")).toBe("T-9 now with a member no longer on the team (backup)");
  });

  it("words the host's next try for the slot, and never works one out or gives a time", () => {
    const next = (kind: LimitView["next"]) => said(usage({ next: kind }))?.next;
    expect(next({ kind: "triesFirst" })).toBe("Its next new task tries @w3 first.");
    expect(next({ kind: "afterTask", task: "T-21", on: "w3-b" })).toBe("Takes new tasks once @w3-b finishes T-21");
    expect(next({ kind: "afterHeld", task: "T-9" })).toBe("New tasks wait until T-9 is reassigned, resumed or cancelled");
    expect(next({ kind: "notRunning" })).toBeNull();
    // A host that omitted it says nothing of the slot.
    expect(limitWords(member({ limit: { ...usage(), next: undefined } as unknown as LimitView }), NOW)?.next).toBeNull();
  });

  it("offers Try again from the facts alone: a held task, a refused seat, a live rate error", () => {
    const retry = (limit: LimitView, name = "w3") => said(limit, name)?.retry;
    expect(retry(usage())).toBe("Try @w3 again now: resumes T-9");
    expect(retry(usage({ coverage: { state: "blocked", to: "w3-b" } }))).toBe("Try @w3 again now: resumes T-9");
    expect(retry(usage({ coverage: { state: "moving", to: "w3-b" } }))).toBeNull();
    expect(retry(usage({ coverage: { state: "moved", to: "w3-b" } }))).toBeNull();
    // A standing seat has no task: its name alone.
    const seat = { ...usage(), next: { kind: "notRunning" } } as LimitView;
    delete seat.task;
    expect(retry(seat, "chief")).toBe("Try @chief again now");
    expect(said(seat, "chief")).toMatchObject({ coverage: "Its work on hold · no backup", onHold: true, task: null });
    expect(plain(said(seat, "chief")!.line)).toBe("Usage limit reached · refused 14:02 · provider gave no reset time");
  });

  it("offers no Try again for a Lead's swapped seat, and keeps it for a later hold already swapped", () => {
    const seat = { ...usage(), next: { kind: "notRunning" } } as LimitView;
    delete seat.task;
    // The swap is done: the seat runs on its backup's model, nothing is held, and nothing waits to be tried.
    const swapped = said({ ...seat, coverage: { state: "swapped", runsOn: "lead1-b" } }, "lead1")!;
    expect(swapped).toMatchObject({
      retry: null, onHold: false, paused: false, task: null,
      coverage: "Seat now runs its backup's model; the refused runs are on @lead1-b",
    });
    expect(plain(swapped.line)).toBe("Usage limit reached · refused 14:02 · provider gave no reset time");
    // A later refusal of the swapped seat is a hold of its own: that one can be tried again.
    expect(said({ ...seat, coverage: { state: "held", why: { reason: "alreadySwapped" } } }, "lead1")).toMatchObject({
      retry: "Try @lead1 again now", onHold: true, coverage: "Its work on hold · already swapped",
    });
    // What the other facts offer is as it was: a blocked seat, and the board's own pause.
    expect(said({ ...seat, coverage: { state: "blocked", to: "lead1-b" } }, "lead1")?.retry).toBe("Try @lead1 again now");
    expect(said({ kind: "model", heading: "Model unavailable", next: { kind: "notRunning" } }, "lead1")?.retry).toBe("Try @lead1 again now: ends its board pause");
  });

  describe("names and words that agree", () => {
    it("shows on Try again the start of its accessible name, the member's own, for a primary, a backup and a seat", () => {
      const seat = { ...usage(), next: { kind: "notRunning" } } as LimitView;
      delete seat.task;
      const model: LimitView = { kind: "model", heading: "Model unavailable", next: { kind: "notRunning" } };
      const rate: LimitView = { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: "w4" } };
      // The member, its facts, the words shown, and what the name adds: every fact that offers a retry.
      const offered: Array<[string, LimitView, string, string]> = [
        ["w3", usage(), "Try @w3 again now", ": resumes T-9"],
        ["w3-b", usage({ coverage: { state: "held", why: { reason: "alreadyMoved" } } }), "Try @w3-b again now", ": resumes T-9"],
        ["w3", usage({ coverage: { state: "blocked", to: "w3-b" } }), "Try @w3 again now", ": resumes T-9"],
        ["w4", rate, "Try @w4 again now", ": resumes T-12"],
        ["w5", model, "Try @w5 again now", ": ends its board pause"],
        ["chief", seat, "Try @chief again now", ""],
        ["lead1", { ...seat, coverage: { state: "held", why: { reason: "alreadySwapped" } } }, "Try @lead1 again now", ""],
      ];
      for (const [name, limit, shown, does] of offered) {
        expect(tryAgainWords(name), name).toBe(shown);
        // The name the spec gives it, unchanged: the words shown, in one piece and in order, then what it does.
        expect(said(limit, name)?.retry, name).toBe(`${shown}${does}`);
      }
      // A backup's words are never in its primary's name, nor a primary's in its backup's: saying either picks one button.
      const names = offered.map(([name, limit]) => [name, said(limit, name)!.retry!] as const);
      for (const [name] of names) {
        expect(names.filter(([, retry]) => retry.includes(tryAgainWords(name))).map(([other]) => other), name).toEqual(names.filter(([other]) => other === name).map(([other]) => other));
      }
    });
  });

  it("words a live rate limit with its task and nothing else: no coverage, reset, hold or pause (QM-A07, QM-A34)", () => {
    const rate = said({ kind: "rate", heading: "Rate limited by provider", task: "T-9", next: { kind: "afterTask", task: "T-9", on: "w3" } })!;
    expect(limitPlain(rate)).toBe("Rate limited by provider on T-9");
    expect(rate).toMatchObject({ coverage: null, onHold: false, paused: false, retry: "Try @w3 again now: resumes T-9", next: "Takes new tasks once @w3 finishes T-9" });
    expect(limitPlain(rate)).not.toMatch(/limit reached|reset|refused|on hold|pause/i);
  });

  it.each([
    ["model", "Model unavailable"], ["errors", "Paused after errors"], ["legacy", "On hold"],
  ] as const)("keeps a %s hold as the board's pause, with the clock time it ends and no words once it has", (kind, heading) => {
    const limit: LimitView = { kind, heading, pauseUntilMs: clockAt(15, 30), next: { kind: "notRunning" } };
    const words = said(limit, "w5")!;
    expect(limitPlain(words)).toBe(`${heading} · Board pause ends 15:30`);
    expect(words).toMatchObject({ paused: true, onHold: false, coverage: null, next: null, task: null, retry: "Try @w5 again now: ends its board pause" });
    expect(said(limit, "w5", clockAt(15, 30))).toBeNull();
    expect(pauseEndsMs(member({ limit }))).toBe(clockAt(15, 30));
    // A usage limit ends at no time the board set, whatever an older field beside it says.
    expect(pauseEndsMs(member({ limit: usage(), cooldownUntilMs: clockAt(16, 0) }))).toBeUndefined();
  });

  it.each([
    ["quota reached; resets in about 70 h 5 min", "On hold"],
    ["quota exhausted", "On hold"],
    ["its quota ran out, and resets in about 40 h 0 min", "On hold"],
    ["quota reached: private harness reply\nsecret", "On hold"],
    ["Fable limit reached · routing pause 60 min · provider reset about 70 h 5 min after refusal", "On hold"],
    ["account quota reached · routing pause 7 min · provider reset about 0 h 7 min after refusal", "On hold"],
    ["account out of credit: private reply", "On hold"],
    ["its model is unavailable or has been moved", "Model unavailable"],
    ["model unavailable or moved", "Model unavailable"],
    ["repeated harness errors", "Paused after errors"],
    ["switched to backup by you", "On hold"],
    ["harness reported an error: private details", "On hold"],
    ["Fable limit reached and more", "On hold"],
    ["some provider said: you are out of everything", "On hold"],
  ])("reads an older host's %j as a heading and a pause only (QM-A26)", (cooldownReason, heading) => {
    const words = limitWords(member({ cooldownReason, cooldownUntilMs: clockAt(15, 14) }), NOW)!;
    expect(limitPlain(words)).toBe(`${heading} · Board pause ends 15:14`);
    expect(words).toMatchObject({ fromFacts: false, paused: true, onHold: false, coverage: null, next: null, task: null, retry: null });
    // No retry or next-task words, no refusal claimed for the member, no reset made from a duration, and none of what the old board stored.
    expect(limitPlain(words)).not.toMatch(/retry|next|tries|resets|refused|scope unknown|Reported|cooldown|routing pause|switched|private|secret|\d h /i);
    expect(limitPlain(limitWords(member({ cooldownReason }), NOW)!)).toBe(heading);
    expect(limitWords(member({ cooldownReason, cooldownUntilMs: NOW }), NOW)).toBeNull();
  });

  it("reads the host's facts before any older field sent beside them", () => {
    const both = member({ name: "w3", limit: usage(), cooldownReason: "quota reached; resets in about 70 h 5 min", cooldownUntilMs: clockAt(16, 0) });
    expect(limitPlain(limitWords(both, NOW)!)).toBe("Usage limit reached · refused 14:02 on T-9 · provider gave no reset time / T-9 on hold · no backup");
  });

  it("does not call a member the board pauses ready, and pauses no one for a usage, credit or rate limit", () => {
    const off = { running: false, paneId: null } as const;
    const older = { ...off, cooldownReason: "quota reached", cooldownUntilMs: NOW + 60_000 };
    expect(memberNow(member({ ...older, off: "ready" }), NOW)).toEqual({ text: "Board pause", lamp: "cooldown" });
    expect(memberNow(member({ ...older, off: "ready" }), NOW + 60_000)).toEqual({ text: "Ready", lamp: "ready" });
    const model: LimitView = { kind: "model", heading: "Model unavailable", pauseUntilMs: NOW + 60_000, next: { kind: "notRunning" } };
    expect(memberNow(member({ ...off, off: "ready", limit: model }), NOW)).toEqual({ text: "Board pause", lamp: "cooldown" });
    // A refusal is a fact, not a rest: its next task tries it.
    expect(memberNow(member({ ...off, off: "ready", limit: usage({ coverage: { state: "moved", to: "w3-b" } }) }), NOW)).toEqual({ text: "Ready", lamp: "ready" });
    expect(memberNow(member({ ...older, off: "paused" }), NOW)).toEqual({ text: "Paused", lamp: "paused" });
    expect(memberNow(member({ ...older, stopped: true, off: "stopped" }), NOW)).toEqual({ text: "Stopped", lamp: "stopped" });
    expect(memberNow(member({ ...older, running: true, paneId: "p1", status: { state: "error", msg: "rate limit" } }), NOW)).toEqual({ text: "Error: rate limit", lamp: "out" });
  });

  it("keeps a task's limit on that task's terminal, and a pause on each of the member's", () => {
    const first = { paneId: "p1", task: "T-1", held: null, status: { state: "working" }, running: true } as const;
    const ninth = { ...first, paneId: "p9", task: "T-9", movingTo: "w3-b" };
    const who = member({ name: "w3", terminals: [first, ninth], limit: usage(), cooldownReason: "quota reached", cooldownUntilMs: NOW + 60_000 });
    expect(limitWords(asTerminal(who, ninth), NOW)?.task).toBe("T-9");
    // Nothing of T-9's is left on T-1's card, not even an older field to be read as a pause.
    expect(limitWords(asTerminal(who, first), NOW)).toBeNull();
    expect(asTerminal(who, first)).not.toHaveProperty("cooldownReason");
    const paused = member({ terminals: [first, ninth], limit: { kind: "errors", heading: "Paused after errors", pauseUntilMs: NOW + 60_000, next: { kind: "notRunning" } } });
    expect(limitWords(asTerminal(paused, first), NOW)?.heading).toBe("Paused after errors");
    expect(limitWords(asTerminal(paused, ninth), NOW)?.heading).toBe("Paused after errors");
    // A move that waits for the turn's end is that terminal's own.
    expect(movingWords(ninth)).toBe("T-9 moves to @w3-b after this turn");
    expect(movingWords(first)).toBeNull();
    expect(movingWords(null)).toBeNull();
  });

  it("says a held task is on hold where its terminal was ended, and promises no start", () => {
    const held = member({ name: "w3", running: false, paneId: null, off: "ended", limit: usage() });
    expect(notRunningWords(held)).toEqual(["On hold.", "T-9 on hold · no backup. Nothing retries it by itself."]);
    const blocked = member({ ...held, limit: usage({ coverage: { state: "blocked", to: "w3-b" } }) });
    expect(notRunningWords(blocked)[1]).toBe("Move of T-9 to @w3-b blocked: its terminal did not confirm its stop. Nothing retries it by itself.");
    // The person's Stop and a paused project keep their own words.
    expect(notRunningWords(member({ ...held, stopped: true, off: "stopped" }))[0]).toBe("Stopped.");
    expect(notRunningWords(member({ ...held, off: "paused" }), true)[0]).toBe("Project paused.");
    expect(notRunningWords(member({ ...held, limit: usage({ coverage: { state: "moved", to: "w3-b" } }), off: "ready" }))[0]).toBe("No active task.");
  });

  it("words each task's move from the host's reply, the asked-for backup apart from who holds it (QM-A19)", () => {
    const move = (over: Partial<MoveView>): MoveView => ({ task: "T-9", to: "w1-b", assignee: "w1", outcome: "blocked", ...over });
    expect(moveWords(move({ outcome: "moved", assignee: "w1-b" }))).toEqual({ tone: "ok", text: "Moved T-9 to @w1-b." });
    expect(moveWords(move({ outcome: "afterTurn" }))).toEqual({ tone: "pending", text: "T-9 moves to @w1-b after this turn; it is with @w1 until then." });
    expect(moveWords(move({ outcome: "blocked", why: "its terminal did not confirm its stop" }))).toEqual({
      tone: "bad", text: "T-9 was not moved to @w1-b (blocked) and is with @w1: its terminal did not confirm its stop.",
    });
    expect(moveWords(move({ outcome: "notEligible", why: "T-9 is not under way" }))).toEqual({
      tone: "bad", text: "T-9 was not moved to @w1-b (not eligible) and is with @w1: T-9 is not under way.",
    });
    expect(moveWords(move({ outcome: "notEligible" })).text).toBe("T-9 was not moved to @w1-b (not eligible) and is with @w1.");
    // Reported moved while the board has it elsewhere: both are said, and it is not a success.
    expect(moveWords(move({ outcome: "moved" }))).toEqual({ tone: "bad", text: "T-9: its move to @w1-b was reported done, and the board has it with @w1." });
    expect(moveWords(move({ outcome: "blocked", assignee: "" })).text).toBe("T-9 was not moved to @w1-b (blocked) and is with no member.");
    // No list: nothing was under way; or an older host, which does not say how each move went.
    expect(movesWords(member({ name: "w1" }), undefined)).toEqual([{ tone: "pending", text: "@w1 has no current task to move." }]);
    expect(movesWords(member({ name: "w1" }), [])).toEqual([{ tone: "pending", text: "@w1 has no current task to move." }]);
    expect(movesWords(member({ name: "w1", cooldownReason: "switched to backup by you" }), undefined)[0]?.text).toBe(
      "@w1's tasks under way move to its backup, each as its terminal comes to rest, or now. This host does not say how each move went.",
    );
    expect(movesWords(member({ name: "w1" }), [move({ outcome: "moved", assignee: "w1-b" }), move({ task: "T-12", outcome: "blocked" })]).map((one) => one.tone)).toEqual(["ok", "bad"]);
  });

  // Try again's result (`QM-09`, `QM-A20`): the member as the window had it when it was pressed,
  // against the member in the host's reply. A running flag in the reply is no restart by itself.
  const started = (shown: MemberView, failed: string | null = null) => ({ reply: "memberStarted", member: shown, failed }) as const;
  const pane = (paneId: string, task: string | null, running = true) => ({ paneId, task, held: null, status: null, running });
  const without = ({ limit: _gone, ...rest }: MemberView): MemberView => rest;
  const STILL_HELD = "Still showing for @w3: Usage limit reached · refused 14:02 on T-9 · provider gave no reset time / T-9 on hold · no backup.";

  it("separates what Try again cleared from what it restarted, and gives a failed start its own reason (QM-A20)", () => {
    // Its held task's terminal has ended: pane p9 keeps its last screen.
    const held = member({ name: "w3", running: false, paneId: "p9", terminals: [pane("p9", "T-9", false)], limit: usage() });
    // A clean start: the hold is gone from the reply, and its task runs in a new pane.
    expect(triedAgainWords(held, started(member({ name: "w3", running: true, paneId: "p10", terminals: [pane("p10", "T-9")] })), NOW)).toEqual([
      { tone: "ok", text: "Hold cleared: T-9." }, { tone: "ok", text: "T-9 restarted on @w3." },
    ]);
    // An unconfirmed stop and a failed launch each keep the host's own reason. With `failed` set the
    // task stays held: nothing is cleared or restarted, and the hold is still said.
    expect(triedAgainWords(held, started(held, "T-9: its terminal did not confirm its stop"), NOW)).toEqual([
      { tone: "bad", text: "@w3 failed to start: T-9: its terminal did not confirm its stop" }, { tone: "pending", text: STILL_HELD },
    ]);
    expect(triedAgainWords(held, started(held, "T-9: no such folder"), NOW)).toEqual([
      { tone: "bad", text: "@w3 failed to start: T-9: no such folder" }, { tone: "pending", text: STILL_HELD },
    ]);
    // Cleared, with no terminal shown running: said as cleared, and no restart is claimed.
    expect(triedAgainWords(held, started(without(held)), NOW)).toEqual([
      { tone: "ok", text: "Hold cleared: T-9." }, { tone: "pending", text: "The board's reply shows no terminal running for T-9 on @w3." },
    ]);
    // Neither cleared nor running: no success of any kind.
    expect(triedAgainWords(held, started(held), NOW)).toEqual([
      { tone: "pending", text: "The board's reply shows no terminal running for T-9 on @w3." }, { tone: "pending", text: STILL_HELD },
    ]);
    // A pause cleared is only that, whether or not a task's terminal ran throughout.
    const pauseLimit: LimitView = { kind: "model", heading: "Model unavailable", pauseUntilMs: NOW + 60_000, next: { kind: "notRunning" } };
    const paused = member({ name: "w5", running: true, paneId: "p3", terminals: [pane("p3", "T-3")], limit: pauseLimit });
    expect(triedAgainWords(paused, started(without(paused)), NOW)).toEqual([{ tone: "ok", text: "Board pause ended for @w5." }]);
    expect(triedAgainWords(member({ name: "w5", limit: pauseLimit }), started(member({ name: "w5", running: false, paneId: null })), NOW)).toEqual([
      { tone: "ok", text: "Board pause ended for @w5." },
    ]);
    // A cleared pause with a failed start: both, each as it is.
    expect(triedAgainWords(paused, started(without(paused), "T-3: no such folder"), NOW)).toEqual([
      { tone: "ok", text: "Board pause ended for @w5." }, { tone: "bad", text: "@w5 failed to start: T-3: no such folder" },
    ]);
    // Nothing known of the member before, and nothing in the reply: only that it was asked.
    expect(triedAgainWords(null, started(member({ name: "w3", running: false })), NOW)).toEqual([{ tone: "pending", text: "Asked the board to try @w3 again." }]);
    // Nothing known of it before: a running terminal in the reply is no evidence of a start.
    expect(triedAgainWords(null, started(member({ name: "w3", running: true, paneId: "p9", terminals: [pane("p9", "T-9")] })), NOW)).toEqual([
      { tone: "pending", text: "Asked the board to try @w3 again." },
    ]);
  });

  it("claims a restart only where the reply shows a new running terminal for the task or seat tried (QM-A20)", () => {
    const rate: LimitView = { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: "w4" } };
    const STILL_RATE = "Still showing for @w4: Rate limited by provider on T-12.";
    const SAME = "T-12 was already running on @w4: the board's reply shows no new start.";
    // A live rate error: its task's terminal ran before, in pane p12.
    const live = member({ name: "w4", running: true, paneId: "p12", terminals: [pane("p12", "T-12")], limit: rate });
    // The same pane and the same fact: nothing was cleared and nothing restarted.
    expect(triedAgainWords(live, started(live), NOW)).toEqual([{ tone: "pending", text: SAME }, { tone: "pending", text: STILL_RATE }]);
    // The fact is gone and the pane is the same one: cleared, and still no restart.
    expect(triedAgainWords(live, started(without(live)), NOW)).toEqual([
      { tone: "ok", text: "Cleared for @w4: Rate limited by provider." }, { tone: "pending", text: SAME },
    ]);
    // A new pane for that task is a restart, whether or not the fact is still recorded.
    const anew = { ...live, paneId: "p13", terminals: [pane("p13", "T-12")] };
    expect(triedAgainWords(live, started(anew), NOW)).toEqual([{ tone: "ok", text: "T-12 restarted on @w4." }, { tone: "pending", text: STILL_RATE }]);
    expect(triedAgainWords(live, started(without(anew)), NOW)).toEqual([
      { tone: "ok", text: "Cleared for @w4: Rate limited by provider." }, { tone: "ok", text: "T-12 restarted on @w4." },
    ]);
    // Another task's new pane is not this task's restart.
    expect(triedAgainWords(live, started({ ...live, terminals: [pane("p12", "T-12"), pane("p14", "T-13")] }), NOW)).toEqual([
      { tone: "pending", text: SAME }, { tone: "pending", text: STILL_RATE },
    ]);
    // A restart and a failure of another of its terminals: each is said, neither hides the other.
    expect(triedAgainWords(live, started(anew, "T-13: no such folder"), NOW)).toEqual([
      { tone: "ok", text: "T-12 restarted on @w4." }, { tone: "bad", text: "@w4 failed to start: T-13: no such folder" }, { tone: "pending", text: STILL_RATE },
    ]);

    // A standing member is named by itself, with no task: its own terminal is the one compared.
    const seatLimit = { ...usage(), next: { kind: "notRunning" } } as LimitView;
    delete seatLimit.task;
    const STILL_SEAT = "Still showing for @chief: Usage limit reached · refused 14:02 · provider gave no reset time / Its work on hold · no backup.";
    const SAME_SEAT = "@chief was already running: the board's reply shows no new start.";
    const chief = member({ name: "chief", role: "chief", tier: null, running: true, paneId: "pc", terminals: [pane("pc", null)], limit: seatLimit });
    expect(triedAgainWords(chief, started(chief), NOW)).toEqual([{ tone: "pending", text: SAME_SEAT }, { tone: "pending", text: STILL_SEAT }]);
    expect(triedAgainWords(chief, started(without(chief)), NOW)).toEqual([{ tone: "ok", text: "Hold cleared: @chief." }, { tone: "pending", text: SAME_SEAT }]);
    expect(triedAgainWords(chief, started({ ...without(chief), paneId: "pd", terminals: [pane("pd", null)] }), NOW)).toEqual([
      { tone: "ok", text: "Hold cleared: @chief." }, { tone: "ok", text: "@chief restarted." },
    ]);
    // Its terminal had ended and the reply shows it running in a new pane.
    const ended = { ...chief, running: false, terminals: [pane("pc", null, false)] };
    expect(triedAgainWords(ended, started({ ...without(chief), paneId: "pd", terminals: [pane("pd", null)] }), NOW)).toEqual([
      { tone: "ok", text: "Hold cleared: @chief." }, { tone: "ok", text: "@chief restarted." },
    ]);
    // A reply that only says "running", with no pane to tell one terminal from another, proves no start.
    expect(triedAgainWords({ ...chief, paneId: null, terminals: [] }, started({ ...without(chief), paneId: null, terminals: [] }), NOW)).toEqual([
      { tone: "ok", text: "Hold cleared: @chief." }, { tone: "pending", text: SAME_SEAT },
    ]);
    expect(triedAgainWords(chief, started(chief, "its terminal did not confirm its stop"), NOW)).toEqual([
      { tone: "bad", text: "@chief failed to start: its terminal did not confirm its stop" }, { tone: "pending", text: STILL_SEAT },
    ]);
  });

  it("words a Lead's switch to backup from the member the host replied with: waiting or done, and never \"switched\"", () => {
    const lead = (over: Partial<MemberView> = {}) => member({ name: "lead1", role: "lead", tier: null, harness: "codex", model: "gpt-5.6", modelName: "GPT-5.6", effort: "high", ...over });
    // Put off to the turn's end: the reply's own target, as the host wrote it.
    expect(seatSwitchWords(lead({ harness: "pi", model: "luna", modelName: null, effort: null, switchingTo: "codex (gpt-5.6 · high)" }))).toEqual({
      tone: "pending", text: "@lead1 changes to its backup's codex (gpt-5.6 · high) after its current turn.",
    });
    // Done: what the reply shows the member on now.
    expect(seatSwitchWords(lead())).toEqual({ tone: "ok", text: "@lead1 is now on its backup's Codex · GPT-5.6 · high." });
    // Done, with its terminal still as it was started: said as set, with when it takes effect, and no launch is promised.
    expect(seatSwitchWords(lead({ startedOn: "pi (luna)" }))).toEqual({
      tone: "pending", text: "@lead1 is set to its backup's Codex · GPT-5.6 · high (from next start).",
    });
    expect(seatSwitchWords(lead({ startedOn: "pi (luna)", restartsAtRest: true }))).toEqual({
      tone: "pending", text: "@lead1 is set to its backup's Codex · GPT-5.6 · high (restarts after turn).",
    });
    for (const one of [lead(), lead({ switchingTo: "codex (gpt-5.6 · high)" }), lead({ startedOn: "pi (luna)" })]) {
      expect(seatSwitchWords(one).text).not.toMatch(/switched/i);
    }
  });

  it("words the refused attempt a task carries: its origin on a moved task, its hold on a held one (QM-A22)", () => {
    const task = (over: Partial<TaskView>): TaskView => ({
      id: "T-21", title: "t", brief: "", state: "working", assignee: "fe2-b", result: null, changedAtMs: 0, checked: null, routed: null, ...over,
    });
    const refusal = (coverage: Coverage) => ({ member: "fe2", heading: "Fable limit reached", atMs: clockAt(13, 5), coverage });
    const moved = taskRefusalWords(task({ refusal: refusal({ state: "moved", to: "fe2-b" }) }), NOW)!;
    expect(plain(moved.card)).toBe("from @fe2 · Fable limit reached 13:05");
    expect(moved.detail.map(plain)).toEqual(["Fable limit reached · refused 13:05 on @fe2", "T-21 now with @fe2-b (backup)"]);
    expect(moved).toMatchObject({ onHold: false, canGive: false });
    // A move someone asked for says who, in the same words as `cf4` (`task_refusal_words`).
    const given = taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "moved", to: "w4", by: "you" }) }), NOW)!;
    expect(plain(given.card)).toBe("from @fe2 · Fable limit reached 13:05 · moved by you");
    expect(given.detail.map(plain)).toEqual(["Fable limit reached · refused 13:05 on @fe2", "T-21 moved to @w4 by you"]);
    expect(plain(taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "moved", to: "w4", by: "chief" }) }), NOW)!.card)).toBe(
      "from @fe2 · Fable limit reached 13:05 · moved by @chief",
    );
    // The host's own word decides, never who has the task: a hold it still records reads as a hold.
    expect(taskRefusalWords(task({ assignee: "w4", refusal: refusal({ state: "held", why: { reason: "noBackup" } }) }), NOW)).toMatchObject({ onHold: true, canGive: true });
    const held = taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "held", why: { reason: "noBackup" } }) }), NOW)!;
    expect(plain(held.card)).toBe("On hold · no backup");
    expect(held).toMatchObject({ onHold: true, canGive: true });
    expect(taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "blocked", to: "fe2-b" }) }), NOW)).toMatchObject({ onHold: true, canGive: true });
    expect(taskRefusalWords(task({ assignee: "fe2", refusal: refusal({ state: "moving", to: "fe2-b" }) }), NOW)).toMatchObject({ onHold: false, canGive: false });
    expect(plain(taskRefusalWords(task({ refusal: { ...refusal({ state: "moved", to: "fe2-b" }), atMs: clockAt(13, 5, -1) } }), NOW)!.card)).toBe("from @fe2 · Fable limit reached Tue 13:05");
    // A task that is over is not on hold, and cannot be given: only its record is kept.
    for (const state of ["cancelled", "finished", "checked"] as const) {
      expect(taskRefusalWords(task({ state, assignee: "fe2", refusal: refusal({ state: "held", why: { reason: "noBackup" } }) }), NOW)).toMatchObject({ onHold: false, canGive: false });
    }
    // An older host sends none, and a rate limit never puts one on its task.
    expect(taskRefusalWords(task({}), NOW)).toBeNull();
  });

  it("names each member a slot's wait rests on by that member's own heading, one to a line", () => {
    const lined = (over: Partial<TaskView> = {}): TaskView => ({
      id: "T-5", title: "t", brief: "", state: "lined", assignee: null, result: null, changedAtMs: 0, checked: null,
      routed: { role: "frontend", tier: "standard", asked: null }, slotWait: { reason: "resting", member: "fe2, fe3", until_ms: clockAt(15, 40) }, ...over,
    });
    const fe2 = member({ name: "fe2", limit: { kind: "model", heading: "Model unavailable", pauseUntilMs: clockAt(15, 40), next: { kind: "notRunning" } } });
    const fe3 = member({ name: "fe3", model: "small" });
    expect(restingCardWords(lined(), [fe2, fe3], NOW)).toBe("@fe2 · Model unavailable\n@fe3 · Board pause");
    expect(restingCardWords(lined({ assignee: "fe2", routed: null, slotWait: { reason: "resting", member: "fe2" } }), [fe2], NOW)).toBe("Model unavailable");
    expect(restingSlotWords(lined(), [fe2, fe3], NOW)?.map(plain)).toEqual(["@fe2", "Model unavailable", "@fe3 · small", "Board pause", "Board pause ends 15:40"]);
    // Once the member's own pause is over, the wait no longer names it.
    expect(restingCardWords(lined(), [fe2, fe3], clockAt(15, 40))).toBeNull();
    expect(restingCardWords(lined({ slotWait: { reason: "busy", member: "fe2", holding: ["T-1"] } }), [fe2], NOW)).toBeNull();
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

  it("reads a route kept as advisor as the architects', whichever way the host sends it", () => {
    const words = "Queued for complex architect";
    expect(stateWords(task({ routed: { role: "architect", tier: "complex", asked: null } }))).toBe(words);
    expect(stateWords(task({ routed: { role: "advisor", tier: "complex", asked: null } }))).toBe(words);
    expect(stateWords(task({ routed: { role: "architect", tier: "complex", asked: null, storedRole: "advisor" } }))).toBe(words);
  });

  it("says a task held back by the Architect / Advisor rules conflict is held, in words that hold no rule text", () => {
    const held = task({ routed: { role: "architect", tier: "standard", asked: null }, slotWait: { reason: "rulesConflict" } });
    expect(heldByRulesConflict(held)).toBe(true);
    expect(slotWaitCardWords(held, [], 0)).toBe(RULES_CONFLICT_CARD);
    expect(RULES_CONFLICT_CARD).toBe("Held · Architect / Advisor rules conflict");
    expect(RULES_CONFLICT_DETAIL).toBe(
      "Held in line: the Architect / Advisor global rules on this host conflict. Choose which to keep in Settings → Global rules, and this task is given out.",
    );
    // Only a task still in line is held by it: given out, or over, it says nothing of the kind.
    for (const state of ["working", "done", "finished", "cancelled"] as const) {
      expect(heldByRulesConflict({ ...held, state })).toBe(false);
    }
    // Every other wait keeps its own words, and most have none on the card.
    const others: SlotWait[] = [{ reason: "empty" }, { reason: "busy", member: "ar1", holding: ["T-1"] }, { reason: "stopped", member: "ar1" }];
    for (const slotWait of others) {
      expect(heldByRulesConflict({ ...held, slotWait })).toBe(false);
      expect(slotWaitCardWords({ ...held, slotWait }, [], 0)).toBeNull();
    }
    expect(heldByRulesConflict(task({}))).toBe(false);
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

describe("how long a task has been in its state", () => {
  // Wednesday 13 January 2027, 15:00, on this computer's clock.
  const clockAt = (hour: number, minute: number, days = 0) => new Date(2027, 0, 13 + days, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  const SEC = 1_000;
  const MIN = 60 * SEC;
  const HOUR = 60 * MIN;
  const DAY = 24 * HOUR;
  const task = (over: Partial<TaskView>): TaskView => ({ id: "T-4", title: "t", brief: "", state: "working", assignee: "w1", result: null, changedAtMs: NOW, checked: null, routed: null, ...over });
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
    expect(tip({ state: "reopened", changedAtMs: clockAt(9, 30, -20) })).toBe("Reopened since 24 Dec 2026 09:30");
    expect((["backlog", "queued", "waiting", "done"] as const).map((state) => tip({ state, changedAtMs: clockAt(14, 46) }))).toEqual([
      "Backlog since 14:46", "Queued since 14:46", "Waiting since 14:46", "Done since 14:46",
    ]);
  });

  it("says none of a finished, checked or cancelled task, nor of one whose time the host has not set", () => {
    for (const state of ["finished", "checked", "cancelled"] as const) {
      expect([state, taskAge(task({ state, changedAtMs: NOW - HOUR }), NOW)]).toEqual([state, null]);
    }
    expect(taskAge(task({ changedAtMs: 0 }), NOW)).toBeNull();
    for (const state of ["backlog", "lined", "queued", "working", "waiting", "done", "reopened"] as const) {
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
        pendingSwitch: { to: "pi (openai/luna)", skipHistory: false, swap: false, waitingOn: "working" },
      }),
    ).toBe("Switching to pi (openai/luna) after this turn — working");
    expect(
      pendingSwitchWords({
        switchingTo: null,
        pendingSwitch: { to: "claude (opus)", skipHistory: true, swap: false },
      }),
    ).toBe("Switching to claude (opus) after this turn");
  });

  it("formats every SwitchStart variant honestly with matching tones", () => {
    const chief = member({ name: "chief", role: "chief", tier: null, harness: "pi", model: "openai/luna", modelName: "openai/luna", effort: "low" });
    expect(
      switchOutcomeWords(
        { ...chief, switchingTo: "pi (openai/luna)", pendingSwitch: { to: "pi (openai/luna)", skipHistory: false, swap: false, waitingOn: "working" } },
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
