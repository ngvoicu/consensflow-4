import { Fragment, type ReactNode, useEffect, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { HarnessView } from "../bindings/HarnessView";
import type { ProjectView } from "../bindings/ProjectView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Dialog } from "./parts";
import { CONTRIBUTOR_WARNING, defaultModel, modelOf, optionText, type Own, pickWaits, readWords, revalidated, useModels } from "./models";
import { DESCRIPTION_MOST, DESIGNER_HARNESS, designerHarness, draftOf, LEADS_MOST, NAME_MOST, NAME_PREFIX, nameFromFolder, type MemberDraft, roleName, roleWords, rolesOf, specOf, TAKING_ROLES, type TakingRole, takesTasks, TIERS } from "./projectForms";
import { type SlotCard, SlotGrid } from "./SlotGrid";
import { fillSuggested, type SuggestedFill } from "./suggested";
import type { Tier } from "../bindings/Tier";
import { harnessName } from "./words";

/** The harnesses this host runs, asked for as a dialog opens. */
function useHarnesses(bridge: Bridge): { harnesses: HarnessView[] | null; problem: string | null } {
  const [harnesses, setHarnesses] = useState<HarnessView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    void ask(bridge, null, { call: "harnesses" }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "harnesses") {
        setHarnesses(answer.reply.harnesses);
      } else {
        setProblem(answer.ok ? "the host answered something else" : answer.why);
      }
    });
    return () => {
      current = false;
    };
  }, [bridge]);
  return { harnesses, problem };
}

/**
 * A dialog of one line of text for a project, its name or its description: Enter saves it,
 * Escape or Cancel leaves it as it was. What the board refuses is said under the field,
 * which keeps what was typed.
 */
