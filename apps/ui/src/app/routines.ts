// A project's routines as the window reads and writes them: the words for a schedule and a run, the
// form a routine is written in, and the lists kept as the host has them. The host works out every
// time a routine runs; the window only says each of them in a time zone.

import { useCallback, useEffect, useState } from "react";
import type { RoutineRunState } from "../bindings/RoutineRunState";
import type { RoutineRunView } from "../bindings/RoutineRunView";
import type { RoutineSchedule } from "../bindings/RoutineSchedule";
import type { RoutineSpec } from "../bindings/RoutineSpec";
import type { RoutineView } from "../bindings/RoutineView";
import type { RoutineWeekday } from "../bindings/RoutineWeekday";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { isOnDemand } from "../host/link";
import { UNKNOWN_TIME } from "./boardMessages";
import { listed, NAME_MOST } from "./projectForms";

/** A host that keeps routines, and tells a project the person closed from one that is only paused. */
export const ROUTINES_CAPABILITY = "routines";
/** A host that keeps routines without a schedule, which only the person runs. */
export const ROUTINE_ON_DEMAND_CAPABILITY = "routine-on-demand";

export { isOnDemand };
export const ON_DEMAND_SCHEDULE: RoutineSchedule = { days: [], times: [], timezone: "" };

export const MEMBERS_MOST = 3;
/** The Consensus Coordinator brings the reports of at least two Counsels together. */
export const COORDINATED_LEAST = 2;
export const TIMEOUT = { least: 5, most: 240, usual: 45 } as const;
const RUNS_PAGE = 20;
/** How long the preview waits after the last change before it asks the host. */
const PREVIEW_DEBOUNCE_MS = 200;

export const WEEKDAYS: readonly RoutineWeekday[] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
export const dayName = (day: RoutineWeekday) => day.charAt(0).toUpperCase() + day.slice(1);
export const shortDay = (day: RoutineWeekday) => dayName(day).slice(0, 3);

export const RUN_WORDS: Record<RoutineRunState, string> = {
  running: "Running",
  done: "Done",
  partial: "Partial",
  no_reply: "No reply",
  missed: "Missed",
  skipped: "Skipped",
  cancelled: "Cancelled",
};

// Times

/** This computer's own time zone, by its IANA name. */
export function localTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
}

/** The time zones to choose from, `chosen` and this computer's own always among them. */
export function timeZones(chosen: string): string[] {
  // Not every webview lists them.
  const known = typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
  return [...new Set([...known, "UTC", localTimeZone(), chosen])].sort();
}

/** An instant by the clock of `timezone`, as "Mon 28 Dec, 09:00"; {@link UNKNOWN_TIME} where this computer does not know the zone. */
export function timeIn(ms: number, timezone: string): string {
  try {
    const parts = new Intl.DateTimeFormat("en-GB", {
      timeZone: timezone,
      weekday: "short",
      day: "numeric",
      month: "short",
      hour: "2-digit",
      minute: "2-digit",
      hourCycle: "h23",
    }).formatToParts(ms);
    const part = (type: Intl.DateTimeFormatPartTypes) => parts.find((one) => one.type === type)?.value ?? "";
    return `${part("weekday")} ${part("day")} ${part("month")}, ${part("hour")}:${part("minute")}`;
  } catch {
    return UNKNOWN_TIME;
  }
}

/** When a routine runs next, by its own clock, and by this computer's where that reads otherwise. */
export function nextRunWords(ms: number, timezone: string): string {
  const [there, here] = [timeIn(ms, timezone), timeIn(ms, localTimeZone())];
  return there === here ? there : `${there} (${here} your time)`;
}

function dayWords(days: readonly RoutineWeekday[]): string {
  const chosen = WEEKDAYS.filter((day) => days.includes(day));
  switch (chosen.join()) {
    case WEEKDAYS.join():
      return "Every day";
    case WEEKDAYS.slice(0, 5).join():
      return "Weekdays";
    case WEEKDAYS.slice(5).join():
      return "Weekends";
    default:
      return listed(chosen.map(shortDay));
  }
}

/** "Weekdays at 09:00 and 17:30, Europe/Bucharest", or "On demand". */
export function scheduleWords(schedule: RoutineSchedule): string {
  if (isOnDemand(schedule)) return "On demand";
  const { days, times, timezone } = schedule;
  return `${dayWords(days)} at ${listed(times)}, ${timezone}`;
}

// Runs

/** What a run is said to be besides its state: who replied, and what the board noted of it. */
export function runWords(run: RoutineRunView): string {
  const replies = run.asked > 0 ? `${run.answered} of ${run.asked} replied.` : "";
  return [replies, run.note].filter(Boolean).join(" ");
}

/** The first line of what the board brings of a run (`routine_message` in the engine) names its round. */
const REPORT_LINE = /^Routine ".*", round (\d+): (?:the reports?|the synthesis|nobody replied)(?:\n|$)/;

