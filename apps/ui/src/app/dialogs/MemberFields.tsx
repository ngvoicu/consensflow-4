import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { useReadOnReconnect } from "../hooks";
import { CONTRIBUTOR_WARNING, defaultModel, modelOf, optionText, type Own, readWords, revalidated, useModels } from "../models";
import {
  continuesOutsideSessions,
  type MemberDraft,
  SESSION_ID_HINT,
  sessionIdPlaceholder,
  sessionIdProblem,
  TAKING_ROLES,
  type TakingRole,
  TIERS,
} from "../projectForms";
import { GROK_BILLING_NOTE, harnessName } from "../words";

/** Each harness's models as the dialog read them, and a Refresh of one. */
export type Models = ReturnType<typeof useModels>;

/** The harnesses this host runs, asked for as a dialog opens, and again once a host not reached then is back. */
export function useHarnesses(bridge: Bridge, connected = true): { harnesses: HarnessView[] | null; problem: string | null } {
  const [harnesses, setHarnesses] = useState<HarnessView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  useEffect(() => {
    let current = true;
    setProblem(null);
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
  }, [bridge, asked]);
  useReadOnReconnect(connected, harnesses !== null, () => setAsked((n) => n + 1));
  return { harnesses, problem };
}

type Media = "image" | "video";

function mediaHarnesses(known: HarnessView[], media: Media): HarnessView[] {
  return known.filter((one) => (media === "image" ? one.canGenerateImages : one.canGenerateVideos) === true);
}

function mediaHarnessNote(media: Media, offered: HarnessView[]): string {
  if (offered.length === 0) return `No harness on this host generates ${media}s.`;
  const names = offered.map((one) => harnessName(one.id, offered));
  const choices = new Intl.ListFormat("en-GB", { type: "disjunction" }).format(names);
  const role = media === "image" ? "An image designer" : "A video designer";
  return `${role} needs a harness that generates ${media}s itself: choose ${choices}.`;
}

