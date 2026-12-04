import { type ReactNode, useEffect, useRef, useState } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import type { MemberView } from "../../bindings/MemberView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { CONTRIBUTOR_WARNING, defaultModel, modelOf, optionText, type Own, readWords, revalidated, useModels } from "../models";
import { designerHarness, type MemberDraft, TAKING_ROLES, type TakingRole, TIERS } from "../projectForms";
import { harnessName } from "../words";

/** Each harness's models as the dialog read them, and a Refresh of one. */
export type Models = ReturnType<typeof useModels>;

/** The harnesses this host runs, asked for as a dialog opens. */
export function useHarnesses(bridge: Bridge): { harnesses: HarnessView[] | null; problem: string | null } {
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

export const emptyDraft = (name: string): MemberDraft => ({ name, harness: "", model: "", effort: "", read: null, args: [], ownHands: false, role: "worker", tier: "" });

/** What a member runs on, as one line: "Pi · openai/gpt-5.6-luna · low". */
export const runsOnWords = (member: MemberView) => [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");

/** The next free name of the form `<prefix><n>`. */
export const nextName = (prefix: string, taken: string[]) => {
  let n = 1;
  while (taken.includes(`${prefix}${n}`)) {
    n += 1;
  }
  return `${prefix}${n}`;
};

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
  // Keep latest draft and callback in a ref so effects never capture stale closures without
  // re-triggering on every unrelated field edit (`ARCH-27`).
  const latest = useRef({ draft, onChange });
  latest.current = { draft, onChange };

  // The image designer runs on the image-capable harness with its own image model: nothing to pick.
  useEffect(() => {
    const cur = latest.current.draft;
    if (designer && (cur.harness !== designerId || cur.model !== "" || cur.effort !== "")) {
      latest.current.onChange({ ...cur, harness: designerId, model: "", effort: "", read: null, args: [] });
    }
  }, [designer, designerId]);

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
  const fallbackEffort = fallback?.defaultEffort ?? "";

  // A member with no model picked is given the harness's own default once its list is read.
  useEffect(() => {
    const cur = latest.current.draft;
    if (!ownKept && cur.harness !== "" && cur.model === "" && fallbackModel !== null) {
      latest.current.onChange({ ...cur, model: fallbackModel, effort: fallbackEffort, read: token });
    }
  }, [ownKept, draft.harness, draft.model, fallbackModel, fallbackEffort, token]);

  // A pick checked against each new read: on Refresh, and the list the dialog opened on.
  const readRef = useRef(read);
  readRef.current = read;
  useEffect(() => {
    const cur = latest.current.draft;
    const now = revalidated(cur, readRef.current);
    if (now) {
      setChanged(now.said);
      latest.current.onChange({ ...cur, ...now.pick });
    }
  }, [token, draft.model]);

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
export function SuggestLine({ suggestion, onSuggest, children }: { suggestion: { about: string; said: string[] } | null; onSuggest: () => void; children?: ReactNode }) {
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