/** The round a message of the board brings a routine's report of; `null` where it brings none. */
export function reportedRound(body: string): number | null {
  const round = REPORT_LINE.exec(body)?.[1];
  return round === undefined ? null : Number(round);
}

/** The first line of what the board brings of a draft (`routine_draft_body` in the engine) names its routine. */
const DRAFT_LINE = /^Routine draft ".*" \(#(\d+)\) from @\S+: (?:off until you turn it on|on demand, runs only when you press Run now)\.(?:\n|$)/;

/** The routine a message of the board says a Counsel drafted; `null` where it says none. */
export function routineDraftId(body: string): number | null {
  const id = DRAFT_LINE.exec(body)?.[1];
  return id === undefined ? null : Number(id);
}

// The form

/**
 * A routine while it is written: the timeout as it is typed, and times not yet in order. What is set of
 * its schedule, and whether it is on, are kept while it is `onDemand`, for when it is scheduled again.
 */
export type RoutineDraft = Omit<RoutineSpec, "timeoutMinutes"> & { timeout: string; onDemand: boolean };

/** The schedule a routine starts from. */
const usualSchedule = (): RoutineSchedule => ({ days: WEEKDAYS.slice(0, 5), times: ["09:00"], timezone: localTimeZone() });

export function newDraft(counsels: readonly string[]): RoutineDraft {
  return {
    name: "",
    prompt: "",
    // The only one there is needs no choosing.
    members: counsels.length === 1 ? [...counsels] : [],
    coordinated: false,
    onDemand: false,
    schedule: usualSchedule(),
    timeout: String(TIMEOUT.usual),
    enabled: true,
  };
}

/** A routine as it is changed. Whoever is no longer among the project's `counsels` is left out: the host takes no other. */
export function draftOfRoutine({ timeoutMinutes, ...routine }: RoutineSpec, counsels: readonly string[]): RoutineDraft {
  const onDemand = isOnDemand(routine.schedule);
  return {
    ...routine,
    members: routine.members.filter((name) => counsels.includes(name)),
    timeout: String(timeoutMinutes),
    onDemand,
    // One given a schedule is meant to run on it.
    ...(onDemand ? { schedule: usualSchedule(), enabled: true } : {}),
  };
}

/** Why the Consensus Coordinator cannot bring a run's reports together; `null` where it can. */
export function whyNotCoordinated(members: readonly string[], hasCoordinator: boolean): string | null {
  if (!hasCoordinator) return "This project has no Consensus Coordinator. Add one in Project settings.";
  return members.length < COORDINATED_LEAST ? "Choose at least two Counsels to have their reports brought together." : null;
}

/** The schedule as the host keeps it: in order, each time once, and those not filled in left out. */
export function scheduleOf({ days, times, timezone }: RoutineSchedule): RoutineSchedule {
  return { days: WEEKDAYS.filter((day) => days.includes(day)), times: [...new Set(times.filter(Boolean))].sort(), timezone };
}

export function specOfRoutine({ timeout, onDemand, ...draft }: RoutineDraft, hasCoordinator: boolean): RoutineSpec {
  return {
    ...draft,
    name: draft.name.trim(),
    prompt: draft.prompt.trim(),
    coordinated: draft.coordinated && whyNotCoordinated(draft.members, hasCoordinator) === null,
    schedule: onDemand ? ON_DEMAND_SCHEDULE : scheduleOf(draft.schedule),
    enabled: draft.enabled && !onDemand,
    timeoutMinutes: Number(timeout),
  };
}

/** The first thing a routine still needs before it can be saved; `null` where it has all of it. */
export function missingIn(spec: RoutineSpec): string | null {
  const { name, prompt, members, schedule, timeoutMinutes } = spec;
  if (name === "") return "Give the routine a name.";
  if (name.length > NAME_MOST) return `Keep the name within ${NAME_MOST} characters.`;
  if (prompt === "") return "Say what the routine asks.";
  if (members.length === 0) return "Choose at least one Counsel.";
  if (!isOnDemand(schedule)) {
    if (schedule.days.length === 0) return "Choose at least one day.";
    if (schedule.times.length === 0) return "Set at least one time.";
  }
  if (!Number.isInteger(timeoutMinutes) || timeoutMinutes < TIMEOUT.least || timeoutMinutes > TIMEOUT.most) {
    return `Set a timeout of ${TIMEOUT.least} to ${TIMEOUT.most} whole minutes.`;
  }
  return null;
}

// What the host keeps

/** The project's routines, read again on each `change` of its board. The last list read stays through a read that fails. */
export function useRoutines(bridge: Bridge, project: string, change: number) {
  const [routines, setRoutines] = useState<RoutineView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  useEffect(() => {
    let latest = true;
    void ask(bridge, project, { call: "routineList" }).then((answer) => {
      if (!latest) return;
      if (answer.ok && answer.reply.reply === "routines") {
        setRoutines(answer.reply.routines);
        setProblem(null);
      } else {
        setProblem(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      }
    });
    return () => {
      latest = false;
    };
  }, [bridge, project, change, nonce]);
  /** Shows a routine as the host answered it, at once; the read asked for with it brings the rest. */
  const refresh = useCallback((told?: RoutineView) => {
    if (told) setRoutines((was) => was?.map((one) => (one.id === told.id ? told : one)) ?? was);
    setNonce((was) => was + 1);
  }, []);
  return { routines, problem, refresh };
}

export type RoutineCall = { call: "routineSetEnabled"; id: number; enabled: boolean } | { call: "routineRunNow"; id: number } | { call: "routineSave"; id?: number; routine: RoutineSpec };

/** One change of a routine: the routine as it then is, or why the host refused. */
export async function changeRoutine(bridge: Bridge, project: string, call: RoutineCall): Promise<RoutineView | string> {
  const answer = await ask(bridge, project, call);
  if (!answer.ok) return answer.why;
  return answer.reply.reply === "routine" ? answer.reply.routine : `the host answered ${answer.reply.reply}`;
}

interface Runs {
  runs: RoutineRunView[];
  hasMore: boolean;
}

/** The newest page read again, over the older ones already here where the two meet. */
function withNewest(was: Runs | null, now: Runs): Runs {
  const last = now.runs.at(-1);
  const older = last && was?.runs.some((run) => run.id === last.id) ? was.runs.filter((run) => run.id < last.id) : [];
  return was && older.length > 0 ? { runs: [...now.runs, ...older], hasMore: was.hasMore } : now;
}

/** A routine's runs, the last first: a page at a time, and the newest page again on each `change`. */
export function useRoutineRuns(bridge: Bridge, project: string, id: number, change: number) {
  // The two change together: an answer that comes too late for the runs says nothing of a problem either.
  const [{ found, problem }, setRead] = useState<{ found: Runs | null; problem: string | null }>({ found: null, problem: null });
  const [loadingOlder, setLoadingOlder] = useState(false);

  /** One page, or why it could not be read. */
  const read = useCallback(
    async (before?: number): Promise<Runs | string> => {
      const answer = await ask(bridge, project, { call: "routineRuns", id, ...(before === undefined ? {} : { before }), limit: RUNS_PAGE });
      if (!answer.ok) return answer.why;
      return answer.reply.reply === "routineRuns" ? { runs: answer.reply.runs, hasMore: answer.reply.has_more } : `the host answered ${answer.reply.reply}`;
    },
    [bridge, project, id],
  );

  useEffect(() => {
    let latest = true;
    void read().then((page) => {
      if (latest) setRead((was) => (typeof page === "string" ? { ...was, problem: page } : { found: withNewest(was.found, page), problem: null }));
    });
    return () => {
      latest = false;
    };
  }, [read, change]);

  const loadOlder = async () => {
    const before = found?.runs.at(-1)?.id;
    if (before === undefined || loadingOlder) return;
    setLoadingOlder(true);
    const page = await read(before);
    setLoadingOlder(false);
    setRead((was) => {
      // Only onto the list it was asked for the end of.
      if (was.found?.runs.at(-1)?.id !== before) return was;
      return typeof page === "string" ? { ...was, problem: page } : { found: { runs: [...was.found.runs, ...page.runs], hasMore: page.hasMore }, problem: null };
    });
  };
  return { found, problem, loadingOlder, loadOlder };
}

/** The next times of a schedule, as the host works them out, or why it has none. */
export function useSchedulePreview(bridge: Bridge, project: string, schedule: RoutineSchedule) {
  const [preview, setPreview] = useState<{ of: string; next: number[] } | { of: string; why: string } | null>(null);
  const complete = schedule.days.length > 0 && schedule.times.length > 0;
  const asked = JSON.stringify(schedule);
  useEffect(() => {
    if (!complete) return;
    let latest = true;
    const timer = setTimeout(() => {
      void ask(bridge, project, { call: "routinePreview", schedule: JSON.parse(asked) as RoutineSchedule }).then((answer) => {
        if (!latest) return;
        if (answer.ok && answer.reply.reply === "routinePreview") setPreview({ of: asked, next: answer.reply.next_at_ms });
        else setPreview({ of: asked, why: answer.ok ? `the host answered ${answer.reply.reply}` : answer.why });
      });
    }, PREVIEW_DEBOUNCE_MS);
    return () => {
      latest = false;
      clearTimeout(timer);
    };
  }, [bridge, project, asked, complete]);
  // The times of an earlier schedule are never shown as this one's.
  return { complete, preview: preview?.of === asked ? preview : null };
}
