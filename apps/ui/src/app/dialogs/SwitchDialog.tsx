import { useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { type Own, pickWaits, useModels } from "../models";
import type { MemberDraft } from "../projectForms";
import { emptyDraft, MemberFields, runsOnWords, useHarnesses } from "./MemberFields";

/**
 * Switch: the Chief or a lead, to another harness or another model, or to a new session on what
 * it runs now, which is what the form opens on: sent as it is, whatever its list says now, so a
 * new session waits on no read. The new conversation is handed what is open by the board (ConsensFlow 3's, for a
 * lead too) unless the person asks for none: then it starts empty and waits. Its terminal is
 * closed after its turn, or now, cutting the turn off. The earlier conversations stay readable:
 * cf4 history.
 *
 * `onDeferred`, where given, is told of a switch put off to the turn's end in place of `onSaid`:
 * for where the member's own `switchingTo` says the wait while it lasts, and words kept past it
 * would say a wait that is over.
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
  onSaid: (words: string) => void;
  onDeferred?: (() => void) | undefined;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  // What it runs on as the dialog was opened on it. Its arguments are not the form's to clear.
  const [own] = useState<NonNullable<Own>>({ harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null });
  const [draft, setDraft] = useState<MemberDraft>({ ...emptyDraft(member.name), harness: own.harness, model: own.model, effort: own.effort });
  const [now, setNow] = useState(false);
  const [readHistory, setReadHistory] = useState(true);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const who = member.role === "chief" ? "Chief of Staff" : `@${member.name}`;
  // The pick is what it runs on now: not a switch, a new session on the same harness, model and effort.
  const same = draft.harness === own.harness && draft.model === own.model && draft.effort === own.effort;
  const waits = pickWaits(draft, models.reads[draft.harness], own);
  // No turn can be under way in a terminal that is not running: nothing to wait for or cut off.
  const midTurn = member.running;
  const send = async () => {
    if (waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, project, { call: "memberSwitch", name: member.name, harness: draft.harness, model: draft.model === "" ? null : draft.model, effort: draft.model === "" || draft.effort === "" ? null : draft.effort, read: draft.read, now: now && midTurn, skip_history: !readHistory });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      const switched = answer.reply.member;
      if (switched.switchingTo && onDeferred) {
        onDeferred();
        onClose();
        return;
      }
      const handed = readHistory ? "" : ", with no handover";
      onSaid(
        same
          ? switched.switchingTo
            ? `Starting a new session for @${switched.name} after the current turn ends${handed}.`
            : `Started a new session for @${switched.name} on ${runsOnWords(switched)}${handed}.`
          : switched.switchingTo
            ? `Switching @${switched.name} to ${switched.switchingTo} after the current turn ends${handed}.`
            : `Switched @${switched.name} to ${runsOnWords(switched)} on a fresh session${handed}.`,
      );
    }
    onClose();
  };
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
          @{member.name} currently runs {runsOnWords(member)}. Keep that for a new session on it, or pick another harness or model to switch. Either way it starts a fresh session, and earlier conversations stay in History.
        </p>
        <MemberFields draft={draft} harnesses={harnesses} models={models} onChange={setDraft} about={`the switch of ${member.name}`} fresh={false} />
        {midTurn ? (
          <fieldset className="switch-when">
            <legend>If it is in the middle of a turn</legend>
            <label className="own-hands">
              <input type="radio" name="switch-when" checked={!now} onChange={() => setNow(false)} />
              {same ? "Let it finish its turn, then start the new session" : "Let it finish its turn, then switch"}
            </label>
            <label className="own-hands">
              <input type="radio" name="switch-when" checked={now} onChange={() => setNow(true)} />
              {same ? "Start it now, cutting its turn off" : "Switch now, cutting its turn off"}
            </label>
          </fieldset>
        ) : null}
        <label className="own-hands">
          <input type="checkbox" aria-label={`Read earlier history: the switch of ${member.name}`} checked={readHistory} onChange={(event) => setReadHistory(event.target.checked)} />
          Read earlier history
          <span className="dialog-help">
            On: the new session opens with a handover asking it to read its earlier history. Off: it starts empty at 0 tokens, with no handover, and waits for your message.
          </span>
        </label>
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
            {same ? "New session" : "Switch"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
