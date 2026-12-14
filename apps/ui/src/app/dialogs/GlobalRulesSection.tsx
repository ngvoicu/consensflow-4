import { Fragment, type KeyboardEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import {
  type BlockState,
  blockState,
  builtInByKey,
  bytesWords,
  noRules,
  RECOMMENDED_RULES,
  recommendedDrafts,
  RULE_ENTRIES,
  RULE_GROUPS,
  type RuleKey,
  type RulesByKey,
  rulesByKey,
  rulesSetCall,
} from "../globalRules";
import { Icon, ICONS } from "../parts";

/** What the last save did: how many blocks it changed, and who was told to read their brief again. */
interface Saved {
  blocks: number;
  notified: string[];
}

/**
 * The global rules of one host, as the Settings dialog edits them: what the host keeps, what
 * the person has typed over it, and the one save of what changed. Held by the dialog, above
 * its sections, so a look at another section loses nothing typed.
 */
export interface RulesModel {
  phase: "off" | "loading" | "ready" | "failed";
  /** Why the rules could not be read. */
  problem: string | null;
  /** The most one block may hold, as the host says. */
  maxBytes: number;
  /**
   * ConsensFlow's own instructions for each block, where the host tells them: read beside the
   * person's rules, and no part of `states`, of what is counted, or of what is saved.
   */
  builtIn: Partial<RulesByKey>;
  states: Record<RuleKey, BlockState>;
  dirty: RuleKey[];
  over: RuleKey[];
  busy: boolean;
  /** Why the last save was refused. */
  refusal: string | null;
  saved: Saved | null;
  /** The blocks "Use recommended rules" would fill now: empty on the host and untouched here. */
  fillable: RuleKey[];
  /** How many blocks the last press of it filled, until the drafts next change. */
  filled: number | null;
  edit: (key: RuleKey, text: string) => void;
  revert: (key: RuleKey) => void;
  /** Stages the recommended text in the fillable blocks, as drafts like any typed. Asks the host nothing. */
  recommend: () => void;
  save: () => Promise<void>;
  reload: () => void;
}

/** Reads the host's global rules (only from a host that has them) and keeps the person's drafts. */
export function useGlobalRules(bridge: Bridge, supported: boolean): RulesModel {
  const [phase, setPhase] = useState<RulesModel["phase"]>(supported ? "loading" : "off");
  const [problem, setProblem] = useState<string | null>(null);
  const [kept, setKept] = useState<RulesByKey>(noRules);
  const [maxBytes, setMaxBytes] = useState(Number.POSITIVE_INFINITY);
  const [builtIn, setBuiltIn] = useState<Partial<RulesByKey>>({});
  const [drafts, setDrafts] = useState<Partial<RulesByKey>>({});
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [saved, setSaved] = useState<Saved | null>(null);
  const [filled, setFilled] = useState<number | null>(null);
  const [asked, setAsked] = useState(0);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);

  useEffect(() => {
    if (!supported) {
      setPhase("off");
      return;
    }
    let alive = true;
    setPhase("loading");
    setProblem(null);
    void ask(bridge, null, { call: "globalRulesGet" }).then((answer) => {
      if (!alive) {
        return;
      }
      if (answer.ok && answer.reply.reply === "globalRules") {
        setKept(rulesByKey(answer.reply.settings.rules));
        setMaxBytes(answer.reply.settings.blockMaxBytes);
        setBuiltIn(builtInByKey(answer.reply.settings.builtIn));
        setPhase("ready");
      } else {
        setProblem(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
        setPhase("failed");
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, supported, asked]);

  const states = useMemo(() => {
    const out = {} as Record<RuleKey, BlockState>;
    for (const { key } of RULE_ENTRIES) {
      out[key] = blockState(kept[key], drafts[key], maxBytes);
    }
    return out;
  }, [kept, drafts, maxBytes]);
  const dirty = useMemo(() => RULE_ENTRIES.filter(({ key }) => states[key].dirty).map(({ key }) => key), [states]);
  const over = useMemo(() => RULE_ENTRIES.filter(({ key }) => states[key].over).map(({ key }) => key), [states]);
  const offered = useMemo(() => recommendedDrafts(kept, drafts), [kept, drafts]);
  const fillable = useMemo(() => RULE_ENTRIES.filter(({ key }) => key in offered).map(({ key }) => key), [offered]);

  const edit = useCallback((key: RuleKey, text: string) => {
    setDrafts((was) => ({ ...was, [key]: text }));
    setSaved(null);
    setRefusal(null);
    setFilled(null);
  }, []);
  const revert = useCallback((key: RuleKey) => {
    setDrafts((was) => {
      if (!(key in was)) {
        return was;
      }
      const next = { ...was };
      delete next[key];
      return next;
    });
    setRefusal(null);
    setFilled(null);
  }, []);
  const recommend = () => {
    if (phase !== "ready" || busy || fillable.length === 0) {
      return;
    }
    // Drafts and no more: the host hears of them at Save, as of any typed. A draft already
    // there goes over what is offered, so nothing the person typed or cleared is replaced.
    setDrafts((was) => ({ ...offered, ...was }));
    setFilled(fillable.length);
    setSaved(null);
    setRefusal(null);
  };

  const save = async () => {
    const call = rulesSetCall(kept, drafts);
    if (phase !== "ready" || busy || over.length > 0 || call === null) {
      return;
    }
    const blocks = (call.all === undefined ? 0 : 1) + (call.roles?.length ?? 0);
    setBusy(true);
    setRefusal(null);
    setSaved(null);
    const answer = await ask(bridge, null, call);
    if (!here.current) {
      return;
    }
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply !== "globalRules") {
      setRefusal(`the host answered ${answer.reply.reply}`);
      return;
    }
    // The host's own text from here on: what it trimmed or took out is not an edit.
    setKept(rulesByKey(answer.reply.settings.rules));
    setMaxBytes(answer.reply.settings.blockMaxBytes);
    setBuiltIn(builtInByKey(answer.reply.settings.builtIn));
    setDrafts({});
    setFilled(null);
    setSaved({ blocks, notified: answer.reply.notified ?? [] });
  };

  return {
    phase,
    problem,
    maxBytes,
    builtIn,
    states,
    dirty,
    over,
    busy,
    refusal,
    saved,
    fillable,
    filled,
    edit,
    revert,
    recommend,
    save,
    reload: () => setAsked((n) => n + 1),
  };
}

const labelOf = (key: RuleKey) => RULE_ENTRIES.find((entry) => entry.key === key)?.label ?? key;
const count = new Intl.NumberFormat("en-US");

/** How many blocks "Use recommended rules" has a text for. */
const RECOMMENDED_COUNT = RULE_ENTRIES.filter(({ key }) => RECOMMENDED_RULES[key] !== undefined).length;

/** What a press of "Use recommended rules" would do now, to `fillable` blocks of those it has a text for. */
function fillWords(fillable: number): string {
  const rest = RECOMMENDED_COUNT - fillable;
  if (fillable === 0) {
    return `Nothing to fill: the ${RECOMMENDED_COUNT} fields with a recommendation all have text or edits of yours.`;
  }
  const kept = rest === 0 ? "" : ` ${rest} with text or edits of yours ${rest === 1 ? "stays as it is" : "stay as they are"}.`;
  return `Fills ${fillable} empty ${fillable === 1 ? "field" : "fields"}.${kept}`;
}

/** What the last press of it did, to the `filled` blocks it staged a draft in. */
function filledWords(filled: number): string {
  const rest = RECOMMENDED_COUNT - filled;
  const kept = rest === 0 ? "" : ` ${rest} with text or edits of yours ${rest === 1 ? "was left as it is" : "were left as they are"}.`;
  return `Filled ${filled} empty ${filled === 1 ? "field as a draft" : "fields as drafts"}, not saved yet.${kept}`;
}

/**
 * The built-in text as the host gave it, character for character. A heading and a bracketed
 * note (what stands in for a part that differs by project) are only drawn apart from the rest.
 */
function BuiltInLines({ text }: { text: string }) {
  return text.split("\n").map((line, at) => {
    const kind = line.startsWith("#") ? "heading" : line.startsWith("[") && line.endsWith("]") ? "note" : null;
    return (
      // Keyed by place: the text is the host's, drawn whole each time, and its lines never move.
      <Fragment key={at}>
        {at > 0 ? "\n" : null}
        {kind ? <span data-line={kind}>{line}</span> : line}
      </Fragment>
    );
  });
}

/**
 * Settings → Global rules: thirteen blocks in a grouped list (which hold text, how large each
 * is, which are edited or too large), one editor for the block picked, and one Save for all
 * that changed. Drafts live in the model, so picking another block loses none of them. Above
 * the editor, folded until asked for, ConsensFlow's own instructions for the block picked:
 * read there, and no part of what is typed, counted or saved.
 *
 * Above the blocks, for the whole page, Software Engineering Best Practices: one button that
 * stages the recommended text as drafts in the blocks that are empty and untouched. Nothing
 * is filled unasked, and what it stages is shown in the list and saved, or not, by the one
 * Save. Its heading, its help and its label are read here and are no part of any block.
 */
export function GlobalRulesSection({
  model,
  supported,
  connected,
  hostLabel,
  onOpenMachineSettings,
}: {
  model: RulesModel;
  supported: boolean;
  connected: boolean;
  hostLabel: string;
  onOpenMachineSettings?: (() => void) | undefined;
}) {
  const [picked, setPicked] = useState<RuleKey>("all");
  // Stays as the person left it from block to block: open on one, it shows the next one's.
  const [builtInOpen, setBuiltInOpen] = useState(false);
  const rail = useRef<HTMLElement>(null);

  if (!supported) {
    return (
      <div className="settings-panel">
        <div className="settings-state">
          <h3>This host is too old for global rules</h3>
          <p className="dialog-help">
            The host on {hostLabel} does not know global rules yet. Update it, then open Settings again. Specs defaults work as before.
          </p>
          {onOpenMachineSettings ? (
            <button type="button" className="quiet-button" onClick={onOpenMachineSettings}>
              Machine settings…
            </button>
          ) : null}
        </div>
      </div>
    );
  }

  const ready = model.phase === "ready";
  const state = model.states[picked];
  const label = labelOf(picked);
  const max = model.maxBytes;
  const builtIn = model.builtIn[picked];
  const tone = state.over ? "over" : state.bytes > max * 0.9 ? "near" : "ok";
  const canSave = ready && connected && !model.busy && model.dirty.length > 0 && model.over.length === 0;

  const railKey = (event: KeyboardEvent<HTMLElement>) => {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (step === 0 && event.key !== "Home" && event.key !== "End") {
      return;
    }
    const entries = [...(rail.current?.querySelectorAll<HTMLButtonElement>(".rules-entry") ?? [])];
    const at = entries.findIndex((one) => one === document.activeElement);
    if (at < 0) {
      return;
    }
    event.preventDefault();
    const to = event.key === "Home" ? 0 : event.key === "End" ? entries.length - 1 : Math.min(entries.length - 1, Math.max(0, at + step));
    entries[to]?.focus();
  };

  return (
    <div
      className="settings-panel"
      onKeyDown={(event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
          event.preventDefault();
          if (canSave) {
            void model.save();
          }
        }
      }}
    >
      <section className="rules-recommend" aria-labelledby="rules-recommend-title">
        <h3 id="rules-recommend-title">Software Engineering Best Practices</h3>
        <p className="dialog-help" id="rules-recommend-help">
          Fill empty fields with recommended engineering principles and role-specific guidelines. You can edit or remove them at any time.
        </p>
        <div className="rules-recommend-state" id="rules-recommend-state">
          {/* There before a press, to be heard when one fills it. */}
          <p className="dialog-note" role="status" data-tone="pending">
            {model.filled === null ? null : filledWords(model.filled)}
          </p>
          {ready && model.filled === null ? <p className="dialog-note">{fillWords(model.fillable.length)}</p> : null}
        </div>
        <button
          type="button"
          className="quiet-button"
          aria-describedby="rules-recommend-help rules-recommend-state"
          disabled={!ready || model.busy || model.fillable.length === 0}
          onClick={model.recommend}
        >
          Use recommended rules
        </button>
      </section>
      <div className="rules-body">
        <nav className="rules-rail" aria-label="Rule blocks" ref={rail} onKeyDown={railKey}>
          {RULE_GROUPS.map((group) => (
            <section key={group.title} className="rules-group" aria-label={group.title}>
              <h3 className="rules-group-title">{group.title}</h3>
              <ul>
                {group.entries.map((entry) => {
                  const one = model.states[entry.key];
                  const said = !ready
                    ? entry.label
                    : `${entry.label}: ${one.filled ? `filled, ${bytesWords(one.bytes)} of ${bytesWords(max)}` : "empty"}${one.over ? ", over the limit" : ""}${one.dirty ? ", edited, not saved" : ""}`;
                  return (
                    <li key={entry.key}>
                      <button
                        type="button"
                        className="rules-entry"
                        data-key={entry.key}
                        data-filled={ready && one.filled ? "true" : undefined}
                        data-over={ready && one.over ? "true" : undefined}
                        data-dirty={ready && one.dirty ? "true" : undefined}
                        aria-current={entry.key === picked ? "true" : undefined}
                        aria-label={said}
                        title={said}
                        disabled={!ready}
                        onClick={() => setPicked(entry.key)}
                      >
                        <span className="rules-entry-dot" aria-hidden="true" />
                        <span className="rules-entry-label">{entry.label}</span>
                        {ready && one.dirty ? <span className="rules-entry-edited">edited</span> : null}
                        {ready ? (
                          <span className="rules-entry-bytes">
                            {one.filled ? (
                              <>
                                <b>{count.format(one.bytes)}</b> / {count.format(max)}
                              </>
                            ) : (
                              "empty"
                            )}
                          </span>
                        ) : null}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
          {ready ? <p className="rules-rail-note">UTF-8 bytes used, of {count.format(max)} a block.</p> : null}
        </nav>

        {model.phase === "loading" ? (
          <div className="settings-state" role="status">
            <p className="dialog-help">Reading the global rules of {hostLabel}…</p>
          </div>
        ) : model.phase === "failed" ? (
          <div className="settings-state">
            <h3>The global rules could not be read</h3>
            <p className="dialog-refusal" role="alert">
              {model.problem}
            </p>
            <button type="button" className="quiet-button" onClick={model.reload}>
              Try again
            </button>
          </div>
        ) : (
          <section className="rules-editor" aria-labelledby="rules-editor-title">
            <header className="rules-editor-head">
              <div className="rules-editor-about">
                <h3 id="rules-editor-title">{label}</h3>
                <p className="dialog-help">
                  {picked === "all"
                    ? "Added to the role brief of every team member on this host, ahead of their role's own block."
                    : `Added to the role brief of every ${label} on this host, after the All roles block.`}
                </p>
              </div>
              <div className="rules-meter" data-tone={tone}>
                <span className="rules-meter-count">
                  {count.format(state.bytes)} / {bytesWords(max)}
                </span>
                <span className="progress-bar" aria-hidden="true">
                  <span className="progress-fill" style={{ width: `${Math.min(100, (state.bytes / max) * 100)}%` }} />
                </span>
              </div>
            </header>
            {builtIn !== undefined ? (
              <>
                <button
                  type="button"
                  className="rules-builtin-toggle"
                  aria-expanded={builtInOpen}
                  aria-controls="rules-builtin"
                  aria-label={`Built-in instructions for ${label}`}
                  onClick={() => setBuiltInOpen((was) => !was)}
                >
                  <Icon paths={ICONS.info} />
                  <span>Built-in instructions</span>
                  <Icon paths={ICONS.fold} />
                </button>
                <div className="rules-builtin" id="rules-builtin" hidden={!builtInOpen}>
                  {builtInOpen ? (
                    <>
                      <p className="rules-builtin-note">
                        <span className="rules-builtin-tag">Read-only</span>
                        Given by ConsensFlow to every {picked === "all" ? "team member" : label}, ahead of your rules. Not counted in your{" "}
                        <span className="rules-builtin-bytes">{bytesWords(max)}</span>.
                      </p>
                      <div
                        key={picked}
                        className="rules-builtin-text"
                        role="region"
                        aria-label={`Built-in instructions for ${label}, read-only`}
                        // Reached by keyboard, to be scrolled by it.
                        tabIndex={0}
                      >
                        <BuiltInLines text={builtIn} />
                      </div>
                    </>
                  ) : null}
                </div>
              </>
            ) : null}
            <textarea
              key={picked}
              className="rules-text"
              aria-label={`Rules for ${label}`}
              aria-invalid={state.over ? "true" : undefined}
              aria-describedby={state.over ? "rules-over" : undefined}
              value={state.text}
              disabled={model.busy}
              placeholder={
                picked === "all"
                  ? "Standing rules for every team member, in plain words.\nFor example: Use pnpm, never npm. Do not push unless asked."
                  : `Standing rules for every ${label}, in plain words.`
              }
              onChange={(event) => model.edit(picked, event.target.value)}
            />
            <div className="rules-editor-foot">
              <button type="button" className="quiet-button" disabled={model.busy || state.text === ""} onClick={() => model.edit(picked, "")}>
                Clear block
              </button>
              {state.dirty ? (
                <button type="button" className="quiet-button" disabled={model.busy} onClick={() => model.revert(picked)}>
                  Revert to saved
                </button>
              ) : null}
              {state.over ? (
                <p className="dialog-refusal" id="rules-over" role="alert">
                  {bytesWords(state.bytes)} is {bytesWords(state.bytes - max)} over the limit of {bytesWords(max)}. Shorten this block to save.
                </p>
              ) : state.dirty && !state.filled ? (
                <p className="dialog-note">Empty: saving clears this block on the host.</p>
              ) : null}
            </div>
            <p className="dialog-help rules-reach">
              A running Chief, Lead or Counsel is told to re-read its role brief when you save. Task terminals already running finish with the rules
              they started with.
            </p>
          </section>
        )}
      </div>

      <footer className="settings-foot">
        <div className="settings-foot-status">
          {model.over.length > 0 ? (
            <p className="dialog-refusal rules-over-list">
              Over the limit:{" "}
              {model.over.map((key, at) => (
                <span key={key}>
                  {at > 0 ? ", " : ""}
                  <button type="button" className="link-button" onClick={() => setPicked(key)}>
                    {labelOf(key)}
                  </button>
                </span>
              ))}
              . Nothing is saved until {model.over.length === 1 ? "it fits" : "they fit"}.
            </p>
          ) : null}
          {model.refusal ? (
            <p className="dialog-refusal" role="alert">
              Not saved: {model.refusal}
            </p>
          ) : null}
          {!connected ? (
            <p className="dialog-note">
              Not connected to the host.{model.dirty.length > 0 ? " What you typed is kept here until it is back." : " Nothing can be saved until it is back."}
            </p>
          ) : null}
          {model.saved && model.dirty.length === 0 ? (
            <div className="rules-saved" role="status">
              <strong>
                Saved {model.saved.blocks} {model.saved.blocks === 1 ? "block" : "blocks"}.
              </strong>{" "}
              {model.saved.notified.length > 0 ? (
                <>
                  Told to re-read their role brief:{" "}
                  <span className="rules-seats">
                    {model.saved.notified.map((seat) => (
                      <code key={seat} className="rules-seat">
                        {seat}
                      </code>
                    ))}
                  </span>
                </>
              ) : (
                "No running Chief, Lead or Counsel needed a note."
              )}
            </div>
          ) : ready && model.over.length === 0 && !model.refusal ? (
            <p className="dialog-note" data-unsaved={model.dirty.length > 0 ? "true" : undefined}>
              {model.dirty.length === 0
                ? "No unsaved changes."
                : `${model.dirty.length} ${model.dirty.length === 1 ? "block" : "blocks"} edited, not saved yet.`}
            </p>
          ) : null}
        </div>
        <div className="settings-foot-actions">
          <button type="button" className="primary-button" title="Save every edited block (Ctrl/⌘ S)" disabled={!canSave} onClick={() => void model.save()}>
            {model.busy ? "Saving…" : "Save"}
          </button>
        </div>
      </footer>
    </div>
  );
}
