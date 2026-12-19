import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import type { MemberView } from "../../bindings/MemberView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { CONTRIBUTOR_WARNING, defaultModel, modelOf, optionText, type Own, readWords, revalidated, useModels } from "../models";
import { designerHarness, hasTier, imageHarnesses, type MemberDraft, TAKING_ROLES, type TakingRole, TIERS } from "../projectForms";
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

export const emptyDraft = (name: string): MemberDraft => ({ name, harness: "", model: "", effort: "", read: null, args: [], role: "worker", tier: "" });

/** What a member runs on, as one line: "Pi · openai/gpt-5.6-luna · low". */
export const runsOnWords = (member: MemberView) => [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");

/** The next free name of the form `<prefix><n>`. */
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
  onSwitch,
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
  onSwitch?: (() => void) | undefined;
  /** The image designer: on a harness that can generate images, with no model or effort to pick. */
  designer?: boolean;
}) {
  const known = harnesses ?? [];
  const designerId = designerHarness(known);
  const drawing = imageHarnesses(known);
  const drawingIds = drawing.map((one) => one.id).join(" ");
  // Keep latest draft and callback in a ref so effects never capture stale closures without
  // re-triggering on every unrelated field edit (`ARCH-27`).
  const latest = useRef({ draft, onChange });
  latest.current = { draft, onChange };

  // The image designer runs on a harness that can generate images, with that harness's own
  // image model: nothing to pick. A new one starts on the host's pick once the host has said
  // which harnesses it runs (until then its harness stays unpicked, and is shown as the
  // default); one on the board keeps its harness (and its arguments), only a model or effort
  // it should not have is cleared.
  const pending = harnesses === null;
  useEffect(() => {
    if (!designer) {
      return;
    }
    const cur = latest.current.draft;
    const misplaced = !pending && (cur.harness === "" || (fresh && drawingIds !== "" && !drawingIds.split(" ").includes(cur.harness)));
    const next = misplaced
      ? { ...cur, harness: designerId, model: "", effort: "", read: null, args: [] }
      : cur.model !== "" || cur.effort !== ""
        ? { ...cur, model: "", effort: "", read: null }
        : null;
    if (next) {
      latest.current.draft = next;
      latest.current.onChange(next);
    }
  }, [designer, designerId, drawingIds, fresh, pending]);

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
  const [filter, setFilter] = useState("");
  const modelSelect = useRef<HTMLSelectElement>(null);

  // Clear before the new harness or refreshed list can appear under the old filter.
  useLayoutEffect(() => setFilter(""), [draft.harness, listing]);

  // A member with no model picked is given the harness's own default once its list is read.
  useEffect(() => {
    const cur = latest.current.draft;
    if (!designer && !ownKept && cur.harness !== "" && cur.model === "" && fallbackModel !== null) {
      const next = { ...cur, model: fallbackModel, effort: fallbackEffort, read: token };
      latest.current.draft = next;
      latest.current.onChange(next);
    }
  }, [designer, ownKept, draft.harness, draft.model, fallbackModel, fallbackEffort, token]);

  // A pick checked against each new read: on Refresh, when re-opening Edit, and on dialog open.
  const readRef = useRef(read);
  readRef.current = read;
  useEffect(() => {
    if (designer) {
      return;
    }
    const cur = latest.current.draft;
    const now = revalidated(cur, readRef.current);
    if (now) {
      setChanged(now.said);
      const next = { ...cur, ...now.pick };
      latest.current.draft = next;
      latest.current.onChange(next);
    }
  }, [designer, token, draft.harness, draft.model, draft.read]);

  // Only the menu is filtered. The pick, its effort and its validity use the whole list.
  const catalog = listing?.models ?? [];
  const chosen = catalog.find((one) => modelOf(one) === draft.model) ?? null;
  const filterable = catalog.length > 6;
  const terms = filterable ? filter.toLowerCase().match(/\S+/g) : null;
  const matches = terms
    ? catalog.filter((one) => {
        const words = `${modelOf(one)} ${optionText(one, one === fallback)}`.toLowerCase();
        return terms.every((term) => words.includes(term));
      })
    : catalog;
  const pickModel = (model: string) => {
    if (model === draft.model) return;
    const picked = catalog.find((one) => modelOf(one) === model);
    setChanged(null);
    onChange({ ...draft, model, effort: picked?.defaultEffort ?? "", read: token });
  };
  // A model not in the list now (or the list could not be read): its own is kept as it is;
  // one picked here waits for another to be picked.
  const unlisted = draft.model !== "" && !chosen;
  const itsOwn = own !== null && own.harness === draft.harness && own.model === draft.model;
  const said = draft.harness === "" ? null : readWords(draft.harness, read);
  const argsLine =
    draft.args.length > 0 ? (
      <p className="member-args">
        Its own arguments, given before: <code>{draft.args.join(" ")}</code>{" "}
        <button type="button" className="quiet-button" aria-label={`Clear the arguments of ${about}`} onClick={() => onChange({ ...draft, args: [] })}>
          Clear
        </button>
      </p>
    ) : null;
  if (designer) {
    const runsOn = draft.harness || designerId;
    // A designer already on a harness the host does not say can draw is still shown as it is.
    const choices: Array<{ id: string; why: string }> = [
      ...drawing.map((one) => ({ id: one.id, why: one.installed ? "" : " (not found on this computer)" })),
      ...(drawing.some((one) => one.id === runsOn)
        ? []
        : [{ id: runsOn, why: drawing.length === 0 ? "" : known.some((one) => one.id === runsOn) ? " (cannot generate images here)" : " (not found on this computer)" }]),
    ];
    return (
      <>
        {choices.length > 1 ? (
          <label>
            Harness
            <select
              aria-label={`Harness for ${about}`}
              value={runsOn}
              disabled={harnessLocked}
              onChange={(event) => onChange({ ...draft, harness: event.target.value, model: "", effort: "", read: null, args: [] })}
              required
            >
              {choices.map((one) => (
                <option key={one.id} value={one.id}>
                  {harnessName(one.id, known)}
                  {one.why}
                </option>
              ))}
            </select>
          </label>
        ) : null}
        <p className="dialog-note">
          {drawing.length === 0 || drawing.some((one) => one.id === runsOn)
            ? `Runs on ${harnessName(runsOn, known)}, which draws with its own image model: no model, effort or tier to pick.`
            : `Runs on ${harnessName(runsOn, known)}, which cannot generate images here: pick ${drawing.map((one) => harnessName(one.id, known)).join(" or ")} to draw. No model, effort or tier to pick.`}
        </p>
        {argsLine}
      </>
    );
  }
  return (
    <>
      {harnessLocked ? (
        <div className="fixed-harness">
          Harness <strong aria-label={`Harness for ${about}`}>{harnessName(draft.harness, known)}</strong>
          {onSwitch && <button type="button" className="primary-button" onClick={onSwitch}>Switch harness</button>}
        </div>
      ) : (
        <label>
          Harness
          <select
            aria-label={`Harness for ${about}`}
            value={draft.harness}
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
      )}
      {filterable ? (
        <label className="model-filter">
          <span className="model-filter-label">
            Filter models
            <span role="status">{terms ? (matches.length ? `${matches.length} of ${catalog.length}` : "No models match") : null}</span>
          </span>
          <input
            type="search"
            aria-label={`Filter models for ${about}`}
            placeholder="Name, ID or provider"
            autoComplete="off"
            spellCheck={false}
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            onKeyDown={(event) => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Escape" && filter !== "") {
                event.preventDefault();
                event.stopPropagation();
                setFilter("");
              } else if (event.key === "Enter") {
                event.preventDefault();
                event.stopPropagation();
                const available = matches.filter((one) => !one.disabled);
                if (terms && available.length === 1 && available[0]) {
                  pickModel(modelOf(available[0]));
                } else if (available.length) {
                  modelSelect.current?.focus();
                }
              }
            }}
          />
        </label>
      ) : null}
      <label className="model-field">
        Model
        <span className="model-pick">
          <select
            ref={modelSelect}
            aria-label={`Model for ${about}`}
            value={draft.model}
            disabled={draft.harness === "" || (reading && !unlisted && !ownKept)}
            onChange={(event) => pickModel(event.target.value)}
            required={!ownKept}
          >
            {draft.model === "" ? <option value="">{ownKept ? "the harness's own (none named)" : draft.harness === "" ? "choose a harness first" : reading ? "reading…" : "choose one"}</option> : null}
            {unlisted ? (
              <option value={draft.model}>
                {draft.model} ({itsOwn ? "its own; " : ""}not in the list now)
              </option>
            ) : null}
            {chosen && terms && !matches.includes(chosen) ? (
              <option value={draft.model} disabled={chosen.disabled === true}>
                Current · {optionText(chosen, chosen === fallback)}
              </option>
            ) : null}
            {matches.map((one) => (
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
            onChange({ ...draft, effort: event.target.value, read: token });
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
      {argsLine}
    </>
  );
}

/**
 * A member that takes tasks: its role (what it does) and its work tier (which tasks it takes).
 * The tier starts unchosen, and is the person's to choose: nothing gives a model a tier.
 */
export function RoleAndTier({
  draft,
  onChange,
  about,
  tierOnly = false,
  fullTiers = [],
}: {
  draft: MemberDraft;
  onChange: (draft: MemberDraft) => void;
  about: string;
  tierOnly?: boolean;
  /** The tiers with no room for one more of its role: shown, and not to be moved to. */
  fullTiers?: readonly Tier[];
}) {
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
      {!hasTier(draft.role) ? null : (
        <label>
          Tier
          <select aria-label={`Tier of ${about}`} value={draft.tier} onChange={(event) => onChange({ ...draft, tier: event.target.value as Tier | "" })} required>
            {draft.tier === "" ? <option value="">choose one</option> : null}
            {TIERS.map((tier) => (
              <option key={tier} value={tier} disabled={fullTiers.includes(tier)}>
                {tier}
                {fullTiers.includes(tier) ? " · full" : ""}
              </option>
            ))}
          </select>
        </label>
      )}
    </>
  );
}
