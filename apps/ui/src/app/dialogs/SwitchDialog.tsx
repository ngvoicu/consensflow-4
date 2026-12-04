import { useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { pickWaits, useModels } from "../models";
import type { MemberDraft } from "../projectForms";
import { emptyDraft, MemberFields, runsOnWords, useHarnesses } from "./MemberFields";

/**
 * Switch: the Chief or a lead, to another harness or another model, on a new conversation the
 * board hands what is open (ConsensFlow 3's, for a lead too). Its terminal is closed after its
 * turn, or now, cutting the turn off. The earlier conversations stay readable: cf4 history.
 */
export function SwitchDialog({ bridge, project, member, onSaid, onClose }: { bridge: Bridge; project: string; member: MemberView; onSaid: (words: string) => void; onClose: () => void }) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const [draft, setDraft] = useState<MemberDraft>(emptyDraft(member.name));
  const [now, setNow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const who = member.role === "chief" ? "the Chief" : member.name;
  const same = draft.harness === member.harness && draft.model === (member.modelName ?? member.model ?? "") && draft.effort === (member.effort ?? "");
  const waits = same && draft.harness !== "" ? "It runs on that now: pick another harness or model." : pickWaits(draft, models.reads[draft.harness], null);
  const send = async () => {
    if (waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, project, { call: "memberSwitch", name: member.name, harness: draft.harness, model: draft.model === "" ? null : draft.model, effort: draft.model === "" || draft.effort === "" ? null : draft.effort, read: draft.read, now });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      const switched = answer.reply.member;
      onSaid(
        switched.switchingTo
          ? `${switched.name} is switched to ${switched.switchingTo} once its turn ends: a new conversation, handed what is open.`
          : `${switched.name} is switched to ${runsOnWords(switched)}: a new conversation, handed what is open.`,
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
          {member.name} runs on {runsOnWords(member)}. Switched, it starts on a new conversation on what you pick here, and the board hands it what is open: its work, what waits for it, your last words on the board. It reads its earlier conversations with cf4 history. Switching back is the same.
        </p>
        <MemberFields draft={draft} harnesses={harnesses} models={models} onChange={setDraft} about={`the switch of ${member.name}`} />
        <fieldset className="switch-when">
          <legend>If it is in the middle of a turn</legend>
          <label className="own-hands">
            <input type="radio" name="switch-when" checked={!now} onChange={() => setNow(false)} />
            Let it finish its turn, then switch
          </label>
          <label className="own-hands">
            <input type="radio" name="switch-when" checked={now} onChange={() => setNow(true)} />
            Switch now, cutting its turn off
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
            Switch
          </button>
        </div>
      </form>
    </Dialog>
  );
}
