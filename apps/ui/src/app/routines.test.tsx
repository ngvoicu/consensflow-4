// @vitest-environment jsdom
// A project's routines in the window: the button in the bar, the list and its acts, the form with
// its preview, the history, and the report of a run, from there and from the Inbox.

import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardReply } from "../bindings/BoardReply";
import type { BoardView } from "../bindings/BoardView";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProjectView } from "../bindings/ProjectView";
import type { RoutineRunView } from "../bindings/RoutineRunView";
import type { RoutineSpec } from "../bindings/RoutineSpec";
import type { RoutineView } from "../bindings/RoutineView";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { RoutinesDialog } from "./ProjectDialogs";
import { draftOfRoutine, isOnDemand, missingIn, newDraft, nextRunWords, ON_DEMAND_SCHEDULE, reportedRound, routineDraftId, scheduleOf, scheduleWords, specOfRoutine, timeIn } from "./routines";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

const HERE = "Europe/Bucharest";
const spec = (more: Partial<RoutineSpec> = {}): RoutineSpec => ({
  name: "Morning check",
  prompt: "What needs a look?",
  members: ["c1"],
  coordinated: false,
  schedule: { days: ["monday"], times: ["09:00"], timezone: HERE },
  timeoutMinutes: 45,
  enabled: true,
  ...more,
});
const onDemand = (more: Partial<RoutineSpec> = {}) => spec({ schedule: ON_DEMAND_SCHEDULE, enabled: false, ...more });
const run = (id: number, more: Partial<RoutineRunView> = {}): RoutineRunView => ({ id, slotAtMs: id * 60_000, startedAtMs: id * 60_000, state: "done", asked: 1, answered: 1, round: id, ...more });
const routine = (id: number, more: Partial<RoutineView> = {}): RoutineView => ({ id, routine: spec(), autoPaused: false, running: false, ...more });
const project = (more: Partial<ProjectView> = {}): ProjectView => ({ slug: "p", name: "Proj", dir: `/${more.slug ?? "p"}`, description: null, paused: false, ...more });
const member = (name: string, more: Partial<MemberView> = {}): MemberView => ({
  name, role: "counsel", harness: "claude", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null,
  unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null,
  availability: { state: "available" as const }, tier: null, terminals: [], ...more,
});
const COORDINATOR = member("coordinator", { isConsensusCoordinator: true });
const round = (number: number, more: Partial<ConsensusRoundView> = {}): ConsensusRoundView => ({
  number, title: "Morning check", question: "What needs a look?", context: "", version: 1, state: "closed", followupCount: 0, createdAtMs: 1, updatedAtMs: 1, participants: [],
  entries: [{ member: "c1", kind: "position", version: 1, body: "Look at **the lists**.", createdAtMs: 2 }],
  ...more,
});

/** A host with one project's routines. `answers` replaces what it says to a call. */
function host(given: { routines?: RoutineView[]; runs?: RoutineRunView[]; rounds?: ConsensusRoundView[]; members?: MemberView[]; projects?: ProjectView[]; attention?: number; inbox?: MessageView[] } = {}) {
  const now = { routines: [routine(1)], runs: [] as RoutineRunView[], rounds: [] as ConsensusRoundView[], members: [member("c1")], projects: [project()], attention: 0, inbox: [] as MessageView[], ...given };
  const calls: BoardCall[] = [];
  const answers: Partial<Record<BoardCall["call"], (call: BoardCall) => HostResponse | Promise<HostResponse>>> = {};
  const listeners = new Set<(event: HostEvent) => void>();
  let change = 1;
  const said = (reply: BoardReply): HostResponse => ({ kind: "board", reply });
  const set = (id: number, more: Partial<RoutineView>): HostResponse => {
    now.routines = now.routines.map((one) => (one.id === id ? { ...one, ...more } : one));
    return said({ reply: "routine", routine: now.routines.find((one) => one.id === id)! });
  };
  const state: LinkState = {
    kind: "connected", hostVersion: "test", since: 1,
    host: { hostId: "h1", bootId: "b1", os: "macos", arch: "aarch64", hostname: "h", homeDir: "/", pathSep: "/", capabilities: ["update-readiness", "member-mcp"] },
  };
  const link: Link = {
    state: () => state,
    onState: () => () => undefined,
    onEvent: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async request(req) {
      if (req.op === "hostCapabilitiesGet") {
        return { kind: "hostCapabilities", view: { settings: { browserUse: "consensflow", computerUse: "native", revision: 1 }, nativeMemoryEnabled: false, rows: [], hostPlatform: "macos", isHeadless: false, authBrowserSupported: true } };
      }
      if (req.op !== "board") return { kind: "ok" };
      const { call } = req;
      calls.push(call);
      const own = answers[call.call];
      if (own) return own(call);
      switch (call.call) {
        case "projectList":
          return said({ reply: "projects", projects: now.projects });
        case "show": {
          const of = now.projects.find((one) => one.slug === req.project);
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const board: BoardView = { project: of, change, unreadForYou: now.inbox.length, defaultTeamDiffering: [], tasks: [], members: [member("chief", { role: "chief" }), ...now.members], routinesAttention: now.attention };
          return said({ reply: "board", board });
        }
        case "inbox":
          return said({ reply: "inbox", messages: now.inbox } as BoardReply);
        case "routineList":
          return said({ reply: "routines", routines: now.routines });
        case "routinePreview":
          // Sat 2 January 2027, 15:00 UTC.
          return said({ reply: "routinePreview", next_at_ms: [Date.UTC(2027, 0, 2, 15)] });
        case "routineRuns": {
          const below = now.runs.filter((one) => call.before === undefined || one.id < call.before);
          return said({ reply: "routineRuns", runs: below.slice(0, call.limit), has_more: below.length > (call.limit ?? 20) });
        }
        case "routineSetEnabled":
          return set(call.id, { routine: spec({ enabled: call.enabled }) });
        case "routineRemove":
          now.routines = now.routines.filter((one) => one.id !== call.id);
          return said({ reply: "routineRemoved", id: call.id });
        case "routineSave": {
          if (call.id !== undefined) return set(call.id, { routine: call.routine });
          const made = routine(9, { routine: call.routine });
          now.routines = [...now.routines, made];
          return said({ reply: "routine", routine: made });
        }
        case "consensusShow": {
          const found = now.rounds.find((one) => one.number === call.round);
          return found ? said({ reply: "consensusRound", round: found }) : { kind: "error", code: "refused", message: `no round ${call.round}` };
        }
        default:
          return { kind: "ok" };
      }
    },
  };
  return {
    link, now, answers, set,
    asked: <C extends BoardCall["call"]>(name: C) => calls.filter((one): one is Extract<BoardCall, { call: C }> => one.call === name),
    async changed() {
      change += 1;
      await act(async () => {
        for (const listener of listeners) listener({ event: "boardChanged", project: "p", change, listed: true });
      });
      await flush();
    },
  };
}

