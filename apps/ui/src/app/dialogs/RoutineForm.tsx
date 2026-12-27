import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { RoutineSchedule } from "../../bindings/RoutineSchedule";
import type { RoutineView } from "../../bindings/RoutineView";
import type { Bridge } from "../../host/bridge";
import { accentOf } from "../consensus";
import { listed, NAME_MOST } from "../projectForms";
import { speaker } from "../RoundRecord";
import {
  changeRoutine,
  dayName,
  draftOfRoutine,
  localTimeZone,
  MEMBERS_MOST,
  missingIn,
  newDraft,
  ON_DEMAND_SCHEDULE,
  type RoutineDraft,
  scheduleOf,
  shortDay,
  specOfRoutine,
  timeIn,
  TIMEOUT,
  timeZones,
  useSchedulePreview,
  WEEKDAYS,
  whyNotCoordinated,
} from "../routines";
import { CAPABILITIES, INTEGRATIONS, needsAttention, NOT_INSTALLED, tell } from "./CapabilitiesSection";

/** The schedule's next times as the host works them out, by its own clock and by this computer's. */
function Preview({ bridge, project, schedule }: { bridge: Bridge; project: string; schedule: RoutineSchedule }) {
  const { complete, preview } = useSchedulePreview(bridge, project, schedule);
  const local = localTimeZone();
  const elsewhere = schedule.timezone !== local;
  return (
    <div className="routine-preview" role="status" aria-label="Next runs" aria-busy={complete && preview === null}>
      {!complete ? (
        <p>Choose a day and a time to see when it runs.</p>
      ) : preview === null ? (
        <p>Working out the next runs…</p>
      ) : "why" in preview ? (
        <p className="dialog-refusal">{preview.why}</p>
      ) : (
        <table>
          <caption>Next runs</caption>
          <thead>
            <tr>
              <th scope="col">
                {schedule.timezone}
                {elsewhere ? "" : " (your time)"}
              </th>
              {elsewhere ? <th scope="col">Your time ({local})</th> : null}
            </tr>
          </thead>
          <tbody>
            {preview.next.map((at) => (
              <tr key={at}>
                <td>{timeIn(at, schedule.timezone)}</td>
                {elsewhere ? <td>{timeIn(at, local)}</td> : null}
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

/** What a run has to work with on this host, and when it cannot run at all: only told here, and set in Settings. */
function HostNotes({ bridge, canHostCapabilities }: { bridge: Bridge; canHostCapabilities: boolean }) {
  const [capabilities, setCapabilities] = useState<HostCapabilitiesView | string | null>(null);
  useEffect(() => {
    if (!canHostCapabilities) return;
    let latest = true;
    void tell(bridge, { op: "hostCapabilitiesGet" }).then((answer) => {
      if (latest) setCapabilities(answer.ok ? answer.view : answer.why);
    });
    return () => {
      latest = false;
    };
  }, [bridge, canHostCapabilities]);
  const statusOf = (kind: (typeof CAPABILITIES)[number]["kind"]) => {
    if (!canHostCapabilities) return "not told by this host";
    if (capabilities === null) return "reading…";
    if (typeof capabilities === "string") return `could not be read: ${capabilities}`;
    const short = capabilities.rows.some((row) => row.capability === kind && row.reason !== NOT_INSTALLED && needsAttention(row));
    return `${INTEGRATIONS[capabilities.settings[kind]]}${short ? ", not ready for every harness (see App settings)" : ""}`;
  };
  return (
    <section className="routine-host" aria-label="What a run can use">
      <dl>
        {CAPABILITIES.map(({ kind, title }) => (
          <div key={kind} data-capability={kind}>
            <dt>{title}</dt>
            <dd>{statusOf(kind)}</dd>
          </div>
        ))}
      </dl>
      <ul>
        <li>Routines run while this machine and its ConsensFlow host are on.</li>
        <li>Computer Use works only while a connected ConsensFlow window supervises it. A run nobody watches goes on without it.</li>
      </ul>
    </section>
  );
}

/** Writes a new routine, or changes `routine`. */
export function RoutineForm({
  bridge,
  project,
  routine,
  regular,
  hasCoordinator,
  canHostCapabilities,
  canOnDemand = false,
  onUnsaved,
  onSaved,
  onCancel,
}: {
  bridge: Bridge;
  project: ProjectView;
  routine: RoutineView | null;
  /** The Counsels a routine may ask. */
  regular: readonly MemberView[];
  hasCoordinator: boolean;
  canHostCapabilities: boolean;
  /** Whether the host takes a routine without a schedule. One that is on demand already can always be changed. */
  canOnDemand?: boolean | undefined;
  /** Told whether something is written here that is not saved. */
  onUnsaved: (unsaved: boolean) => void;
  onSaved: (told: RoutineView) => void;
  onCancel: () => void;
}) {
  const names = regular.map((one) => one.name);
  const [first] = useState<RoutineDraft>(() => (routine ? draftOfRoutine(routine.routine, names) : newDraft(names)));
  const [draft, setDraft] = useState(first);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const [zones] = useState(() => timeZones(first.schedule.timezone));
  const ids = useId();
  const addTime = useRef<HTMLButtonElement>(null);

  const set = (more: Partial<RoutineDraft>) => setDraft((was) => ({ ...was, ...more }));
  const setSchedule = (more: Partial<RoutineSchedule>) => setDraft((was) => ({ ...was, schedule: { ...was.schedule, ...more } }));
  const { schedule } = draft;
  const choosesMode = canOnDemand || first.onDemand || draft.onDemand;

  // A Counsel may leave while the form is open: whoever is asked is always one of those shown.
  const spec = specOfRoutine({ ...draft, members: draft.members.filter((name) => names.includes(name)) }, hasCoordinator);
  const gone = (routine?.routine.members ?? []).filter((name) => !names.includes(name));
  const notCoordinated = whyNotCoordinated(spec.members, hasCoordinator);
  const losesCoordination = notCoordinated !== null && draft.coordinated && routine?.routine.coordinated === true;
  const missing = missingIn(spec);

  const comparable = (one: RoutineDraft) => (one.onDemand ? { ...one, schedule: ON_DEMAND_SCHEDULE, enabled: false } : one);
  const unsaved = JSON.stringify(comparable(draft)) !== JSON.stringify(comparable(first));
  const tellUnsaved = useRef(onUnsaved);
  tellUnsaved.current = onUnsaved;
  useEffect(() => tellUnsaved.current(unsaved), [unsaved]);

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || missing) return;
    setBusy(true);
    setRefused(null);
    const answer = await changeRoutine(bridge, project.slug, { call: "routineSave", ...(routine ? { id: routine.id } : {}), routine: spec });
    setBusy(false);
    if (typeof answer === "string") setRefused(answer);
    else onSaved(answer);
  };

  return (
    <form className="routine-form" onSubmit={(event) => void save(event)}>
      <div className="dialog-form routine-fields">
        <label>
          Name
          <input autoFocus value={draft.name} maxLength={NAME_MOST} placeholder="Morning check" autoComplete="off" onChange={(event) => set({ name: event.target.value })} />
        </label>
        <label>
          What it asks
          <textarea
            rows={5}
            value={draft.prompt}
            placeholder="Read what changed since yesterday, and say what needs a look."
            onChange={(event) => set({ prompt: event.target.value })}
          />
        </label>

        <fieldset className="project-section">
          <legend>Counsels</legend>
          <div className="routine-choices">
            {regular.map((one) => {
              const chosen = spec.members.includes(one.name);
              return (
                <label key={one.name} className="choice-row" style={speaker(accentOf(one.name, regular))}>
                  <input
                    type="checkbox"
                    checked={chosen}
                    disabled={!chosen && spec.members.length >= MEMBERS_MOST}
                    onChange={() => set({ members: names.filter((name) => (name === one.name ? !chosen : spec.members.includes(name))) })}
                  />
                  <span>
                    <span className="routine-member">@{one.name}</span>
                    {one.stopped ? " (stopped: start it before it can be asked)" : ""}
                  </span>
                </label>
              );
            })}
          </div>
          {gone.length > 0 ? (
            <p className="dialog-help" role="note">
              {listed(gone.map((name) => `@${name}`))} can no longer be asked, and {gone.length === 1 ? "is" : "are"} left out when you save.
            </p>
          ) : null}
          <label className="choice-row">
            <input
              type="checkbox"
              checked={spec.coordinated}
              disabled={notCoordinated !== null}
              aria-describedby={`${ids}-coordinated`}
              onChange={(event) => set({ coordinated: event.target.checked })}
            />
            <span>Coordinate in Consensus (@coordinator)</span>
            <span className="dialog-help" id={`${ids}-coordinated`}>
              {notCoordinated ?? "The Consensus Coordinator brings their reports together as one synthesis. Without it you get each report as it was written."}
              {losesCoordination ? <strong> If you save now, coordination is turned off.</strong> : null}
            </span>
          </label>
        </fieldset>

        <fieldset className="project-section">
          <legend>Schedule</legend>
          {choosesMode ? (
            <div className="routine-choices" role="radiogroup" aria-label="When it runs">
              <label className="choice-row">
                <input type="radio" name={`${ids}-mode`} checked={!draft.onDemand} onChange={() => set({ onDemand: false })} />
                Scheduled
              </label>
              <label className="choice-row">
                <input
                  type="radio"
                  name={`${ids}-mode`}
                  aria-describedby={draft.onDemand ? `${ids}-on-demand` : undefined}
                  checked={draft.onDemand}
                  onChange={() => set({ onDemand: true })}
                />
                On demand
              </label>
            </div>
          ) : null}
          {draft.onDemand ? (
            <p className="dialog-help" id={`${ids}-on-demand`}>
              Runs only when you press Run now.
            </p>
          ) : (
            <>
              <div className="routine-days" role="group" aria-label="Days">
                {WEEKDAYS.map((day) => {
                  const on = schedule.days.includes(day);
                  return (
                    <button
                      key={day}
                      type="button"
                      aria-pressed={on}
                      aria-label={dayName(day)}
                      onClick={() => setSchedule({ days: WEEKDAYS.filter((one) => (one === day ? !on : schedule.days.includes(one))) })}
                    >
                      {shortDay(day)}
                    </button>
                  );
                })}
              </div>
              <div className="routine-schedule">
                <div className="routine-field">
                  <span id={`${ids}-times`}>Times</span>
                  <div
                    className="routine-times"
                    role="group"
                    aria-labelledby={`${ids}-times`}
                    // Put in order once the keyboard leaves them, never under the one being typed.
                    onBlur={(event) => {
                      if (!event.currentTarget.contains(event.relatedTarget)) setSchedule({ times: [...schedule.times].sort((a, b) => Number(a === "") - Number(b === "") || a.localeCompare(b)) });
                    }}
                  >
                    {schedule.times.map((time, at) => (
                      <span key={at} className="routine-time">
                        <input
                          type="time"
                          aria-label={`Time ${at + 1}`}
                          value={time}
                          onChange={(event) => setSchedule({ times: schedule.times.map((one, i) => (i === at ? event.target.value : one)) })}
                        />
                        {schedule.times.length > 1 ? (
                          <button
                            type="button"
                            className="quiet-button"
                            aria-label={`Remove ${time || `time ${at + 1}`}`}
                            onClick={() => {
                              setSchedule({ times: schedule.times.filter((_, i) => i !== at) });
                              addTime.current?.focus();
                            }}
                          >
                            ×
                          </button>
                        ) : null}
                      </span>
                    ))}
                    <button type="button" className="quiet-button" ref={addTime} onClick={() => setSchedule({ times: [...schedule.times, ""] })}>
                      Add time
                    </button>
                  </div>
                </div>
                <label>
                  Time zone
                  <select value={schedule.timezone} onChange={(event) => setSchedule({ timezone: event.target.value })}>
                    {zones.map((zone) => (
                      <option key={zone}>{zone}</option>
                    ))}
                  </select>
                </label>
              </div>
              <Preview bridge={bridge} project={project.slug} schedule={scheduleOf(schedule)} />
            </>
          )}
        </fieldset>

        <fieldset className="project-section">
          <legend>Advanced</legend>
          <label className="routine-timeout">
            Timeout, in minutes
            <input
              type="number"
              min={TIMEOUT.least}
              max={TIMEOUT.most}
              step={1}
              value={draft.timeout}
              aria-describedby={`${ids}-timeout`}
              onChange={(event) => set({ timeout: event.target.value })}
            />
            <span className="dialog-help" id={`${ids}-timeout`}>
              How long a run waits for replies, {TIMEOUT.least} to {TIMEOUT.most}. It then goes on with those it has.
            </span>
          </label>
          {draft.onDemand ? null : (
            <label className="choice-row">
              <input type="checkbox" checked={draft.enabled} onChange={(event) => set({ enabled: event.target.checked })} />
              <span>On: runs by itself on this schedule</span>
              <span className="dialog-help">Off, it runs only when you press Run now.</span>
            </label>
          )}
        </fieldset>

        <HostNotes bridge={bridge} canHostCapabilities={canHostCapabilities} />
      </div>

      <div className="dialog-actions">
        {refused ? (
          <p className="dialog-refusal" role="alert">
            {refused}
          </p>
        ) : missing ? (
          <p className="dialog-note" id={`${ids}-missing`}>
            {missing}
          </p>
        ) : null}
        <button type="button" className="quiet-button" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" className="primary-button" disabled={busy || missing !== null} aria-describedby={missing ? `${ids}-missing` : undefined}>
          {busy ? "Saving…" : "Save routine"}
        </button>
      </div>
    </form>
  );
}