/** Calls `onReset` whenever the dialog's target host changes (ignoring brief disconnects on the same host). */
export function useResetOnHostChange(
  bridge: Bridge,
  hostId: string | undefined,
  hostLabel: string | undefined,
  onReset: () => void,
): void {
  const onResetRef = useRef(onReset);
  onResetRef.current = onReset;
  const prevBridgeRef = useRef(bridge);
  const prevHostIdRef = useRef(hostId);
  const prevHostLabelRef = useRef(hostLabel);
  useEffect(() => {
    const bridgeChanged = bridge !== prevBridgeRef.current;
    const hostIdChanged =
      hostId !== undefined && prevHostIdRef.current !== undefined && hostId !== prevHostIdRef.current;
    const hostLabelChanged =
      hostLabel !== undefined && prevHostLabelRef.current !== undefined && hostLabel !== prevHostLabelRef.current;
    prevBridgeRef.current = bridge;
    if (hostId !== undefined || bridgeChanged) {
      prevHostIdRef.current = hostId;
    }
    if (hostLabel !== undefined || bridgeChanged) {
      prevHostLabelRef.current = hostLabel;
    }
    if (bridgeChanged || hostIdChanged || hostLabelChanged) {
      onResetRef.current();
    }
  }, [bridge, hostId, hostLabel]);
}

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
  mediaOnly,
  allowSessionId = false,
  sessionSubmitCount = 0,
  onSwitch,
}: {
  draft: MemberDraft;
  harnesses: HarnessView[] | null;
  models: Models;
  onChange: (draft: MemberDraft) => void;
  about: string;
  /** A member being added: given its harness's default model as the list comes. One being changed keeps what it has. */
  fresh?: boolean;
  /** A Chief or Counsel being changed: another harness is a Switch, not a change. */
  harnessLocked?: boolean;
  /** Media designers need a harness that generates their medium itself. */
  mediaOnly?: Media | undefined;
  /** Shows the optional Session ID input for continuing an existing session in place (New Project Chief/Counsel and Hire Counsel only). */
  allowSessionId?: boolean;
  /** Incremented by the parent form when a submit attempt hits a Session ID syntax error. */
  sessionSubmitCount?: number;
  onSwitch?: (() => void) | undefined;
}) {
  const known = harnesses ?? [];
  // Keep latest draft and callback in a ref so effects never capture stale closures without
  // re-triggering on every unrelated field edit (`ARCH-27`).
  const latest = useRef({ draft, onChange });
  latest.current = { draft, onChange };

  // What a member already on the board runs on, as the form was opened on it: kept as it is
  // until another is picked, its harness's own model too.
  const [own] = useState<Own>(fresh ? null : { harness: draft.harness, model: draft.model, effort: draft.effort, read: null });
  const ownKept = own !== null && own.model === "" && own.harness === draft.harness && draft.model === "";
  // What checking the pick against a list read again changed, said beside it.
  const [changed, setChanged] = useState<string | null>(null);
  const offered = mediaOnly ? mediaHarnesses(known, mediaOnly) : known;
  // A member on a harness not offered is still shown as it is.
  const unoffered = draft.harness !== "" && !offered.some((one) => one.id === draft.harness);
  const cannotGenerate = unoffered && mediaOnly && known.some((one) => one.id === draft.harness);
  const mediaNote = mediaOnly && harnesses !== null && (unoffered || offered.length === 0)
    ? mediaHarnessNote(mediaOnly, offered)
    : null;
  const read = draft.harness === "" ? undefined : models.reads[draft.harness];
  const reading = draft.harness !== "" && (!read || read.state === "reading");
  const listing = read?.state === "read" ? read.listing : null;
  const token = read?.state === "read" ? read.read : null;
  const fallback = listing ? defaultModel(listing) : null;
  const fallbackModel = fallback ? modelOf(fallback) : null;
  const fallbackEffort = fallback?.defaultEffort ?? "";
  const [filter, setFilter] = useState("");
  const modelSelect = useRef<HTMLSelectElement>(null);
  const idPrefix = useId();
  const mediaNoteId = mediaNote ? `${idPrefix}-needs-${mediaOnly}s` : undefined;
  const [showSessionError, setShowSessionError] = useState(false);
  const [dismissedSubmitCount, setDismissedSubmitCount] = useState(0);
  const submitCountRef = useRef(sessionSubmitCount);
  submitCountRef.current = sessionSubmitCount;

  // Clear before the new harness or refreshed list can appear under the old filter.
  useLayoutEffect(() => setFilter(""), [draft.harness, listing]);

  // Reset deferred Session ID validation state on harness change, cleared input, or host reset.
  useEffect(() => {
    setShowSessionError(false);
    setDismissedSubmitCount(submitCountRef.current);
  }, [draft.harness]);
  useEffect(() => {
    if (!draft.sessionId) {
      setShowSessionError(false);
      setDismissedSubmitCount(submitCountRef.current);
    }
  }, [draft.sessionId]);
  useEffect(() => {
    if (sessionSubmitCount === 0) {
      setShowSessionError(false);
      setDismissedSubmitCount(0);
    }
  }, [sessionSubmitCount]);

  // A member with no model picked is given the harness's own default once its list is read.
  useEffect(() => {
    const cur = latest.current.draft;
    if (!ownKept && cur.harness !== "" && cur.model === "" && fallbackModel !== null) {
      const next = { ...cur, model: fallbackModel, effort: fallbackEffort, read: token };
      latest.current.draft = next;
      latest.current.onChange(next);
    }
  }, [ownKept, draft.harness, draft.model, fallbackModel, fallbackEffort, token]);

  // A pick checked against each new read: on Refresh, when re-opening Edit, and on dialog open.
  const readRef = useRef(read);
  readRef.current = read;
  useEffect(() => {
    const cur = latest.current.draft;
    const now = revalidated(cur, readRef.current);
    if (now) {
      setChanged(now.said);
      const next = { ...cur, ...now.pick };
      latest.current.draft = next;
      latest.current.onChange(next);
    }
  }, [token, draft.harness, draft.model, draft.read]);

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
            aria-describedby={mediaNoteId}
            value={draft.harness}
            onChange={(event) => {
              setChanged(null);
              setShowSessionError(false);
              setDismissedSubmitCount(submitCountRef.current);
              // A harness's arguments and session ID belong to that harness: neither carries over.
              onChange({
                ...draft,
                harness: event.target.value,
                model: "",
                effort: "",
                read: null,
                args: [],
                ...(draft.sessionId !== undefined || allowSessionId ? { sessionId: "" } : {}),
              });
            }}
            required
          >
            {draft.harness === "" ? <option value="">choose one</option> : null}
            {offered.map((one) => (
              <option key={one.id} value={one.id}>
                {harnessName(one.id, known)}
                {one.installed ? "" : " (not found on this computer)"}
              </option>
            ))}
            {unoffered ? (
              <option value={draft.harness}>
                {harnessName(draft.harness, known)} ({cannotGenerate ? `cannot generate ${mediaOnly}s here` : "not found on this computer"})
              </option>
            ) : null}
          </select>
        </label>
      )}
      {mediaNote ? (
        <p id={mediaNoteId} className="dialog-note model-read">
          {mediaNote}
        </p>
      ) : null}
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
      {draft.harness === "grok" ? <p className="dialog-help">{GROK_BILLING_NOTE}</p> : null}
      {allowSessionId && continuesOutsideSessions(draft.harness) ? (() => {
        const sessionInputId = `${idPrefix}-session-id`;
        const sessionHintId = `${idPrefix}-session-hint`;
        const sessionErrorId = `${idPrefix}-session-error`;
        const sessionProblem = sessionIdProblem(draft.harness, draft.sessionId);
        const sessionErrorVisible = Boolean(
          sessionProblem && (showSessionError || sessionSubmitCount > dismissedSubmitCount),
        );
        return (
          <div className="session-id-field">
            <label htmlFor={sessionInputId}>
              <span className="session-id-label">
                Session ID <span className="field-optional">(optional)</span>
              </span>
            </label>
            <input
              id={sessionInputId}
              type="text"
              className="session-id-input"
              aria-label={`Session ID for ${about}`}
              aria-invalid={sessionErrorVisible ? "true" : "false"}
              aria-describedby={sessionErrorVisible ? `${sessionHintId} ${sessionErrorId}` : sessionHintId}
              data-session-id-for={about}
              value={draft.sessionId ?? ""}
              disabled={draft.harness === ""}
              placeholder={sessionIdPlaceholder(draft.harness)}
              autoComplete="off"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              onChange={(event) => {
                const nextSessionId = event.target.value;
                if (sessionIdProblem(draft.harness, nextSessionId) === null) {
                  setShowSessionError(false);
                  setDismissedSubmitCount(submitCountRef.current);
                }
                onChange({ ...draft, sessionId: nextSessionId });
              }}
              onBlur={() => {
                if (sessionIdProblem(draft.harness, draft.sessionId) !== null) {
                  setShowSessionError(true);
                }
              }}
            />
            <p id={sessionHintId} className="dialog-help session-id-hint">
              {SESSION_ID_HINT}
            </p>
            {sessionErrorVisible && sessionProblem ? (
              <p id={sessionErrorId} className="dialog-refusal session-id-error" role="alert">
                {sessionProblem}
              </p>
            ) : null}
          </div>
        );
      })() : null}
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
    </>
  );
}
