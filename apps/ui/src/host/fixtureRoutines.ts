// The made-up host's routines, for the preview: a list to look at, with a history and reports, that
// can be written, turned on and off, run and deleted. Nothing here is asked of anybody.

import type { BoardCall } from "../bindings/BoardCall";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { RoutineRunView } from "../bindings/RoutineRunView";
import type { RoutineSchedule } from "../bindings/RoutineSchedule";
import type { RoutineSpec } from "../bindings/RoutineSpec";
import type { RoutineView } from "../bindings/RoutineView";
import type { RoutineWeekday } from "../bindings/RoutineWeekday";
import { isOnDemand } from "./link";

/** What the window asks of routines: only a Counsel drafts one. */
type RoutineCall = Exclude<Extract<BoardCall, { call: `routine${string}` }>, { call: "routineDraft" }>;
/** A routine as it is kept: what it is set to, why it was turned off if it was, and its runs, the last first. */
interface Kept {
  id: number;
  spec: RoutineSpec;
  paused?: string;
  runs: RoutineRunView[];
}

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
/** By the number a Date gives each. */
const DAYS: readonly RoutineWeekday[] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
const WORKDAYS = DAYS.slice(1, 6);
const NO_COORDINATOR = "The project has no Consensus Coordinator to bring the reports together.";
/** The rounds of the made-up runs are numbered from here, clear of the Consensus Group's. */
const FIRST_ROUND = 100;

