import { useId, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { type Own, pickWaits, useModels } from "../models";
import type { MemberDraft } from "../projectForms";
import { type MoveWords, SWITCH_NOW_CONSEQUENCES, switchOutcomeWords } from "../words";
import { emptyDraft, MemberFields, runsOnWords, useHarnesses } from "./MemberFields";

export function canSwitchMember(member: MemberView): boolean {
  const status = member.availability;
  if (status.state === "blocked") return status.actions?.includes("switch") === true;
  return status.state !== "stopping";
}

/**
 * Switch: the Chief, a lead or Counsel, to another harness or another model, or to a new session
 * on what it runs now, which is what the form opens on: sent as it is, whatever its list says now,
 * so a new session waits on no read. By default ("Continue with context") the board writes a
 * reference handover from persisted records; "Start fresh" writes no handover. Its terminal is
 * ended after its turn (when not at rest), or cut immediately. Earlier conversations stay readable
 * in History (`cf4 history`).
 *
 * `onDeferred`, where given, is told of a switch put off to the turn's end in place of `onSaid`:
 * for where the member's own pending switch line says the wait while it lasts, and words kept past
 * it would say a wait that is over.
 */
export function SwitchDialog({
  bridge,
  project,
  member,
  onSaid,
  onDeferred,
  onClose,
}: {
  bridge: Bridge;
  project: string;
  member: MemberView;
  onSaid: (words: string, tone?: MoveWords["tone"]) => void;
  onDeferred?: (() => void) | undefined;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const idPrefix = useId();
  // What it runs on as the dialog was opened on it. Its arguments are not the form's to clear.
  const [own] = useState<NonNullable<Own>>({ harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null });
  const [draft, setDraft] = useState<MemberDraft>({ ...emptyDraft(member.name), harness: own.harness, model: own.model, effort: own.effort });
  const [now, setNow] = useState(false);
  const [continueWithContext, setContinueWithContext] = useState(true);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const who = member.role === "chief" ? "Chief of Staff" : `@${member.name}`;
  // The pick is what it runs on now: not a switch, a new session on the same harness, model and effort.
  const same = draft.harness === own.harness && draft.model === own.model && draft.effort === own.effort;
  const blocked = member.availability.state === "blocked";
  const waits = !canSwitchMember(member)
    ? "Switch is unavailable until the host confirms it is safe."
    : blocked && same
      ? "Pick a different harness or model to switch."
      : pickWaits(draft, models.reads[draft.harness], own);
  // Gate timing choice on the host's rest signal, not merely whether a terminal is running (`SW-02`).
  const midTurn = !member.atRest;
  const pending = member.pendingSwitch;

  const finishSwitched = (
    reply: Extract<Extract<Awaited<ReturnType<typeof ask>>, { ok: true }>["reply"], { reply: "memberSwitched" }>,
    opts: { same: boolean; skipHistory: boolean },
  ) => {
    const switched = reply.member;
    const start = reply.start;
    const isDeferred = start?.kind === "deferred" || (start === undefined && Boolean(switched.pendingSwitch || switched.switchingTo));
    if (isDeferred && onDeferred) {
      onDeferred();
      onClose();
      return;
    }
    const outcome = switchOutcomeWords(switched, start, opts);
    onSaid(outcome.text, outcome.tone);
    onClose();
  };

  const send = async () => {
    if (waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, project, {
      call: "memberSwitch",
      name: member.name,
      harness: draft.harness,
      model: draft.model === "" ? null : draft.model,
      effort: draft.model === "" || draft.effort === "" ? null : draft.effort,
      read: draft.read,
      now: now && midTurn,
      skip_history: !continueWithContext,
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      finishSwitched(answer.reply, { same, skipHistory: !continueWithContext });
      return;
    }
    onClose();
  };

  const switchNow = async () => {
    if (!pending || !canSwitchMember(member)) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, project, { call: "memberSwitchNow", name: member.name });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      finishSwitched(answer.reply, { same: false, skipHistory: pending.skipHistory });
      return;
    }
    onClose();
  };

  const continueHelpId = `${idPrefix}-continue-help`;
  const freshHelpId = `${idPrefix}-fresh-help`;
  const cutHelpId = `${idPrefix}-cut-help`;

  return (
    <Dialog labelledBy="switch-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <h2 id="switch-title">Switch {who}</h2>
        <p className="dialog-help">
          @{member.name} currently runs {runsOnWords(member)}.{" "}
          {blocked
            ? "Switch changes the configuration. The member stays blocked until a retry succeeds. Earlier conversations stay in History."
            : "Keep that for a new session on it, or pick another harness or model to switch. Either way it starts a fresh session, and earlier conversations stay in History."}
        </p>
        {pending && canSwitchMember(member) ? (
          <div className="switch-pending" role="group" aria-label={`Pending switch for ${member.name}`}>
            <p className="switch-pending-head">
              <strong>Pending switch:</strong> {pending.to}
              {pending.skipHistory ? " (Start fresh)" : " (Continue with context)"}
            </p>
            {pending.waitingOn ? (
              <p className="dialog-help">Waiting on: {pending.waitingOn}.</p>
            ) : null}
            <p className="dialog-help">{SWITCH_NOW_CONSEQUENCES}</p>
            <div className="switch-pending-actions">
              <button
                type="button"
                className="danger-button"
                disabled={busy}
                onClick={() => void switchNow()}
              >
                {busy ? "Switching…" : "Switch now"}
              </button>
            </div>
          </div>
        ) : null}
        <MemberFields draft={draft} harnesses={harnesses} models={models} onChange={setDraft} about={`the switch of ${member.name}`} fresh={false} />
        {midTurn ? (
          <fieldset className="switch-when">
            <legend>If it is in the middle of a turn</legend>
            <label className="choice-row">
              <input type="radio" name="switch-when" checked={!now} onChange={() => setNow(false)} />
              {same ? "Let it finish its turn, then start the new session" : "Let it finish its turn, then switch"}
            </label>
            <label className="choice-row">
              <input type="radio" name="switch-when" aria-describedby={cutHelpId} checked={now} onChange={() => setNow(true)} />
              {same ? "Start it now, cutting its turn off" : "Switch now, cutting its turn off"}
              <span id={cutHelpId} className="dialog-help">
                {SWITCH_NOW_CONSEQUENCES}
              </span>
            </label>
          </fieldset>
        ) : null}
        <fieldset className="switch-context">
          <legend>New session context</legend>
          <label className="choice-row">
            <input
              type="radio"
              name="switch-context"
              value="continue"
              aria-label="Continue with context"
              aria-describedby={continueHelpId}
              checked={continueWithContext}
              onChange={() => setContinueWithContext(true)}
            />
            Continue with context
            <span id={continueHelpId} className="dialog-help">
              Sends a reference handover summarizing recent conversation and open board work; earlier conversations stay in History.
            </span>
          </label>
          <label className="choice-row">
            <input
              type="radio"
              name="switch-context"
              value="fresh"
              aria-label="Start fresh"
              aria-describedby={freshHelpId}
              checked={!continueWithContext}
              onChange={() => setContinueWithContext(false)}
            />
            Start fresh
            <span id={freshHelpId} className="dialog-help">
              Starts a new session with no handover; earlier conversations stay in History.
            </span>
          </label>
        </fieldset>
        {waits ? (
          <p className="dialog-note model-wait" role="status">
            {waits[0]?.toUpperCase()}
            {waits.slice(1)}
          </p>
        ) : null}
        {harnessProblem ? (
          <p className="dialog-refusal" role="alert">
            {harnessProblem}
          </p>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || waits !== null}>
            {same && !blocked ? "New session" : "Switch"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