let root: Root | null = null;
const flush = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
/** Long enough for the preview to be asked for and drawn. */
const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 260)); });
async function mount(ui: ReactElement) {
  root ??= createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root?.render(ui));
  await flush();
}
const onClose = vi.fn();
/** The dialog alone, on the first project of `at`. */
const dialogOf = (at: ReturnType<typeof host>, more: { change?: number; initialRound?: number; initialRoutineId?: number } = {}) => (
  <RoutinesDialog bridge={at.link} project={at.now.projects[0]!} members={at.now.members} change={1} onClose={onClose} {...more} />
);

const HERE_ZONE = Intl.DateTimeFormat.prototype.resolvedOptions;
beforeEach(() => {
  // The person's own computer is in Bucharest, wherever the tests run.
  vi.spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions").mockImplementation(function (this: Intl.DateTimeFormat) {
    return { ...HERE_ZONE.call(this), timeZone: HERE };
  });
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  onClose.mockClear();
  document.body.replaceChildren();
  localStorage.clear();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

const all = <T extends Element = HTMLElement>(selector: string) => [...document.querySelectorAll<T>(selector)];
const one = <T extends Element = HTMLElement>(selector: string) => document.querySelector<T>(selector);
/** A button by its name, as it is read out. */
const button = (name: string) => all<HTMLButtonElement>("button").find((each) => (each.getAttribute("aria-label") ?? each.textContent?.trim()) === name);
const title = () => one("#routines-title")?.textContent;
const text = () => one("dialog")?.textContent ?? "";
const checkbox = (words: string) => all<HTMLInputElement>("input[type=checkbox]").find((each) => (each.getAttribute("aria-label") ?? each.closest("label")?.textContent)?.includes(words))!;
async function press(target: HTMLElement | null | undefined) {
  if (!target) throw new Error("nothing to press");
  await act(async () => target.click());
  await flush();
}
async function type(field: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) {
  const kind = Object.getPrototypeOf(field) as object;
  await act(async () => {
    Object.getOwnPropertyDescriptor(kind, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

describe("the words of a routine", () => {
  it("tells its days by the name of the group they make, else each, in the week's order", () => {
    const at = (days: RoutineSpec["schedule"]["days"], times = ["09:00"]) => scheduleWords({ days, times, timezone: "UTC" });
    expect(at(["friday", "monday", "tuesday", "wednesday", "thursday"], ["09:00", "17:30"])).toBe("Weekdays at 09:00 and 17:30, UTC");
    expect(at(["sunday", "saturday"])).toBe("Weekends at 09:00, UTC");
    expect(at(["wednesday", "monday"])).toBe("Mon and Wed at 09:00, UTC");
    expect(scheduleWords(ON_DEMAND_SCHEDULE)).toBe("On demand");
  });

  it("tells an instant by a zone's clock, and by this computer's too where that reads otherwise", () => {
    const ms = Date.UTC(2027, 0, 2, 15);
    expect(timeIn(ms, "America/New_York")).toBe("Sat 2 Jan, 10:00");
    expect(nextRunWords(ms, "America/New_York")).toBe("Sat 2 Jan, 10:00 (Sat 2 Jan, 17:00 your time)");
    expect(nextRunWords(ms, HERE)).toBe("Sat 2 Jan, 17:00");
  });

  it("finds the round of a report only in the first line the board writes", () => {
    expect(reportedRound('Routine "Morning "check"", round 127: the report\n\n@c1:\nfine')).toBe(127);
    expect(reportedRound('Routine "a", round 3: the synthesis')).toBe(3);
    expect(reportedRound('Routine "a", round 4: nobody replied\n\nNo reply from @c1.')).toBe(4);
    expect(reportedRound('Routine "a" was turned off.')).toBeNull();
    expect(reportedRound('See:\nRoutine "a", round 4: the report')).toBeNull();
  });

  it.each([
    { kind: "scheduled", stands: "off until you turn it on" },
    { kind: "on-demand", stands: "on demand, runs only when you press Run now" },
  ])("finds the routine of a draft of a $kind one only in the first line the board writes", ({ stands }) => {
    const first = `Routine draft "Morning "check"" (#12) from @c1: ${stands}.`;
    expect(routineDraftId(first)).toBe(12);
    expect(routineDraftId(`${first}\n\n- Runs: Mon 09:00 (UTC)`)).toBe(12);
    // A name may read like the rest of the line: the number is the one the board wrote after it.
    expect(routineDraftId(`Routine draft "a" (#1) from @b: off" (#2) from @c1: ${stands}.`)).toBe(2);
    expect(routineDraftId(`See:\n${first}`)).toBeNull();
    expect(routineDraftId(`> ${first}`)).toBeNull();
    expect(routineDraftId(`${first} Or not.`)).toBeNull();
    expect(routineDraftId('Routine "Morning check", round 12: the report')).toBeNull();
    expect(reportedRound(first)).toBeNull();
  });

  it("is saved in order, each time once, and coordinated only where that can be", () => {
    expect(scheduleOf({ days: ["sunday", "monday"], times: ["17:00", "", "09:00", "17:00"], timezone: "UTC" })).toEqual({ days: ["monday", "sunday"], times: ["09:00", "17:00"], timezone: "UTC" });
    const { timeoutMinutes: _, ...draft } = spec({ members: ["c1", "c2"], coordinated: true });
    const written = { ...draft, timeout: "45", onDemand: false };
    expect(specOfRoutine(written, true).coordinated).toBe(true);
    expect(specOfRoutine(written, false).coordinated).toBe(false);
    expect(specOfRoutine({ ...written, members: ["c1"] }, true).coordinated).toBe(false);
  });

  it("is on demand only with no part of a schedule, and is then saved off, whatever is set for later", () => {
    expect(isOnDemand({ days: [], times: [], timezone: " " })).toBe(true);
    for (const part of [{ days: ["monday"] }, { times: ["09:00"] }, { timezone: "UTC" }] satisfies Partial<RoutineSpec["schedule"]>[]) {
      expect(isOnDemand({ ...ON_DEMAND_SCHEDULE, ...part })).toBe(false);
    }
    expect(specOfRoutine({ ...newDraft(["c1"]), onDemand: true }, false)).toMatchObject({ schedule: ON_DEMAND_SCHEDULE, enabled: false });
    const draft = draftOfRoutine(onDemand(), ["c1"]);
    expect(specOfRoutine(draft, false)).toEqual(onDemand());
    expect(specOfRoutine({ ...draft, onDemand: false }, false)).toMatchObject({
      schedule: { days: ["monday", "tuesday", "wednesday", "thursday", "friday"], times: ["09:00"], timezone: HERE },
      enabled: true,
    });
  });

  it("says the first thing that is missing", () => {
    expect(missingIn(spec())).toBeNull();
    expect(missingIn(spec({ name: "", prompt: "" }))).toBe("Give the routine a name.");
    expect(missingIn(spec({ members: [] }))).toBe("Choose at least one Counsel.");
    expect(missingIn(spec({ schedule: { days: [], times: [], timezone: "UTC" } }))).toBe("Choose at least one day.");
    expect(missingIn(onDemand())).toBeNull();
    expect(missingIn(onDemand({ name: "" }))).toBe("Give the routine a name.");
    expect(missingIn(onDemand({ prompt: "" }))).toBe("Say what the routine asks.");
    expect(missingIn(onDemand({ members: [] }))).toBe("Choose at least one Counsel.");
    expect(missingIn(onDemand({ timeoutMinutes: 4 }))).toBe("Set a timeout of 5 to 240 whole minutes.");
    for (const timeoutMinutes of [4, 241, 5.5]) expect(missingIn(spec({ timeoutMinutes }))).toBe("Set a timeout of 5 to 240 whole minutes.");
  });
});

describe("the bar's Routines button", () => {
  const names = () => all<HTMLButtonElement>(".command-bar > button").map((each) => each.getAttribute("aria-label") ?? each.textContent);

  it("stands between Memory and Settings", async () => {
    await mount(<App link={host().link} />);
    const at = names().indexOf("Routines");
    expect(names().slice(at - 1, at + 2)).toEqual(["Memory", "Routines", "Settings"]);
    expect(button("Routines")?.title).toBe("Routines");
  });

  it("counts those to look at, and shows no count for none", async () => {
    const at = host();
    await mount(<App link={at.link} />);
    expect(one(".bar-routines")?.textContent).toBe("Routines");
    expect(one(".bar-routines")?.dataset.waiting).toBeUndefined();
    at.now.attention = 2;
    await at.changed();
    expect(one(".bar-routines")?.textContent).toBe("Routines(2)");
    expect(one(".bar-routines")?.getAttribute("aria-label")).toBe("Routines, 2 to look at");
    expect(one(".bar-routines")?.dataset.waiting).toBe("true");
    expect(one(".bar-routines")?.title).toBe("2 routines need attention");
    at.now.attention = 1;
    await at.changed();
    expect(one(".bar-routines")?.title).toBe("1 routine needs attention");
  });

  it("opens the project's routines, which close with the project they are of", async () => {
    const at = host({ projects: [project(), project({ slug: "q", name: "Other" })] });
    await mount(<App link={at.link} />);
    await press(button("Routines"));
    expect(title()).toBe("Routines");
    expect(one(".routines-of")?.textContent).toBe("Proj");
    at.now.projects = at.now.projects.slice(1);
    await at.changed();
    expect(one(".session-id h1")?.textContent).toBe("Other");
    expect(title()).toBeUndefined();
  });
});

describe("the list of routines", () => {
  it("turns a routine off and on with one press, and says a refusal beside it", async () => {
    const at = host();
    await mount(dialogOf(at));
    const on = () => checkbox("Run Morning check on its schedule");
    expect([on().checked, on().getAttribute("role")]).toEqual([true, "switch"]);
    await press(on());
    expect(at.asked("routineSetEnabled")).toEqual([{ call: "routineSetEnabled", id: 1, enabled: false }]);
    expect(on().checked).toBe(false);
    expect(one(".routine-when")?.textContent).toContain("Off: runs only when you press Run now");
    at.answers.routineSetEnabled = () => ({ kind: "error", code: "refused", message: "the routine cannot be on" });
    await press(on());
    expect(on().checked).toBe(false);
    expect(one(".routine [role=alert]")?.textContent).toBe("the routine cannot be on");
  });

  it("runs one that is off, and says why the run was skipped", async () => {
    const at = host({ routines: [routine(1, { routine: spec({ enabled: false }) })] });
    at.answers.routineRunNow = () => at.set(1, { lastRun: { id: 5, startedAtMs: 1, endedAtMs: 1, state: "skipped", asked: 0, answered: 0, note: "@c1 is not asked: it is at a usage limit." } });
    await mount(dialogOf(at));
    expect(text()).toContain("Not run yet.");
    expect(button("Run Morning check now")?.disabled).toBe(false);
    await press(button("Run Morning check now"));
    expect(at.asked("routineRunNow")).toEqual([{ call: "routineRunNow", id: 1 }]);
    const last = one(".routine-run")!;
    expect(last.dataset.state).toBe("skipped");
    expect(last.textContent).toContain("Skipped");
    expect(last.textContent).toContain("started by hand");
    expect(last.textContent).toContain("@c1 is not asked: it is at a usage limit.");
    // Nobody was asked: there is no report to open.
    expect(last.querySelector("button")).toBeNull();
  });

  it("tells one the board turned off from one that only could not run now", async () => {
    const problem = "The project has no Consensus Coordinator.";
    await mount(dialogOf(host({ routines: [routine(1, { problem, autoPaused: true, routine: spec({ enabled: false }) }), routine(2, { problem: "@c1 is stopped." })] })));
    expect(all(".routine-problem").map((each) => each.textContent)).toEqual([
      `Turned off by ConsensFlow. ${problem} Fix this, then turn the routine back on.`,
      "Right now: @c1 is stopped.",
    ]);
  });

  it("asks before it deletes, and Cancel deletes nothing", async () => {
    const at = host();
    await mount(dialogOf(at));
    await press(button("Delete Morning check"));
    expect(one(".routine-confirm")?.textContent).toContain("Delete Morning check and its history?");
    await press(button("Cancel"));
    expect(one(".routine-confirm")).toBeNull();
    expect(document.activeElement).toBe(button("Delete Morning check"));
    expect(at.asked("routineRemove")).toEqual([]);
    await press(button("Delete Morning check"));
    await press(button("Yes, delete"));
    expect(at.asked("routineRemove")).toEqual([{ call: "routineRemove", id: 1 }]);
    expect(text()).toContain("No routines yet.");
    expect(document.activeElement).toBe(one("#routines-title"));
  });

  it("says what waits in a project that is paused, closed or archived, and only shows an archived one's", async () => {
    const seen = async (more: Partial<ProjectView>) => {
      await mount(dialogOf(host({ projects: [project({ paused: true, ...more })] })));
      const drawn = { note: one(".routines-note")?.textContent, run: button("Run Morning check now")?.disabled, edit: button("Edit Morning check") !== undefined, add: button("New routine") !== undefined };
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
      return drawn;
    };
    expect(await seen({})).toEqual({ note: "This thread is paused. Its routines still run, and start only the Counsels they need.", run: false, edit: true, add: true });
    expect(await seen({ closed: true })).toEqual({ note: "This thread is closed. Its routines wait until you resume it.", run: true, edit: true, add: true });
    expect(await seen({ closed: true, archived: true })).toEqual({ note: "This thread is archived. Its routines are on hold and read-only until you restore the thread.", run: true, edit: false, add: false });
  });
});

describe("the form of a routine", () => {
  const save = () => button("Save routine")!;
  const COORDINATE = "Coordinate in Consensus (@coordinator)";

  it("offers the Coordinator only for two Counsels or more, in a project that has one", async () => {
    const at = host({ routines: [], members: [COORDINATOR, member("c1"), member("c2")] });
    await mount(dialogOf(at));
    await press(button("New routine"));
    // The Coordinator is not one of those a routine asks.
    expect(all(".routine-choices .routine-member").map((each) => each.textContent)).toEqual(["@c1", "@c2"]);
    expect(checkbox(COORDINATE).disabled).toBe(true);
    await press(checkbox("@c1"));
    expect(checkbox(COORDINATE).disabled).toBe(true);
    expect(text()).toContain("Choose at least two Counsels to have their reports brought together.");
    await press(checkbox("@c2"));
    expect(checkbox(COORDINATE).disabled).toBe(false);
    await press(checkbox(COORDINATE));
    expect(checkbox(COORDINATE).checked).toBe(true);
    // Down to one, it is neither offered nor kept.
    await press(checkbox("@c2"));
    expect([checkbox(COORDINATE).disabled, checkbox(COORDINATE).checked]).toEqual([true, false]);
  });

  it("does not offer it where the project has no Coordinator", async () => {
    await mount(dialogOf(host({ routines: [], members: [member("c1"), member("c2")] })));
    await press(button("New routine"));
    await press(checkbox("@c1"));
    await press(checkbox("@c2"));
    expect(checkbox(COORDINATE).disabled).toBe(true);
    expect(text()).toContain("This thread has no Consensus Coordinator. Add one in Thread settings.");
  });

  it("is saved once nothing is missing, and shown in the list", async () => {
    const at = host({ routines: [] });
    await mount(dialogOf(at));
    await press(button("New routine"));
    expect([save().disabled, one(".dialog-actions p")?.textContent]).toEqual([true, "Give the routine a name."]);
    await type(one<HTMLInputElement>("input[placeholder='Morning check']")!, " Evening check ");
    expect(one(".dialog-actions p")?.textContent).toBe("Say what the routine asks.");
    await type(one<HTMLTextAreaElement>("textarea")!, "What is left?");
    // The project's only Counsel is chosen already.
    expect(save().disabled).toBe(false);
    await press(button("Friday"));
    await press(button("Add time"));
    await type(one<HTMLInputElement>("[aria-label='Time 2']")!, "08:15");
    await type(one<HTMLInputElement>("input[type=number]")!, "4");
    expect([save().disabled, one(".dialog-actions p")?.textContent]).toEqual([true, "Set a timeout of 5 to 240 whole minutes."]);
    await type(one<HTMLInputElement>("input[type=number]")!, "30");
    await press(save());
    expect(at.asked("routineSave")).toEqual([
      {
        call: "routineSave",
        routine: { name: "Evening check", prompt: "What is left?", members: ["c1"], coordinated: false, schedule: { days: ["monday", "tuesday", "wednesday", "thursday"], times: ["08:15", "09:00"], timezone: HERE }, timeoutMinutes: 30, enabled: true },
      },
    ]);
    expect(title()).toBe("Routines");
    expect(all(".routine h3").map((each) => each.textContent)).toEqual(["Evening check"]);
  });

  it("lets a routine ask all twelve Counsels beside the Coordinator", async () => {
    const names = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"];
    const at = host({ routines: [], members: [COORDINATOR, ...names.map((name) => member(name))] });
    await mount(dialogOf(at));
    await press(button("New routine"));
    await type(one<HTMLInputElement>("input[placeholder='Morning check']")!, "Full council");
    await type(one<HTMLTextAreaElement>("textarea")!, "Check everything.");
    for (const name of names) {
      expect(checkbox(`@${name}`).disabled).toBe(false);
      await press(checkbox(`@${name}`));
    }
    await press(checkbox(COORDINATE));
    await press(save());
    expect(at.asked("routineSave")).toEqual([
      {
        call: "routineSave",
        routine: expect.objectContaining({ name: "Full council", members: names, coordinated: true }),
      },
    ]);
  });

  it("previews the next runs in the routine's zone and in the person's, asking the host once the choosing rests", async () => {
    const at = host();
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    await settle();
    const cells = () => all(".routine-preview :is(th, td)").map((each) => each.textContent);
    expect(cells()).toEqual([`${HERE} (your time)`, "Sat 2 Jan, 17:00"]);
    await type(one<HTMLSelectElement>("select")!, "America/New_York");
    await press(button("Friday"));
    // The earlier schedule's times are gone at once.
    expect(cells()).toEqual([]);
    await settle();
    expect(cells()).toEqual(["America/New_York", `Your time (${HERE})`, "Sat 2 Jan, 10:00", "Sat 2 Jan, 17:00"]);
    expect(at.asked("routinePreview").map((each) => [each.schedule.timezone, each.schedule.days.join()])).toEqual([[HERE, "monday"], ["America/New_York", "monday,friday"]]);
  });

  it("says why the host has no next runs", async () => {
    const at = host();
    at.answers.routinePreview = () => ({ kind: "error", code: "refused", message: "no such time zone" });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    await settle();
    expect(one(".routine-preview")?.textContent).toBe("no such time zone");
  });

  it("tells what the host's Browser Use and Computer Use are set to, and when a run cannot be", async () => {
    await mount(dialogOf(host()));
    await press(button("Edit Morning check"));
    expect(all(".routine-host dl > div").map((each) => [...each.children].map((part) => part.textContent))).toEqual([["Browser Use", "ConsensFlow"], ["Computer Use", "Native"]]);
    expect(all(".routine-host li").map((each) => each.textContent)).toEqual([
      "Routines run while this machine and its ConsensFlow host are on.",
      "Computer Use works only while a connected ConsensFlow window supervises it. A run nobody watches goes on without it.",
    ]);
  });

  it("leaves out a Counsel that is no longer in the project, and says so", async () => {
    const at = host({ routines: [routine(1, { routine: spec({ members: ["c1", "gone"] }) })] });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    expect(text()).toContain("@gone can no longer be asked, and is left out when you save.");
    await press(save());
    expect(at.asked("routineSave").map((each) => [each.id, each.routine.members])).toEqual([[1, ["c1"]]]);
  });

  it.each([
    { left: "whose Coordinator is gone", members: [member("c1"), member("c2")], why: "This thread has no Consensus Coordinator. Add one in Thread settings." },
    { left: "with one Counsel left", members: [COORDINATOR, member("c1")], why: "Choose at least two Counsels to have their reports brought together." },
  ])("warns that saving a coordinated routine $left turns coordination off", async ({ members, why }) => {
    const at = host({ members, routines: [routine(1, { routine: spec({ members: ["c1", "c2"], coordinated: true }) })] });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    const note = document.getElementById(checkbox(COORDINATE).getAttribute("aria-describedby")!);
    expect(note?.textContent).toBe(`${why} If you save now, coordination is turned off.`);
    await press(save());
    expect(at.asked("routineSave").map((each) => each.routine.coordinated)).toEqual([false]);
  });

  it("warns of no such loss where the routine was not coordinated", async () => {
    await mount(dialogOf(host()));
    await press(button("Edit Morning check"));
    expect(text()).not.toContain("coordination is turned off");
  });

  it("asks before what is written and not saved is closed", async () => {
    await mount(dialogOf(host()));
    await press(button("Edit Morning check"));
    await type(one<HTMLTextAreaElement>("textarea")!, "Something else");
    await press(button("Close"));
    expect(onClose).not.toHaveBeenCalled();
    expect(one(".settings-leave")?.textContent).toContain("changes that are not saved");
    await press(button("Keep editing"));
    expect(one<HTMLTextAreaElement>("textarea")?.value).toBe("Something else");
    await press(button("Close"));
    await press(button("Discard and close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("keeps what is written where the host refuses it", async () => {
    const at = host();
    at.answers.routineSave = () => ({ kind: "error", code: "refused", message: "@c1 is not a Counsel" });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    await press(save());
    expect(title()).toBe("Edit routine");
    expect(one(".dialog-actions [role=alert]")?.textContent).toBe("@c1 is not a Counsel");
  });
});

describe("a routine on demand", () => {
  const radio = (words: string) => all<HTMLInputElement>("input[type=radio]").find((each) => each.closest("label")?.textContent === words);
  const pressedDays = () => all(".routine-days > button[aria-pressed=true]").map((each) => each.textContent);
  const scheduleFields = () => all(".routine-days, .routine-schedule, .routine-preview").length;
  const NOTE = "Runs only when you press Run now.";

  it("is written without a schedule, and stands in the list ready to run", async () => {
    const at = host({ routines: [] });
    await mount(<App link={at.link} />);
    await press(button("Routines"));
    await press(button("New routine"));
    expect([radio("Scheduled")?.checked, radio("On demand")?.checked, scheduleFields()]).toEqual([true, false, 3]);
    await press(radio("On demand"));
    expect(scheduleFields()).toBe(0);
    expect(checkbox("runs by itself on this schedule")).toBeUndefined();
    expect(document.getElementById(radio("On demand")!.getAttribute("aria-describedby")!)?.textContent).toBe(NOTE);
    await type(one<HTMLInputElement>("input[placeholder='Morning check']")!, "Audit");
    await type(one<HTMLTextAreaElement>(".routine-form textarea")!, "Look.");
    await settle();
    // Chosen before the first preview was due: the host is asked for none.
    expect(at.asked("routinePreview")).toEqual([]);
    await press(button("Save routine"));
    expect(at.asked("routineSave")).toEqual([{ call: "routineSave", routine: onDemand({ name: "Audit", prompt: "Look." }) }]);

    const card = one(".routine")!;
    expect(card.querySelector(".routine-on-demand")?.textContent).toBe("On demand");
    expect(card.querySelector("[role=switch]")).toBeNull();
    // Not muted as one that is off.
    expect(card.dataset.on).toBeUndefined();
    expect([...card.querySelectorAll(".routine-when > span")].map((each) => each.textContent)).toEqual(["On demand", "Runs only when you press Run now"]);
    for (const name of ["History of Audit", "Edit Audit", "Delete Audit"]) expect(button(name)?.disabled).toBe(false);
    await press(button("Run Audit now"));
    expect(at.asked("routineRunNow")).toEqual([{ call: "routineRunNow", id: 9 }]);
  });

  it("keeps what was set of the schedule while the person looks at the other choice", async () => {
    const at = host({ routines: [routine(1, { routine: spec({ enabled: false }) })] });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    await press(button("Friday"));
    await type(one<HTMLInputElement>("[aria-label='Time 1']")!, "08:15");
    await type(one<HTMLSelectElement>("select")!, "America/New_York");
    await press(radio("On demand"));
    await press(radio("Scheduled"));
    expect(pressedDays()).toEqual(["Mon", "Fri"]);
    expect(checkbox("runs by itself on this schedule").checked).toBe(false);
    await settle();
    expect(at.asked("routinePreview")).toHaveLength(1);
    await press(button("Save routine"));
    expect(at.asked("routineSave").map((each) => each.routine)).toEqual([spec({ schedule: { days: ["monday", "friday"], times: ["08:15"], timezone: "America/New_York" }, enabled: false })]);
  });

  it("can be given a schedule, which starts from weekdays at nine and is on", async () => {
    const at = host({ routines: [routine(1, { routine: onDemand() })] });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    expect([radio("On demand")?.checked, scheduleFields()]).toEqual([true, 0]);
    await press(radio("Scheduled"));
    expect(pressedDays()).toEqual(["Mon", "Tue", "Wed", "Thu", "Fri"]);
    expect(one<HTMLInputElement>("[aria-label='Time 1']")?.value).toBe("09:00");
    expect(one<HTMLSelectElement>("select")?.value).toBe(HERE);
    expect(checkbox("runs by itself on this schedule").checked).toBe(true);
    await settle();
    expect(at.asked("routinePreview")).toHaveLength(1);
    await press(button("Save routine"));
    expect(at.asked("routineSave").map((each) => each.routine)).toEqual([
      spec({ schedule: { days: ["monday", "tuesday", "wednesday", "thursday", "friday"], times: ["09:00"], timezone: HERE }, enabled: true }),
    ]);
    expect(one(".routine [role=switch]")).not.toBeNull();
  });

  it("does not report unsaved changes when an on-demand routine returns to On demand after editing hidden schedule fields", async () => {
    const at = host({ routines: [routine(1, { routine: onDemand() })] });
    await mount(dialogOf(at));
    await press(button("Edit Morning check"));
    await press(radio("Scheduled"));
    await press(button("Friday"));
    await press(checkbox("runs by itself on this schedule"));
    await press(radio("On demand"));
    await press(button("Close"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(text()).not.toContain("changes that are not saved");
  });
});

describe("the history and the reports", () => {
  const ids = () => all(".routine-runs .routine-run button").length;

  it("lists the runs a page at a time, and reads a report only once it is asked for", async () => {
    const at = host({ runs: Array.from({ length: 27 }, (_, n) => run(100 - n)), rounds: [round(100)] });
    await mount(dialogOf(at));
    await press(button("History of Morning check"));
    expect(title()).toBe("Routine history");
    expect(document.activeElement).toBe(one("#routines-title"));
    expect(ids()).toBe(20);
    await press(button("Load older"));
    expect(at.asked("routineRuns").map((each) => [each.before, each.limit])).toEqual([[undefined, 20], [81, 20]]);
    expect(ids()).toBe(27);
    expect(button("Load older")).toBeUndefined();
    expect(at.asked("consensusShow")).toEqual([]);

    await press(one(".routine-runs button"));
    expect(at.asked("consensusShow")).toEqual([{ call: "consensusShow", round: 100 }]);
    expect(title()).toBe("Routine report");
    expect(one(".consensus-record")?.dataset.round).toBe("100");
    // Nobody brought the reports together: they are open to be read.
    expect(one<HTMLDetailsElement>(".consensus-entry")?.open).toBe(true);
    expect(one(".consensus-entry strong")?.textContent).toBe("the lists");
    await press(button("Back to history"));
    expect(title()).toBe("Routine history");
  });

  it("keeps the older pages, unread again, under a report opened from them", async () => {
    const at = host({ runs: Array.from({ length: 27 }, (_, n) => run(100 - n)), rounds: [round(74)] });
    await mount(dialogOf(at));
    await press(button("History of Morning check"));
    await press(button("Load older"));
    const list = one(".routine-runs")!;
    await press(all(".routine-runs button").at(-1));
    expect(one(".consensus-record")?.dataset.round).toBe("74");
    expect(list.closest<HTMLElement>(".routines-body")?.hidden).toBe(true);
    await press(button("Back to history"));
    expect(one(".routine-runs")).toBe(list);
    expect(list.closest<HTMLElement>(".routines-body")?.hidden).toBe(false);
    expect(all(".routines-body")).toHaveLength(1);
    expect(ids()).toBe(27);
    expect(at.asked("routineRuns")).toHaveLength(2);
  });

  it("says nothing of a read that failed after a later one brought the runs", async () => {
    const at = host({ runs: [run(1)] });
    const late: ((answer: HostResponse) => void)[] = [];
    const failed: HostResponse = { kind: "error", code: "refused", message: "too late" };
    at.answers.routineRuns = () => new Promise((answer) => late.push(answer));
    await mount(dialogOf(at));
    await press(button("History of Morning check"));
    delete at.answers.routineRuns;
    await mount(dialogOf(at, { change: 2 }));
    expect(ids()).toBe(1);
    await act(async () => late[0]?.(failed));
    expect(one("[role=alert]")).toBeNull();
    // The newest one that fails does say so, over the runs it leaves in place.
    at.answers.routineRuns = () => failed;
    await mount(dialogOf(at, { change: 3 }));
    expect(one("[role=alert]")?.textContent).toBe("Could not read its history: too late");
    expect(ids()).toBe(1);
  });

  it("says nothing of an older page that failed once the list it was for is gone", async () => {
    const at = host({ runs: Array.from({ length: 27 }, (_, n) => run(100 - n)) });
    await mount(dialogOf(at));
    await press(button("History of Morning check"));
    let answer: (answer: HostResponse) => void = () => undefined;
    at.answers.routineRuns = () => new Promise((go) => (answer = go));
    await press(button("Load older"));
    delete at.answers.routineRuns;
    // So many newer runs that they do not meet the page before.
    at.now.runs = Array.from({ length: 27 }, (_, n) => run(200 - n));
    await mount(dialogOf(at, { change: 2 }));
    await act(async () => answer({ kind: "error", code: "refused", message: "too late" }));
    expect(one("[role=alert]")).toBeNull();
    expect([ids(), button("Load older") !== undefined]).toEqual([20, true]);
  });

  const participantOf = (name: string, status: "answered" | "skipped", answeredVersion?: number) => ({
    member: name,
    role: "targeted" as const,
    status,
    liveState: status,
    seenVersion: 1,
    ...(answeredVersion === undefined ? {} : { answeredVersion }),
  });

  it("says who did not reply by the round where the run is not known, and by the run where it is", async () => {
    const at = host({
      runs: [run(7, { state: "partial", asked: 3, note: "No reply from @c2 and @c3: they did not reply in time." })],
      rounds: [round(7, { participants: [participantOf("c1", "answered", 1), participantOf("c2", "skipped"), participantOf("c3", "skipped")] })],
    });
    await mount(dialogOf(at, { initialRound: 7 }));
    expect(all(".routine-run").map((each) => each.textContent)).toEqual(["No reply from @c2 and @c3."]);
    await press(button("All routines"));
    await press(button("History of Morning check"));
    await press(one(".routine-runs button"));
    const said = all(".routines-body:not([hidden]) .routine-run").map((each) => each.textContent);
    expect(said).toHaveLength(1);
    expect(said[0]).toContain("1 of 3 replied. No reply from @c2 and @c3: they did not reply in time.");
  });

  it("does not say No reply for a Counsel that answered first and later let a follow-up lapse", async () => {
    const at = host({
      rounds: [round(8, { participants: [participantOf("c1", "answered", 1), participantOf("c2", "skipped", 1)] })],
    });
    await mount(dialogOf(at, { initialRound: 8 }));
    expect(all(".routine-run")).toEqual([]);
  });

  it("keeps the older pages through the board's news, with a new run on top", async () => {
    const at = host({ runs: Array.from({ length: 27 }, (_, n) => run(100 - n)) });
    await mount(dialogOf(at));
    await press(button("History of Morning check"));
    await press(button("Load older"));
    at.now.runs = [run(101), ...at.now.runs];
    await mount(dialogOf(at, { change: 2 }));
    expect(ids()).toBe(28);
    expect(button("Load older")).toBeUndefined();
  });

  it("opens straight on a round, folds the reports under a synthesis, and says so where nobody replied", async () => {
    const at = host({ rounds: [round(7, { synthesis: "**Nothing urgent.**" }), round(8, { entries: [] })] });
    await mount(dialogOf(at, { initialRound: 7 }));
    expect(title()).toBe("Routine report");
    expect(one(".consensus-synthesis strong")?.textContent).toBe("Nothing urgent.");
    expect(one<HTMLDetailsElement>(".consensus-entry")?.open).toBe(false);
    await press(button("All routines"));
    expect(title()).toBe("Routines");
    act(() => root?.unmount());
    root = null;
    await mount(dialogOf(at, { initialRound: 8 }));
    expect(one(".consensus-empty")?.textContent).toBe("No replies were recorded.");
  });

  it("follows a run under way until it is over", async () => {
    const at = host({ rounds: [round(7, { state: "active", entries: [] })] });
    await mount(dialogOf(at, { initialRound: 7 }));
    expect(text()).toContain("Still running.");
    expect(one(".consensus-empty")?.textContent).toBe("No replies yet.");
    at.now.rounds = [round(7)];
    await mount(dialogOf(at, { initialRound: 7, change: 2 }));
    expect(text()).not.toContain("Still running.");
    expect(all(".consensus-entry")).toHaveLength(1);
    await mount(dialogOf(at, { initialRound: 7, change: 3 }));
    expect(at.asked("consensusShow")).toHaveLength(2);
  });

  it("says why a report could not be read", async () => {
    await mount(dialogOf(host(), { initialRound: 7 }));
    expect(one("[role=alert]")?.textContent).toBe("Could not load round 7: no round 7");
  });

  it("names the button to a report by the words on it", async () => {
    await mount(dialogOf(host({ routines: [routine(1, { lastRun: run(7) })] })));
    const open = one(".routine-run button")!;
    expect(open.textContent).toBe("Open report");
    expect(open.getAttribute("aria-label")).toMatch(/^Open report of .+, round 7$/);
  });

  it("brings a paused project's report to the line that says what waits, until the project is closed", async () => {
    const rests = project({ slug: "q", name: "Other", paused: true, inboxForYou: 1 });
    const at = host({ projects: [project(), rests] });
    await mount(<App link={at.link} />);
    expect(button("Open Other inbox (1)")).toBeDefined();
    at.now.projects = [project(), { ...rests, closed: true }];
    await at.changed();
    expect(one(".inbox-banner")).toBeNull();
  });

  it("is reached from the Inbox: Open report closes it and shows the round", async () => {
    const message: MessageView = { id: "m-1", from: "board", fromRole: null, to: "you", taskId: null, kind: "note", body: 'Routine "Morning check", round 7: the report\n\n@c1:\nLook at the lists.', replyTo: null, createdAtMs: 1 };
    const at = host({ rounds: [round(7)], inbox: [message] });
    await mount(<App link={at.link} />);
    await press(button("Inbox (1)"));
    await press(button("Open report of round 7"));
    expect(all("dialog")).toHaveLength(1);
    expect(title()).toBe("Routine report");
    expect(one(".consensus-record")?.dataset.round).toBe("7");
  });
});

describe("a routine a Counsel drafted", () => {
  const BODY = 'Routine draft "Evening check" (#2) from @c1: off until you turn it on.\n\nPrompt:\nWhat is left?';
  const message: MessageView = { id: "m-1", from: "board", fromRole: null, to: "you", taskId: null, kind: "note", body: BODY, replyTo: null, createdAtMs: 1 };
  const drafted = routine(2, { routine: spec({ name: "Evening check", enabled: false }) });
  const marked = () => all(".routine[data-highlighted]").map((each) => each.querySelector("h3")?.textContent);
  const scrolled = vi.fn();
  const before = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  beforeEach(() => {
    scrolled.mockClear();
    Element.prototype.scrollIntoView = function (how) {
      scrolled(this.querySelector("h3")?.textContent, how);
    };
  });
  afterEach(() => {
    if (before) Object.defineProperty(Element.prototype, "scrollIntoView", before);
    else delete (Element.prototype as { scrollIntoView?: unknown }).scrollIntoView;
  });

  it("is reached from the Inbox: Open in Routines closes it, brings the routine into view and marks it until it is turned on", async () => {
    const at = host({ routines: [routine(1), drafted], inbox: [message] });
    await mount(<App link={at.link} />);
    await press(button("Inbox (1)"));
    await press(button("Open in Routines: draft #2"));
    expect(all("dialog")).toHaveLength(1);
    expect(title()).toBe("Routines");
    expect(marked()).toEqual(["Evening check"]);
    expect(one("dialog [aria-current]")).toBe(one(".routine[data-highlighted=true]"));
    expect(document.activeElement).toBe(one(".routine[data-highlighted=true]"));
    // The board's news neither takes the mark nor scrolls again.
    await at.changed();
    expect(marked()).toEqual(["Evening check"]);
    expect(scrolled.mock.calls).toEqual([["Evening check", { block: "nearest" }]]);
    await press(checkbox("Run Evening check on its schedule"));
    expect(at.asked("routineSetEnabled")).toEqual([{ call: "routineSetEnabled", id: 2, enabled: true }]);
    expect(marked()).toEqual([]);
  });

  it("is reached and marked the same way on demand, until it is run", async () => {
    const body = 'Routine draft "Evening check" (#2) from @c1: on demand, runs only when you press Run now.\n\nPrompt:\nWhat is left?';
    const at = host({ routines: [routine(1), routine(2, { routine: onDemand({ name: "Evening check" }) })], inbox: [{ ...message, body }] });
    at.answers.routineRunNow = () => at.set(2, { running: true });
    await mount(<App link={at.link} />);
    await press(button("Inbox (1)"));
    await press(button("Open in Routines: draft #2"));
    expect(all("dialog")).toHaveLength(1);
    expect(marked()).toEqual(["Evening check"]);
    expect(document.activeElement).toBe(one(".routine[data-highlighted=true]"));
    expect(one(".routine[data-highlighted=true] .routine-on-demand")?.textContent).toBe("On demand");
    await press(button("Run Evening check now"));
    expect(at.asked("routineRunNow")).toEqual([{ call: "routineRunNow", id: 2 }]);
    expect(marked()).toEqual([]);
  });

  it("is no longer marked once the person deletes, edits or looks elsewhere", async () => {
    for (const name of ["Delete Evening check", "Edit Evening check", "History of Evening check", "New routine"]) {
      await mount(dialogOf(host({ routines: [routine(1), drafted] }), { initialRoutineId: 2 }));
      expect(marked()).toEqual(["Evening check"]);
      await press(button(name));
      if (button("Cancel")) await press(button("Cancel"));
      if (button("All routines")) await press(button("All routines"));
      expect(all(".routine")).toHaveLength(2);
      expect(marked()).toEqual([]);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
  });

  it("shows the others as they are where it was deleted meanwhile", async () => {
    const at = host({ inbox: [message] });
    await mount(<App link={at.link} />);
    await press(button("Inbox (1)"));
    await press(button("Open in Routines: draft #2"));
    expect(all(".routine h3").map((each) => each.textContent)).toEqual(["Morning check"]);
    expect(marked()).toEqual([]);
    expect(scrolled).not.toHaveBeenCalled();
    expect(one("dialog [role=alert]")).toBeNull();
  });
});