/** How far the clock of `timezone` is ahead of UTC at an instant. */
function offsetAt(ms: number, timezone: string): number {
  const parts = new Intl.DateTimeFormat("en-GB", { timeZone: timezone, year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric", hourCycle: "h23" }).formatToParts(ms);
  const part = (type: string) => Number(parts.find((one) => one.type === type)?.value);
  return Date.UTC(part("year"), part("month") - 1, part("day"), part("hour"), part("minute")) - Math.floor(ms / MINUTE) * MINUTE;
}

/** The next three times of a schedule: close enough for a preview, where the host's own are exact. */
function nextOf({ days, times, timezone }: RoutineSchedule): number[] {
  const now = Date.now();
  const today = Math.floor((now + offsetAt(now, timezone)) / DAY) * DAY;
  return Array.from({ length: 23 }, (_, n) => today + n * DAY)
    .filter((day) => days.includes(DAYS[new Date(day).getUTCDay()]!))
    .flatMap((day) =>
      times.map((time) => {
        const clock = day + Number(time.slice(0, 2)) * 60 * MINUTE + Number(time.slice(3)) * MINUTE;
        return clock - offsetAt(clock - offsetAt(clock, timezone), timezone);
      }),
    )
    .filter((at) => at > now)
    .sort((a, b) => a - b)
    .slice(0, 3);
}

function madeUp(): Kept[] {
  const zone = "Europe/Bucharest";
  const at = (days: number) => Date.now() - days * DAY - 3 * 60 * MINUTE;
  const run = (id: number, days: number, more: Partial<RoutineRunView>): RoutineRunView => ({ id, slotAtMs: at(days), startedAtMs: at(days), endedAtMs: at(days) + 9 * MINUTE, state: "done", asked: 2, answered: 2, ...more });
  return [
    {
      id: 1,
      spec: { name: "Morning check", prompt: "Read what changed since yesterday, and say **what needs a look** before work starts.", members: ["counsel", "counsel2"], coordinated: false, schedule: { days: [...WORKDAYS], times: ["09:00", "17:30"], timezone: zone }, timeoutMinutes: 45, enabled: true },
      runs: Array.from({ length: 27 }, (_, n) =>
        run(200 - n, n, {
          round: FIRST_ROUND + 27 - n,
          ...(n === 0 ? { state: "partial", answered: 1, note: "No reply from @counsel2: it did not reply in time." } : {}),
          ...(n === 3 ? { state: "missed", asked: 0, answered: 0, note: "Nothing could run it in time." } : {}),
          ...(n === 5 ? { state: "no_reply", answered: 0, note: "No reply from @counsel and @counsel2: it did not reply in time." } : {}),
        }),
      ).map(({ round, ...one }) => (one.state === "missed" || round === undefined ? one : { ...one, round })),
    },
    {
      id: 2,
      spec: { name: "Dependency watch", prompt: "Look for releases of what we depend on that fix a security problem.", members: ["counsel2", "counsel3"], coordinated: true, schedule: { days: ["monday"], times: ["08:00"], timezone: zone }, timeoutMinutes: 60, enabled: false },
      paused: NO_COORDINATOR,
      runs: [run(120, 9, { round: 90 })],
    },
    {
      id: 3,
      spec: { name: "Weekend summary", prompt: "Sum up the week in five lines.", members: ["counsel3"], coordinated: false, schedule: { days: ["saturday", "sunday"], times: ["10:00"], timezone: "America/New_York" }, timeoutMinutes: 30, enabled: false },
      runs: [run(130, 4, { state: "skipped", asked: 0, answered: 0, note: "@counsel3 is not asked: it is at a usage limit." })],
    },
  ];
}

export class FixtureRoutines {
  private kept = madeUp();
  private nextId = 1000;

  constructor(
    /** The project they are of: the others have none. */
    private readonly project: string,
    private readonly changed: () => void,
  ) {}

  /** How many ask for a look, as the board counts them. */
  attention(project: string): number {
    return this.of(project).filter((one) => one.paused !== undefined || ["no_reply", "skipped"].includes(one.runs[0]?.state ?? "")).length;
  }

  private of(project: string | null): Kept[] {
    return project === this.project ? this.kept : [];
  }

  private viewOf({ id, spec, paused, runs }: Kept): RoutineView {
    const next = spec.enabled ? nextOf(spec.schedule)[0] : undefined;
    const last = runs[0];
    return {
      id,
      routine: spec,
      autoPaused: paused !== undefined,
      running: last?.state === "running",
      ...(paused === undefined ? {} : { problem: paused }),
      ...(next === undefined ? {} : { nextRunAtMs: next }),
      ...(last ? { lastRun: last } : {}),
    };
  }

  answer(call: RoutineCall, project: ProjectView, members: readonly MemberView[]): HostResponse {
    const refused = (message: string): HostResponse => ({ kind: "error", code: "refused", message });
    const told = (one: Kept): HostResponse => {
      this.changed();
      return { kind: "board", reply: { reply: "routine", routine: this.viewOf(one) } };
    };
    if (call.call === "routineList") return { kind: "board", reply: { reply: "routines", routines: this.of(project.slug).map((one) => this.viewOf(one)) } };
    if (call.call === "routinePreview" && isOnDemand(call.schedule)) return refused("an on-demand routine has no scheduled runs");
    if (call.call === "routinePreview") return { kind: "board", reply: { reply: "routinePreview", next_at_ms: nextOf(call.schedule) } };
    const hasCoordinator = members.some((one) => one.isConsensusCoordinator);
    if (call.call === "routineSave" && call.routine.enabled && isOnDemand(call.routine.schedule)) {
      return refused("an on-demand routine has no schedule to turn on: add days and times, or save it as on-demand and use Run now");
    }
    if (call.call === "routineSave" && call.id === undefined) {
      if (project.slug !== this.project) return refused("this is a preview with made-up data: nothing is changed");
      const one: Kept = { id: this.nextId++, spec: call.routine, runs: [] };
      this.kept.push(one);
      return told(one);
    }
    const one = this.of(project.slug).find((each) => each.id === call.id);
    if (!one) return refused(`this project has no routine ${call.id}`);
    switch (call.call) {
      case "routineRuns": {
        const below = one.runs.filter((run) => call.before === undefined || run.id < call.before);
        const limit = call.limit ?? 20;
        return { kind: "board", reply: { reply: "routineRuns", runs: below.slice(0, limit), has_more: below.length > limit } };
      }
      case "routineSave":
        one.spec = call.routine;
        delete one.paused;
        return told(one);
      case "routineSetEnabled":
        if (call.enabled && isOnDemand(one.spec.schedule)) return refused("an on-demand routine has no schedule: add days and times first, or press Run now");
        if (call.enabled && one.spec.coordinated && !hasCoordinator) return refused(`the routine cannot be on. ${NO_COORDINATOR}`);
        one.spec = { ...one.spec, enabled: call.enabled };
        delete one.paused;
        return told(one);
      case "routineRemove":
        this.kept = this.kept.filter((each) => each !== one);
        this.changed();
        return { kind: "board", reply: { reply: "routineRemoved", id: one.id } };
      case "routineRunNow": {
        if (project.closed) return refused("the project is closed: resume it, then run the routine");
        if (one.spec.coordinated && !hasCoordinator) return refused(NO_COORDINATOR);
        const now = Date.now();
        // The one Counsel at its usage limit is still there: such a run is skipped, not refused.
        const limited = one.spec.members.join() === "counsel3";
        one.runs.unshift(
          limited
            ? { id: this.nextId++, startedAtMs: now, endedAtMs: now, state: "skipped", asked: 0, answered: 0, note: "@counsel3 is not asked: it is at a usage limit." }
            : { id: this.nextId++, startedAtMs: now, state: "running", asked: one.spec.members.length, answered: 0, round: FIRST_ROUND + this.nextId },
        );
        return told(one);
      }
    }
  }

  /** The round of a made-up run, or none of that number. */
  roundOf(project: string | null, number: number | undefined): ConsensusRoundView | null {
    for (const { spec, runs } of this.of(project)) {
      const run = runs.find((one) => one.round === number);
      if (!run || number === undefined) continue;
      const over = run.state !== "running";
      const answered = spec.members.slice(0, run.answered);
      return {
        number,
        title: spec.name,
        question: spec.prompt,
        context: "",
        version: 1,
        state: over ? "closed" : "active",
        followupCount: 0,
        createdAtMs: run.startedAtMs,
        updatedAtMs: run.startedAtMs,
        ...(over ? { closedAtMs: run.endedAtMs ?? run.startedAtMs } : {}),
        ...(spec.coordinated && answered.length > 1 ? { synthesis: "**Nothing urgent.** Both found the same two releases, and neither fixes a security problem." } : {}),
        participants: spec.members.map((member) => {
          const status = answered.includes(member) ? "answered" : over ? "skipped" : "pending";
          return { member, role: "targeted", status, liveState: status === "pending" ? "working" : status, seenVersion: 1, ...(status === "answered" ? { answeredVersion: 1 } : {}) };
        }),
        entries: answered.map((member, at) => ({
          member,
          kind: "position",
          version: 1,
          body: ["1. `lists/api.ts` changed twice since yesterday, and its test was not run.\n2. The rest is documentation.", "Two tasks were finished overnight. Nothing in them needs a look."][at] ?? "",
          createdAtMs: run.startedAtMs + (at + 4) * MINUTE,
        })),
      };
    }
    return null;
  }
}