export function FieldDialog({
  title,
  help,
  label,
  start,
  most,
  required,
  save,
  onSave,
  onClose,
}: {
  title: string;
  help: string;
  label: string;
  start: string;
  most: number;
  required: boolean;
  save: string;
  /** Saves the text; answers with what was refused, or nothing when it went through. */
  onSave: (text: string) => Promise<string | null>;
  onClose: () => void;
}) {
  const [text, setText] = useState(start);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // Opened on what the project has now, the text selected to be typed over.
  useEffect(() => {
    field.current?.select();
  }, []);
  const submit = async () => {
    setBusy(true);
    const refused = await onSave(text);
    setBusy(false);
    if (refused === null) {
      onClose();
    } else {
      setRefusal(refused);
    }
  };
  return (
    <Dialog kind="settings" labelledBy="field-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        <h2 id="field-title">{title}</h2>
        <p className="dialog-help">{help}</p>
        <label>
          {label}
          <input ref={field} value={text} onChange={(event) => setText(event.target.value)} required={required} maxLength={most} autoComplete="off" spellCheck={false} autoFocus />
        </label>
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy}>
            {save}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** Rename a project: the name it is shown by. Its folder and its short name stay. */
export function RenameDialog({ bridge, project, onSaid, onClose }: { bridge: Bridge; project: ProjectView; onSaid: (words: string) => void; onClose: () => void }) {
  return (
    <FieldDialog
      title="Rename project"
      help={`The name shows in the list and over the board. The project's folder stays where it is, and so does everything in it. For cf4 it stays ${project.slug}.`}
      label="Name"
      start={project.name}
      most={NAME_MOST}
      required
      save="Rename"
      onSave={async (text) => {
        const answer = await ask(bridge, project.slug, { call: "projectRename", name: text.trim() });
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectRenamed") {
          const { project: now, was } = answer.reply;
          onSaid(was === now.name ? `${now.name} keeps its name.` : `${was} is now ${now.name}.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}

/** One line under a project's name in the list, the person's alone. */
export function DescribeDialog({ bridge, project, onSaid, onClose }: { bridge: Bridge; project: ProjectView; onSaid: (words: string) => void; onClose: () => void }) {
  return (
    <FieldDialog
      title="Project description"
      help="One line under the project's name in the list, for you alone: no agent is told it. Leave it empty to take it away."
      label="Description"
      start={project.description ?? ""}
      most={DESCRIPTION_MOST}
      required={false}
      save="Save"
      onSave={async (text) => {
        const answer = await ask(bridge, project.slug, { call: "projectDescribe", description: text.trim() });
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectDescribed") {
          const now = answer.reply.project;
          onSaid(now.description === null ? `${now.name} has no description.` : `The description of ${now.name} is saved.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}

/** Each harness's models as the dialog read them, and a Refresh of one. */
type Models = ReturnType<typeof useModels>;

/**
 * What a member runs on: its harness, then a model from the list that harness itself gives
 * (read as the dialog opens; Refresh reads it again, and the pick is checked against the new
 * list), then an effort the model lists. No arguments are typed: trust and "don't ask" are
 * each harness's adapter's. Arguments a member was given before are shown as they are, but
 * for its model and effort, which the host reads out of them, and can be cleared.
 */
export function MemberFields({
  draft,
  harnesses,
  models,
  onChange,
  about,
  fresh = true,
  harnessLocked = false,
  designer = false,
}: {
  draft: MemberDraft;
  harnesses: HarnessView[] | null;
  models: Models;
  onChange: (draft: MemberDraft) => void;
  about: string;
  /** A member being added: given its harness's default model as the list comes. One being changed keeps what it has. */
  fresh?: boolean;
  /** A Chief or a lead being changed: another harness is a Switch, not a change. */
  harnessLocked?: boolean;
  /** The image designer: on Codex, with no model or effort to pick. */
  designer?: boolean;
}) {
  const known = harnesses ?? [];
  const designerId = designerHarness(known);
  // The image designer runs on the image-capable harness with its own image model: nothing to pick.
  useEffect(() => {
    if (designer && (draft.harness !== designerId || draft.model !== "" || draft.effort !== "")) {
      onChange({ ...draft, harness: designerId, model: "", effort: "", read: null, args: [] });
    }
  }, [designer, designerId]); // eslint-disable-line react-hooks/exhaustive-deps
  // What a member already on the board runs on, as the form was opened on it: kept as it is
  // until another is picked, its harness's own model too.
  const [own] = useState<Own>(fresh ? null : { harness: draft.harness, model: draft.model, effort: draft.effort, read: null });
  const ownKept = own !== null && own.model === "" && own.harness === draft.harness && draft.model === "";
  // What checking the pick against a list read again changed, said beside it.
  const [changed, setChanged] = useState<string | null>(null);
  // A member on a harness this host does not list is still shown as it is.
  const listed = known.some((one) => one.id === draft.harness) || draft.harness === ""
    ? known
    : [...known, { id: draft.harness, displayName: harnessName(draft.harness), installed: false, canGenerateImages: false, supportsMcp: false }];
  const read = draft.harness === "" ? undefined : models.reads[draft.harness];
  const reading = draft.harness !== "" && (!read || read.state === "reading");
  const listing = read?.state === "read" ? read.listing : null;
  const token = read?.state === "read" ? read.read : null;
  const fallback = listing ? defaultModel(listing) : null;
  const fallbackModel = fallback ? modelOf(fallback) : null;
  // A member with no model picked is given the harness's own default once its list is read.
  useEffect(() => {
    if (!ownKept && draft.harness !== "" && draft.model === "" && fallback && fallbackModel) {
      onChange({ ...draft, model: fallbackModel, effort: fallback.defaultEffort ?? "", read: token });
    }
    // Only a new list or a model taken away gives a default.
  }, [draft.harness, draft.model, fallbackModel, token]); // eslint-disable-line react-hooks/exhaustive-deps
  // A pick checked against each new read: on Refresh, and the list the dialog opened on.
  useEffect(() => {
    const now = revalidated(draft, read);
    if (now) {
      setChanged(now.said);
      onChange({ ...draft, ...now.pick });
    }
    // Only a new read, or another model, is checked again.
  }, [token, draft.model]); // eslint-disable-line react-hooks/exhaustive-deps
  const chosen = listing?.models.find((one) => modelOf(one) === draft.model) ?? null;
  // A model not in the list now (or the list could not be read): its own is kept as it is;
  // one picked here waits for another to be picked.
  const unlisted = draft.model !== "" && !chosen;
  const itsOwn = own !== null && own.harness === draft.harness && own.model === draft.model;
  const said = draft.harness === "" ? null : readWords(draft.harness, read);
  if (designer) {
    return <p className="dialog-note">Runs on {harnessName(designerId, known)}, which draws with its own image model: no model, effort or tier to pick.</p>;
  }
  return (
    <>
      <label>
        Harness
        <select
          aria-label={`Harness for ${about}`}
          value={draft.harness}
          disabled={harnessLocked}
          onChange={(event) => {
            setChanged(null);
            // A harness's arguments are its own: none goes to another.
            onChange({ ...draft, harness: event.target.value, model: "", effort: "", read: null, args: [] });
          }}
          required
        >
          {draft.harness === "" ? <option value="">choose one</option> : null}
          {listed.map((one) => (
            <option key={one.id} value={one.id}>
              {harnessName(one.id, known)}
              {one.installed ? "" : " (not found on this computer)"}
            </option>
          ))}
        </select>
      </label>
      <label>
        Model
        <span className="model-pick">
          <select
            aria-label={`Model for ${about}`}
            value={draft.model}
            disabled={draft.harness === "" || (reading && !unlisted && !ownKept)}
            onChange={(event) => {
              const picked = listing?.models.find((one) => modelOf(one) === event.target.value);
              setChanged(null);
              onChange({ ...draft, model: event.target.value, effort: picked?.defaultEffort ?? "", read: token });
            }}
            required={!ownKept}
          >
            {draft.model === "" ? <option value="">{ownKept ? "the harness's own (none named)" : draft.harness === "" ? "choose a harness first" : reading ? "reading…" : "choose one"}</option> : null}
            {unlisted ? (
              <option value={draft.model}>
                {draft.model} ({itsOwn ? "its own; " : ""}not in the list now)
              </option>
            ) : null}
            {(listing?.models ?? []).map((one) => (
              <option key={modelOf(one)} value={modelOf(one)} disabled={one.disabled === true}>
                {optionText(one, one === fallback)}
              </option>
            ))}
          </select>
          <button type="button" className="quiet-button" aria-label={`Refresh the models for ${about}`} disabled={draft.harness === "" || reading} onClick={() => models.refresh(draft.harness)}>
            Refresh
          </button>
        </span>
      </label>
      {said ? (
        <p className="dialog-note model-read" role="status">
          {said}
        </p>
      ) : null}
      {changed ? (
        <p className="dialog-note model-read" role="status">
          {changed}
        </p>
      ) : null}
      {chosen?.contributor ? <p className="dialog-note">{CONTRIBUTOR_WARNING}</p> : null}
      <label>
        Effort
        <select
          aria-label={`Effort for ${about}`}
          value={draft.effort}
          disabled={!chosen || chosen.efforts.length === 0}
          onChange={(event) => {
            setChanged(null);
            onChange({ ...draft, effort: event.target.value });
          }}
        >
          <option value="">{!chosen ? (unlisted && draft.effort ? draft.effort : "pick a model first") : chosen.efforts.length === 0 ? "no effort to pick" : "the harness's own"}</option>
          {(chosen?.efforts ?? []).map((effort) => (
            <option key={effort} value={effort}>
              {effort}
              {effort === chosen?.defaultEffort ? " · its default" : ""}
            </option>
          ))}
        </select>
      </label>
      {draft.args.length > 0 ? (
        <p className="member-args">
          Its own arguments, given before: <code>{draft.args.join(" ")}</code>{" "}
          <button type="button" className="quiet-button" aria-label={`Clear the arguments of ${about}`} onClick={() => onChange({ ...draft, args: [] })}>
            Clear
          </button>
        </p>
      ) : null}
    </>
  );
}

const emptyDraft = (name: string): MemberDraft => ({ name, harness: "", model: "", effort: "", read: null, args: [], ownHands: false, role: "worker", tier: "" });

/** What a member runs on, as one line: "Pi · openai/gpt-5.6-luna · low". */
const runsOnWords = (member: MemberView) => [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");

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

/**
 * A Chief's or a lead's history (cf4 history --of): what you and it said in each of its
 * conversations, the one it is in and those a Switch ended, kept by the board from its harness's
 * record, with its reasoning where its harness wrote it readably and what was written on the
 * board meanwhile, its tool calls too when you ask for them (--tools); a page at a time, the
 * newest first, or what of it holds some words. What could not be kept, or is not told, is said
 * in each conversation's heading.
 */
export function HistoryDialog({ bridge, project, member, onClose }: { bridge: Bridge; project: string; member: MemberView; onClose: () => void }) {
  const who = member.role === "chief" ? "the Chief" : member.name;
  const [asked, setAsked] = useState<{ page: number; find: string | null; tools: boolean }>({ page: 1, find: null, tools: false });
  const [words, setWords] = useState("");
  const [text, setText] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    void ask(bridge, project, { call: "history", of: member.name, page: asked.page, find: asked.find, tools: asked.tools }).then((answer) => {
      if (gone) {
        return;
      }
      if (answer.ok && answer.reply.reply === "history") {
        setText(answer.reply.text);
        setRefusal(null);
      } else {
        setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      }
    });
    return () => {
      gone = true;
    };
  }, [bridge, project, member.name, asked]);
  // The page's first line says which of how many it is.
  const of = /page (\d+) of (\d+)/.exec(text?.split("\n", 1)[0] ?? "");
  const pages = of ? Number(of[2]) : 1;
  return (
    <Dialog labelledBy="history-title" onClose={onClose}>
      <div className="dialog-form history">
        <h2 id="history-title">History of {who}</h2>
        <p className="dialog-help">
          What you and {member.name} said in each of its conversations, kept by the board from its harness&apos;s record, with its reasoning where its harness wrote it and what was written on the board meanwhile. It reads the same with cf4 history; a new {member.role === "chief" ? "Chief" : "lead"} after a Switch reads it there.
        </p>
        <form
          className="history-find"
          onSubmit={(event) => {
            event.preventDefault();
            const find = words.trim();
            setAsked({ ...asked, page: 1, find: find === "" ? null : find });
          }}
        >
          <input aria-label={`Find in ${member.name}'s history`} placeholder="Words to find" value={words} onChange={(event) => setWords(event.target.value)} />
          <button type="submit" className="quiet-button">
            Find
          </button>
          {asked.find !== null ? (
            <button
              type="button"
              className="quiet-button"
              onClick={() => {
                setWords("");
                setAsked({ ...asked, page: 1, find: null });
              }}
            >
              All of it
            </button>
          ) : null}
          <label className="history-tools">
            <input type="checkbox" aria-label="Tool calls too" checked={asked.tools} onChange={(event) => setAsked({ ...asked, page: 1, tools: event.target.checked })} />
            Tool calls too
          </label>
        </form>
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        {text !== null ? <pre className="history-text">{text}</pre> : <p className="dialog-note">Reading…</p>}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={asked.page >= pages} onClick={() => setAsked({ ...asked, page: asked.page + 1 })}>
            Older
          </button>
          <button type="button" className="quiet-button" disabled={asked.page <= 1} onClick={() => setAsked({ ...asked, page: asked.page - 1 })}>
            Newer
          </button>
          <button type="button" className="primary-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}

/**
 * A member that takes tasks: its role (what it does) and its work tier (which tasks it takes).
 * The tier starts unchosen, and is the person's to choose: nothing gives a model a tier.
 */
export function RoleAndTier({ draft, onChange, about, tierOnly = false }: { draft: MemberDraft; onChange: (draft: MemberDraft) => void; about: string; tierOnly?: boolean }) {
  return (
    <>
      {tierOnly ? null : (
        <label>
          Role
          <select aria-label={`Role of ${about}`} value={draft.role} onChange={(event) => onChange({ ...draft, role: event.target.value as TakingRole })}>
            {TAKING_ROLES.map(({ role, name, does }) => (
              <option key={role} value={role}>
                {name}: {does}
              </option>
            ))}
          </select>
        </label>
      )}
      {draft.role === "designer" ? null : (
        <label>
          Tier
          <select aria-label={`Tier of ${about}`} value={draft.tier} onChange={(event) => onChange({ ...draft, tier: event.target.value as Tier | "" })} required>
            {draft.tier === "" ? <option value="">choose one</option> : null}
            {TIERS.map((tier) => (
              <option key={tier} value={tier}>
                {tier}
              </option>
            ))}
          </select>
        </label>
      )}
    </>
  );
}

/** A Chief's or a lead's "do with your own hands", as a form asks for it. */
export function OwnHands({ draft, onChange, about }: { draft: MemberDraft; onChange: (draft: MemberDraft) => void; about: string }) {
  return (
    <label className="own-hands">
      <input type="checkbox" aria-label={`Do with its own hands: ${about}`} checked={draft.ownHands} onChange={(event) => onChange({ ...draft, ownHands: event.target.checked })} />
      Do with its own hands
      <span className="dialog-help">On: it does the work itself. Off: it gives the work to workers, as tasks. You can change it at any time on its terminal; it is told.</span>
    </label>
  );
}

/**
 * The suggested team's button, and what it said: what the team is, and each member it could
 * not fill. In Project settings, the suggestion waiting to be saved has its own buttons.
 */
function SuggestLine({ suggestion, onSuggest, children }: { suggestion: { about: string; said: string[] } | null; onSuggest: () => void; children?: ReactNode }) {
  return (
    <div className="slot-suggest">
      {suggestion ? (
        <>
          <p className="dialog-help">{suggestion.about}</p>
          {suggestion.said.map((line) => (
            <p key={line} className="dialog-note" role="status">
              {line}
            </p>
          ))}
        </>
      ) : null}
      <p className="slot-suggest-tools">
        {children ?? (
          <button type="button" className="quiet-button" onClick={onSuggest}>
            Suggest a team
          </button>
        )}
      </p>
    </div>
  );
}

/** The next free name of the form `<prefix><n>`. */
const nextName = (prefix: string, taken: string[]) => {
  let n = 1;
  while (taken.includes(`${prefix}${n}`)) {
    n += 1;
  }
  return `${prefix}${n}`;
};

/**
 * A new project: its folder, its name, who the person briefs (a Chief, one to three leads,
 * or both) and its workers, started together. The Chief's and the leads' terminals are
 * started with it, for the person to brief them there.
 */
export function NewProjectDialog({
  bridge,
  chooseFolder,
  onStarted,
  onClose,
}: {
  bridge: Bridge;
  /** Asks the person for a folder with the system's own dialog; not there in a browser. */
  chooseFolder?: (() => Promise<string | null>) | undefined;
  onStarted: (project: ProjectView, said: string) => void;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const [dir, setDir] = useState("");
  const [name, setName] = useState("");
  const [hasChief, setHasChief] = useState(true);
  const [chief, setChief] = useState<MemberDraft>(emptyDraft("chief"));
  const [leads, setLeads] = useState<MemberDraft[]>([]);
  // Each member that takes tasks, with its backup when it is given one.
  const [workers, setWorkers] = useState<Array<{ draft: MemberDraft; backup: MemberDraft | null }>>([]);
  const setWorker = (at: number, change: (was: { draft: MemberDraft; backup: MemberDraft | null }) => { draft: MemberDraft; backup: MemberDraft | null }) =>
    setWorkers((was) => was.map((one, i) => (i === at ? change(one) : one)));
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  // Somebody to brief: a Chief, or a lead.
  const nobody = !hasChief && leads.length === 0;
  // Every member waits for a model picked from a usable list of its harness's.
  const waits =
    [
      ...(hasChief ? [{ about: "the Chief", draft: chief }] : []),
      ...leads.map((draft, at) => ({ about: `lead ${at + 1}`, draft })),
      ...workers.flatMap(({ draft, backup }, at) => [
        ...(draft.role === "designer" ? [] : [{ about: `worker ${at + 1}`, draft }]),
        ...(backup ? [{ about: `the backup of ${draft.name}`, draft: backup }] : []),
      ]),
    ]
      .map(({ about, draft }) => {
        const why = pickWaits(draft, models.reads[draft.harness], null);
        return why ? `${about[0]?.toUpperCase()}${about.slice(1)}: ${why}` : null;
      })
      .find((why) => why !== null) ?? null;

  // Each member placed in its slots once its tier is chosen, its own part where it holds its
  // role; each form drawn in its role's row.
  const draftRoles = (draft: MemberDraft): TakingRole[] => (draft.roles && draft.roles.length > 1 ? draft.roles : [draft.role]);
  const newCards: SlotCard[] = workers.flatMap(({ draft, backup }) =>
    draft.role !== "designer" && draft.tier === ""
      ? []
      : draftRoles(draft).map((role) => ({
          name: draft.name,
          role,
          tier: role === "designer" ? null : (draft.tier as Tier),
          own: role === draft.role,
          runsOn: [harnessName(draft.role === "designer" ? DESIGNER_HARNESS : draft.harness), draft.role === "designer" ? null : draft.model, draft.role === "designer" ? null : draft.effort].filter(Boolean).join(" · "),
          state: "starts with the project",
          backup: backup?.name ?? null,
        })),
  );
  // The role's Remove: that role taken away where it holds more, else the member taken out.
  const removeNew = (card: SlotCard) =>
    setWorkers((was) =>
      was.flatMap((one) => {
        if (one.draft.name !== card.name) {
          return [one];
        }
        const roles = draftRoles(one.draft).filter((role) => role !== card.role);
        const first = roles[0];
        return first === undefined ? [] : [{ ...one, draft: { ...one.draft, role: first, roles: roles.length > 1 ? roles : undefined }, backup: one.backup && { ...one.backup, role: first } }];
      }),
    );
  // The suggested team, into the slots still empty: added as members to start, said.
  const [suggestion, setSuggestion] = useState<{ about: string; said: string[] } | null>(null);
  const suggest = async () => {
    setRefusal(null);
    const answer = await ask(bridge, null, { call: "suggestedTeam" });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply !== "suggestedTeam") {
      return;
    }
    const held = workers.flatMap(({ draft }) => (draft.role !== "designer" && draft.tier === "" ? [] : draftRoles(draft).map((role) => ({ role, tier: role === "designer" ? null : (draft.tier as Tier) }))));
    const names = [chief.name, ...leads.map((one) => one.name), ...workers.flatMap((one) => [one.draft.name, one.backup?.name ?? ""])];
    const installed = (harnesses ?? []).filter((one) => one.installed).map((one) => one.id);
    const { fills, said } = fillSuggested(answer.reply.team, held, names, installed, models.reads);
    setWorkers((was) => [
      ...was,
      ...fills.map((fill) => {
        const draft: MemberDraft = { ...emptyDraft(fill.name), harness: fill.harness, model: fill.model ?? "", effort: fill.effort ?? "", read: fill.read, role: fill.roles[0] ?? "worker", tier: fill.tier ?? "", roles: fill.roles.length > 1 ? fill.roles : undefined };
        return { draft, backup: null };
      }),
    ]);
    setSuggestion({ about: answer.reply.team.about, said: fills.length === 0 ? [...said, "No slot of the suggested team is empty and can be filled here."] : said });
  };
  const newForms: Partial<Record<TakingRole, ReactNode>> = {};
  for (const { role } of TAKING_ROLES) {
    const here = workers.flatMap((worker, at) => (worker.draft.role === role ? [{ ...worker, at }] : []));
    if (here.length === 0) {
      continue;
    }
    newForms[role] = here.map(({ draft, backup, at }) => (
      <Fragment key={at}>
        <fieldset className="staff-add">
          <legend>Worker {at + 1}</legend>
          <label>
            Name
            <input aria-label={`Name of worker ${at + 1}`} value={draft.name} onChange={(event) => setWorker(at, (one) => ({ ...one, draft: { ...one.draft, name: event.target.value } }))} required autoComplete="off" spellCheck={false} />
          </label>
          <RoleAndTier
            draft={draft}
            onChange={(now) =>
              setWorker(at, (one) => ({
                // Another role is its one role now.
                draft: now.role === one.draft.role ? now : { ...now, roles: undefined },
                backup: now.role === "designer" ? null : one.backup && { ...one.backup, role: now.role },
              }))
            }
            about={`worker ${at + 1}`}
          />
          <MemberFields draft={draft} harnesses={harnesses} models={models} onChange={(now) => setWorker(at, (one) => ({ ...one, draft: now }))} about={`worker ${at + 1}`} designer={draft.role === "designer"} />
          <button type="button" className="quiet-button" onClick={() => setWorkers((was) => was.filter((_, i) => i !== at))}>
            Take out
          </button>
        </fieldset>
        {backup ? (
          <fieldset className="staff-add">
            <legend>The backup of {draft.name}</legend>
            <label>
              Name
              <input aria-label={`Name of the backup of ${draft.name}`} value={backup.name} onChange={(event) => setWorker(at, (one) => ({ ...one, backup: one.backup && { ...one.backup, name: event.target.value } }))} required autoComplete="off" spellCheck={false} />
            </label>
            <MemberFields draft={backup} harnesses={harnesses} models={models} onChange={(now) => setWorker(at, (one) => ({ ...one, backup: now }))} about={`the backup of ${draft.name}`} />
            <button type="button" className="quiet-button" onClick={() => setWorker(at, (one) => ({ ...one, backup: null }))}>
              Take out
            </button>
          </fieldset>
        ) : null}
      </Fragment>
    ));
  }

  const start = async () => {
    if (waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, null, {
      call: "projectStart",
      dir: dir.trim(),
      name: name.trim() === "" ? null : name.trim(),
      members: [
        ...(hasChief ? [specOf(chief, "chief")] : []),
        ...leads.map((lead) => specOf(lead, "lead")),
        // A backup comes after its member: its role is its member's, and its tier.
        ...workers.flatMap(({ draft, backup }) => [
          specOf(draft, "taking"),
          ...(backup ? [{ ...specOf({ ...backup, role: draft.role, tier: "" }, "taking"), backupOf: draft.name.trim() }] : []),
        ]),
      ],
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "projectStarted") {
      const { project, chief_failed, not_started } = answer.reply;
      const failed = [...(chief_failed === null ? [] : [`its Chief: ${chief_failed}`]), ...not_started.map((one) => `${one.member}: ${one.why}`)];
      onStarted(project, failed.length === 0 ? `${project.name} is started.` : `${project.name} is added, and could not be started: ${failed.join("; ")}`);
    }
    onClose();
  };

  return (
    <Dialog labelledBy="new-project-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void start();
        }}
      >
        <h2 id="new-project-title">New project</h2>
        <p className="dialog-help">A project is a folder. Every team member works in it, beside you. ConsensFlow makes no copy of it and runs no git in it.</p>
        <label>
          Project folder
          <span className="folder-pick">
            <input name="directory" value={dir} onChange={(event) => setDir(event.target.value)} required placeholder="/Users/you/work/project" autoComplete="off" spellCheck={false} autoFocus />
            {chooseFolder ? (
              <button
                type="button"
                className="quiet-button"
                onClick={() =>
                  void chooseFolder().then((picked) => {
                    if (picked) {
                      setDir(picked);
                    }
                  })
                }
              >
                Choose…
              </button>
            ) : null}
          </span>
        </label>
        <label>
          Name
          <input name="name" value={name} onChange={(event) => setName(event.target.value)} maxLength={NAME_MOST} placeholder={nameFromFolder(dir.trim()) || "the folder's name, when left empty"} autoComplete="off" spellCheck={false} />
        </label>
        <fieldset className="chief-pick">
          <legend>The Chief</legend>
          <label className="own-hands">
            <input type="checkbox" aria-label="This project has a Chief" checked={hasChief} onChange={(event) => setHasChief(event.target.checked)} />
            This project has a Chief
          </label>
          <p className="dialog-help">The Chief runs the whole project: you talk to it, it gives work to workers and to leads, and it checks what the leads finish. Its terminal is started with the project.</p>
          {hasChief ? (
            <>
              <MemberFields draft={chief} harnesses={harnesses} models={models} onChange={setChief} about="the Chief" />
              <OwnHands draft={chief} onChange={setChief} about="the Chief" />
            </>
          ) : null}
        </fieldset>
        <fieldset className="project-section">
          <legend>Leads</legend>
          <p className="dialog-help">
            A lead owns its features, from your brief to its finish. You brief it in its terminal, started with the project. With no Chief, what each lead finishes comes to you. Up to {LEADS_MOST} leads, sharing the workers.
          </p>
          {leads.map((lead, at) => (
            <fieldset key={at} className="staff-add">
              <legend>Lead {at + 1}</legend>
              <label>
                Name
                <input aria-label={`Name of lead ${at + 1}`} value={lead.name} onChange={(event) => setLeads((was) => was.map((one, i) => (i === at ? { ...one, name: event.target.value } : one)))} required autoComplete="off" spellCheck={false} />
              </label>
              <MemberFields draft={lead} harnesses={harnesses} models={models} onChange={(now) => setLeads((was) => was.map((one, i) => (i === at ? now : one)))} about={`lead ${at + 1}`} />
              <OwnHands draft={lead} onChange={(now) => setLeads((was) => was.map((one, i) => (i === at ? now : one)))} about={`lead ${at + 1}`} />
              <button type="button" className="quiet-button" onClick={() => setLeads((was) => was.filter((_, i) => i !== at))}>
                Take out
              </button>
            </fieldset>
          ))}
          <div>
            <button
              type="button"
              className="quiet-button"
              disabled={leads.length >= LEADS_MOST}
              onClick={() => setLeads((was) => [...was, emptyDraft(nextName("lead", was.map((one) => one.name)))])}
            >
              Add a lead
            </button>
          </div>
        </fieldset>
        <fieldset className="project-section">
          <legend>The team that takes tasks</legend>
          <p className="dialog-help">
            Each takes one task at a time, in the project's own folder. Its role is what it does; its tier (critical, complex, standard, light) is which tasks it takes. A role and tier is a slot, and holds one team member: the Chief or a lead names the role and tier a task needs, and the board gives it to the slot's member. A backup takes its member's task only when the member cannot run it. More can be added later, in Project settings.
          </p>
          <SlotGrid
            cards={newCards}
            forms={newForms}
            onAdd={(role, tier) =>
              setWorkers((was) => [...was, { draft: { ...emptyDraft(nextName(NAME_PREFIX[role], was.flatMap((one) => [one.draft.name, one.backup?.name ?? ""]))), role, tier: tier ?? "" }, backup: null }])
            }
            onRemove={removeNew}
            onBackup={(name, what) =>
              setWorkers((was) =>
                was.map((one) => (one.draft.name !== name ? one : { ...one, backup: what === "remove" ? null : (one.backup ?? { ...emptyDraft(`${name}-backup`.slice(0, 32)), role: one.draft.role }) })),
              )
            }
          />
          <SuggestLine suggestion={suggestion} onSuggest={() => void suggest()} />
          <div>
            <button type="button" className="quiet-button" onClick={() => setWorkers((was) => [...was, { draft: emptyDraft(nextName("w", was.map((one) => one.draft.name))), backup: null }])}>
              Add a worker
            </button>
          </div>
        </fieldset>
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
        {nobody ? (
          <p className="dialog-note" role="status">
            Add a Chief or a lead: someone for you to brief.
          </p>
        ) : null}
        {waits ? (
          <p className="dialog-note model-wait" role="status">
            {waits}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || nobody || waits !== null}>
            Start project
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** A project's settings: its staff. Its name and description are in its menu. */
export function ProjectSettingsDialog({ bridge, board, onChanged, onClose }: { bridge: Bridge; board: BoardView; onChanged: () => void; onClose: () => void }) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const project = board.project;
  // The Chief, the leads, then by role and tier, the most critical first, as ConsensFlow 3 lists them.
  const order = (member: MemberView) =>
    member.role === "chief" ? 0 : member.role === "lead" ? 1 : 2 + TAKING_ROLES.findIndex((one) => one.role === member.role) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const hasChief = members.some((member) => member.role === "chief");
  const leadCount = members.filter((member) => member.role === "lead").length;
  // The Chief and the leads are listed; the members that take tasks are in their slots.
  const coordinators = members.filter((member) => !takesTasks(member.role));
  const backupOf = (name: string) => board.members.find((member) => member.backupOf === name) ?? null;
  const held: SlotCard[] = members
    .filter((member) => takesTasks(member.role) && member.backupOf === null)
    .flatMap((member) => {
      const roles = rolesOf(member).filter(takesTasks) as TakingRole[];
      return roles.map((role) => ({
        name: member.name,
        role,
        tier: role === "designer" ? null : member.tier,
        own: role === roles[0],
        runsOn: runsOnLine(member),
        state: member.stopped ? "stopped" : (member.held ?? (member.running ? "running" : "not running")),
        backup: backupOf(member.name)?.name ?? null,
      }));
    });
  // The suggested team, filled into the empty slots: shown in them until the person saves it.
  const [suggestion, setSuggestion] = useState<{ about: string; said: string[]; fills: SuggestedFill[] } | null>(null);
  const cards: SlotCard[] = [
    ...held,
    ...(suggestion?.fills ?? []).flatMap((fill) =>
      fill.roles.map((role) => ({
        name: fill.name,
        role,
        tier: fill.tier,
        own: false,
        runsOn: [harnessName(fill.harness), fill.model, fill.effort].filter(Boolean).join(" · "),
        state: "suggested: not saved yet",
        backup: null,
        suggested: true,
      })),
    ),
  ];
  // The member whose form is open, or "new" for the one being added; a backup being added
  // names whose; one opened from a slot is drawn in its role's row.
  const [open, setOpen] = useState<{ member: string | null; draft: MemberDraft; role: MemberRole; backupOf?: string; slotRole?: TakingRole } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const suggest = async () => {
    setRefusal(null);
    const answer = await ask(bridge, null, { call: "suggestedTeam" });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply !== "suggestedTeam") {
      return;
    }
    const installed = (harnesses ?? []).filter((one) => one.installed).map((one) => one.id);
    const { fills, said } = fillSuggested(answer.reply.team, held, board.members.map((one) => one.name), installed, models.reads);
    setSuggestion({ about: answer.reply.team.about, said: fills.length === 0 ? [...said, "No slot of the suggested team is empty and can be filled here."] : said, fills });
  };
  // Each suggested member added, its other roles after it; the first refusal stops it, and
  // what is left stays suggested.
  const saveSuggested = async () => {
    if (!suggestion) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    let left = [...suggestion.fills];
    for (const fill of suggestion.fills) {
      const [role, ...more] = fill.roles;
      if (role === undefined) {
        continue;
      }
      const calls: Parameters<typeof ask>[2][] = [
        { call: "memberAdd", name: fill.name, role, tier: fill.tier, harness: fill.harness, model: fill.model, effort: fill.effort, read: fill.read, args: [] },
        ...more.map((other) => ({ call: "memberRole" as const, name: fill.name, role: other, add: true })),
      ];
      for (const call of calls) {
        const answer = await ask(bridge, project.slug, call);
        if (!answer.ok) {
          setBusy(false);
          setRefusal(`${fill.name}: ${answer.why}`);
          setSuggestion({ ...suggestion, fills: left });
          onChanged();
          return;
        }
      }
      left = left.filter((one) => one !== fill);
    }
    setBusy(false);
    setSuggestion(null);
    setSaid(`${suggestion.fills.length} team members are added from the suggested team.`);
    onChanged();
  };
  const [said, setSaid] = useState<string | null>(null);
  // The member being added, or given another model, waits for one picked from a usable list.
  const ownOf = (name: string | null): Own => {
    const member = board.members.find((one) => one.name === name);
    return member ? { harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null } : null;
  };
  const waits = open && !(takesTasks(open.role) && open.draft.role === "designer") ? pickWaits(open.draft, models.reads[open.draft.harness], ownOf(open.member)) : null;
  // The Chief or a lead whose Switch is being asked for.
  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);

  const save = async () => {
    if (!open || waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(open.draft, takesTasks(open.role) ? "taking" : open.role === "chief" ? "chief" : "lead");
    const answer =
      open.backupOf !== undefined
        ? await ask(bridge, project.slug, { call: "memberBackup", of: open.backupOf, name: spec.name, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args })
        : open.member === null
          ? await ask(bridge, project.slug, { call: "memberAdd", name: spec.name, role: spec.role, tier: spec.tier, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args })
          : await ask(bridge, project.slug, { call: "memberChange", name: open.member, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args });
    if (!answer.ok) {
      setBusy(false);
      setRefusal(answer.why);
      return;
    }
    // A member's tier, where it is not what it was: what it is given from now. A backup's is
    // its member's.
    const was = board.members.find((member) => member.name === open.member);
    if (open.member !== null && was?.backupOf === null && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: open.member, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        return;
      }
    }
    // A Chief's or a lead's own hands, where it is not what it was: told to it, once.
    const handsWere = board.members.find((member) => member.name === (open.member ?? spec.name))?.ownHands ?? false;
    if (!takesTasks(open.role) && spec.ownHands !== handsWere) {
      const hands = await ask(bridge, project.slug, { call: "memberHands", name: spec.name, own_hands: spec.ownHands });
      if (!hands.ok) {
        setBusy(false);
        setRefusal(hands.why);
        return;
      }
    }
    setBusy(false);
    if (answer.reply.reply === "memberChanged") {
      const now = answer.reply.member;
      const on = [harnessName(now.harness), now.modelName ?? now.model, now.effort].filter(Boolean).join(" · ");
      setSaid(
        now.restartsAtRest
          ? `${now.name} runs on ${on}: its terminal is started again on its own conversation as soon as it is at rest (between turns, nothing being told to it, nobody typing in it).`
          : `${now.name} runs on ${on} from its next start.${now.running ? " The terminal it has now goes on as it was started: Stop it and Start it to change it now." : ""}`,
      );
    } else if (answer.reply.reply === "member") {
      const now = answer.reply.member;
      setSaid(now.backupOf ? `${now.name} is ${now.backupOf}'s backup: it takes ${now.backupOf}'s tasks only when ${now.backupOf} cannot run them.` : `${now.name} is on the board.`);
    }
    setOpen(null);
    onChanged();
  };

  // One act on the board from a slot: what it did is said, or what was refused.
  const actOn = async (call: Parameters<typeof ask>[2], done: string) => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, call);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    setSaid(done);
    onChanged();
  };
  // The role's Remove: that role taken away, or the member taken off the team where it is its only one.
  const removeFromSlot = (card: SlotCard) => {
    if (card.suggested) {
      setSuggestion(
        (was) =>
          was && {
            ...was,
            fills: was.fills.flatMap((fill) => (fill.name !== card.name ? [fill] : fill.roles.length > 1 ? [{ ...fill, roles: fill.roles.filter((role) => role !== card.role) }] : [])),
          },
      );
      return;
    }
    const member = board.members.find((one) => one.name === card.name);
    if (member && rolesOf(member).length > 1) {
      void actOn({ call: "memberRole", name: card.name, role: card.role, add: false }, `${card.name} is no ${roleName(card.role)} now.`);
    } else {
      void actOn({ call: "memberRemove", name: card.name }, `${card.name} is taken off the team.`);
    }
  };
  const editFromSlot = (name: string) => {
    const member = board.members.find((one) => one.name === name);
    if (member) {
      setOpen({ member: name, draft: draftOf(member), role: member.role, slotRole: rolesOf(member)[0] as TakingRole });
    }
  };
  const backupFromSlot = (name: string, what: "add" | "change" | "remove") => {
    const member = board.members.find((one) => one.name === name);
    const backup = backupOf(name);
    if (!member) {
      return;
    }
    const slotRole = rolesOf(member)[0] as TakingRole;
    if (what === "add") {
      setOpen({ member: null, draft: { ...emptyDraft(`${name}-backup`.slice(0, 32)), role: slotRole }, role: member.role, backupOf: name, slotRole });
    } else if (backup && what === "change") {
      setOpen({ member: backup.name, draft: draftOf(backup), role: backup.role, slotRole });
    } else if (backup) {
      void actOn({ call: "memberRemove", name: backup.name }, `${backup.name} is taken off the team.`);
    }
  };
  // A backup's role and tier are its member's: its form asks for what it runs on alone.
  const isBackup = open !== null && (open.backupOf !== undefined || board.members.some((member) => member.name === open.member && member.backupOf !== null));
  const about = open === null ? "" : open.backupOf !== undefined ? `the backup of ${open.backupOf}` : (open.member ?? "the new team member");
  const form = open ? (
    <form
      className="staff-add"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <span className="staff-add-title">
        {open.backupOf !== undefined
          ? `A backup for ${open.backupOf}`
          : open.member === null
            ? open.role === "chief"
              ? "Add the Chief"
              : open.role === "lead"
                ? "Add a lead"
                : "Add a worker"
            : `Change ${open.member}`}
      </span>
      {open.member === null ? (
        <label>
          Name
          <input aria-label={open.backupOf !== undefined ? `Name of the backup of ${open.backupOf}` : "Name of the team member"} value={open.draft.name} onChange={(event) => setOpen({ ...open, draft: { ...open.draft, name: event.target.value } })} required autoComplete="off" spellCheck={false} autoFocus />
        </label>
      ) : null}
      {takesTasks(open.role) && !isBackup ? <RoleAndTier draft={open.draft} onChange={(draft) => setOpen({ ...open, draft })} about={about} tierOnly={open.member !== null} /> : null}
      <MemberFields
        draft={open.draft}
        harnesses={harnesses}
        models={models}
        onChange={(draft) => setOpen({ ...open, draft })}
        about={about}
        fresh={open.member === null}
        harnessLocked={open.member !== null && !takesTasks(open.role)}
        designer={takesTasks(open.role) && open.draft.role === "designer" && !isBackup}
        key={open.member ?? open.backupOf ?? "new"}
      />
      {open.member !== null && !takesTasks(open.role) ? (
        <p className="dialog-note">
          Another model of its harness: picked here, and its terminal is started again on its conversation once it is at rest. Another harness is a{" "}
          <button type="button" className="quiet-button" onClick={() => setSwitching(open.member)}>
            Switch
          </button>
        </p>
      ) : null}
      {takesTasks(open.role) ? null : <OwnHands draft={open.draft} onChange={(draft) => setOpen({ ...open, draft })} about={about} />}
      {waits ? (
        <p className="dialog-note model-wait" role="status">
          {waits[0]?.toUpperCase()}
          {waits.slice(1)}
        </p>
      ) : null}
      <button type="submit" className="primary-button" disabled={busy || waits !== null}>
        {open.member === null ? "Add" : "Save"}
      </button>
      <button type="button" className="quiet-button" onClick={() => setOpen(null)}>
        Cancel
      </button>
    </form>
  ) : null;

  return (
    <Dialog labelledBy="project-settings-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="project-settings-title">Project settings</h2>
        <p className="dialog-help">
          {project.name}, in {project.dir}. Its name and its description are changed from its menu in the list of projects: right-click it there.
        </p>
        <fieldset className="project-section">
          <legend>Team</legend>
          <p className="dialog-help">Everyone on the project's team: who it is and what it runs on. A change is what a team member runs on from its next start; a terminal that is running goes on as it was started.</p>
          {members.length === 0 ? <p className="dialog-note">No team members yet.</p> : null}
          {coordinators.length > 0 ? (
            <table className="staff">
              <thead>
                <tr>
                  <th scope="col">Team member</th>
                  <th scope="col">Runs on</th>
                  <th scope="col">
                    <span className="visually-hidden">Change</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {coordinators.map((member) => (
                  <MemberLine key={member.name} member={member} onEdit={() => setOpen({ member: member.name, draft: draftOf(member), role: member.role })} />
                ))}
              </tbody>
            </table>
          ) : null}
          <p className="dialog-help">
            The members that take tasks, by slot: a role and tier holds one team member, and a task given by role and tier goes to its slot's. A backup takes its member's task only when the member cannot run it.
          </p>
          <SlotGrid
            cards={cards}
            forms={open?.slotRole ? { [open.slotRole]: form } : {}}
            onAdd={(role, tier) =>
              setOpen({ member: null, draft: { ...emptyDraft(nextName(NAME_PREFIX[role], board.members.map((member) => member.name))), role, tier: tier ?? "" }, role: "worker", slotRole: role })
            }
            onRemove={removeFromSlot}
            onEdit={editFromSlot}
            onBackup={backupFromSlot}
            onGive={(role, tier, name) => void actOn({ call: "memberRole", name, role, add: true }, `${name} holds the ${tier} ${roleName(role)} slot too now.`)}
          />
          <SuggestLine suggestion={suggestion} onSuggest={() => void suggest()}>
            {suggestion && suggestion.fills.length > 0 ? (
              <>
                <button type="button" className="primary-button" disabled={busy} onClick={() => void saveSuggested()}>
                  Save the suggested team
                </button>
                <button type="button" className="quiet-button" onClick={() => setSuggestion(null)}>
                  Drop the suggestion
                </button>
              </>
            ) : undefined}
          </SuggestLine>
          {open && !open.slotRole ? form : null}
          {open ? null : (
            <div className="staff-tools">
              <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft(nextName("w", members.map((member) => member.name))), role: "worker" })}>
                Add a worker
              </button>
              {leadCount < LEADS_MOST ? (
                <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft(nextName("lead", members.map((member) => member.name))), role: "lead" })}>
                  Add a lead
                </button>
              ) : null}
              {hasChief ? null : (
                <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft("chief"), role: "chief" })}>
                  Add the Chief
                </button>
              )}
            </div>
          )}
          {said ? (
            <p className="dialog-note" role="status">
              {said}
            </p>
          ) : null}
          {refusal ? (
            <p className="dialog-refusal" role="alert">
              {refusal}
            </p>
          ) : null}
          {harnessProblem ? (
            <p className="dialog-refusal" role="alert">
              {harnessProblem}
            </p>
          ) : null}
        </fieldset>
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
      {switchingMember ? (
        <SwitchDialog
          bridge={bridge}
          project={project.slug}
          member={switchingMember}
          onSaid={(words) => {
            setSaid(words);
            setOpen(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}

/** What a member runs on, as its line and its slot's card say it. */
const runsOnLine = (member: MemberView) => {
  const model = member.modelName ?? member.model;
  return [
    harnessName(member.harness),
    model ? ` · ${model}` : " · its own model",
    member.effort ? ` · ${member.effort}` : "",
    member.args.length > 0 ? ` · its own arguments: ${member.args.join(" ")}` : "",
    member.switchingTo ? ` · switched to ${member.switchingTo} once its turn ends` : "",
  ].join("");
};

function MemberLine({ member, onEdit }: { member: MemberView; onEdit: () => void }) {
  return (
    <tr>
      <td>
        <span className="member-name">{member.role === "chief" ? "Chief of Staff" : `@${member.name}`}</span>
        <span className="member-meta">
          {member.role === "chief" ? ` ${member.name}` : ` ${roleWords(member)}`}
          {member.ownHands ? " · own hands" : ""}
        </span>
      </td>
      <td className="member-meta">{runsOnLine(member)}</td>
      <td>
        <button type="button" className="quiet-button" onClick={onEdit} aria-label={`Change ${member.name}`}>
          Change
        </button>
      </td>
    </tr>
  );
}
