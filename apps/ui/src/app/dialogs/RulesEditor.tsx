import { Fragment, type KeyboardEvent, useId, useRef, useState } from "react";
import { bytesWords, RULE_GROUPS, type RuleKey, ruleLabel } from "../globalRules";
import { Icon, ICONS } from "../parts";
import { capitalize } from "../projectForms";
import type { EditableRules } from "../useRules";

const count = new Intl.NumberFormat("en-US");

/** What the editor says of the rules it holds, where they differ by whose they are. */
export interface RulesCopy {
  /** What is read, as its errors name it: "this thread's rules". */
  what: string;
  /** Whose briefs they join: "in this thread". */
  where: string;
  /** When they reach a team member. */
  reach: string;
  /** The page around the editor warns against secrets itself. */
  secretsSaid?: boolean;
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
 * Eleven rule blocks: a grouped list (which hold text, how large each is, which are edited or too
 * large) and one editor for the block picked. The drafts live in `rules`, so picking another block
 * loses none of them. Above the editor, folded until asked for, ConsensFlow's own instructions for
 * the block picked: read there, and no part of what is typed, counted or saved.
 *
 * The same wherever rules are read or edited: a rule set's, a thread's, or those of a thread about to
 * be started. How they are saved, if at all, is its owner's.
 */
export function RulesEditor({
  rules,
  copy,
  disabled = false,
  readOnly = false,
  picked,
  onPick,
}: {
  rules: EditableRules;
  copy: RulesCopy;
  disabled?: boolean | undefined;
  /** The rules are only to be read, and copied from. */
  readOnly?: boolean | undefined;
  picked: RuleKey;
  onPick: (key: RuleKey) => void;
}) {
  const id = useId();
  // Stays as the person left it from block to block: open on one, it shows the next one's.
  const [builtInOpen, setBuiltInOpen] = useState(false);
  const rail = useRef<HTMLElement>(null);
  const { read, states, maxBytes: max } = rules;
  const ready = read.phase === "ready";
  const state = states[picked];
  const label = ruleLabel(picked);
  const builtIn = rules.builtIn[picked];
  const tone = state.over ? "over" : state.bytes > max * 0.9 ? "near" : "ok";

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
    <div className="rules-body">
      <nav className="rules-rail" aria-label="Rule blocks" ref={rail} onKeyDown={railKey}>
        {RULE_GROUPS.map((group) => (
          <section key={group.title} className="rules-group" aria-label={group.title}>
            <h3 className="rules-group-title">{group.title}</h3>
            <ul>
              {group.entries.map((entry) => {
                const one = states[entry.key];
                const said = ready
                  ? `${entry.label}: ${one.filled ? `filled, ${bytesWords(one.bytes)} of ${bytesWords(max)}` : "empty"}${one.over ? ", over the limit" : ""}${one.dirty ? ", edited" : ""}`
                  : entry.label;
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
                      onClick={() => onPick(entry.key)}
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

      {read.phase === "loading" ? (
        <div className="settings-state" role="status">
          <p className="dialog-help">Reading {copy.what}…</p>
        </div>
      ) : read.phase === "failed" ? (
        <div className="settings-state">
          <h3>{capitalize(copy.what)} could not be read</h3>
          <p className="dialog-refusal" role="alert">
            {read.problem}
          </p>
          <button type="button" className="quiet-button" onClick={read.reload}>
            Try again
          </button>
        </div>
      ) : (
        <section className="rules-editor" aria-labelledby={`${id}-title`}>
          <header className="rules-editor-head">
            <div className="rules-editor-about">
              <h3 id={`${id}-title`}>{label}</h3>
              <p className="dialog-help">
                {picked === "all"
                  ? `Added to the role brief of every team member ${copy.where}, ahead of their role's own block.`
                  : `Added to the role brief of every ${label} ${copy.where}, after the All roles block.`}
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
                aria-controls={`${id}-builtin`}
                aria-label={`Built-in instructions for ${label}`}
                onClick={() => setBuiltInOpen((was) => !was)}
              >
                <Icon paths={ICONS.info} />
                <span>Built-in instructions</span>
                <Icon paths={ICONS.fold} />
              </button>
              <div className="rules-builtin" id={`${id}-builtin`} hidden={!builtInOpen}>
                {builtInOpen ? (
                  <>
                    <p className="rules-builtin-note">
                      <span className="rules-builtin-tag">Read-only</span>
                      Given by ConsensFlow to every {picked === "all" ? "team member" : label}, ahead of these rules. Not counted in their{" "}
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
            aria-describedby={state.over ? `${id}-over` : undefined}
            value={state.text}
            disabled={disabled}
            readOnly={readOnly}
            placeholder={
              readOnly
                ? "Empty in this rule set."
                : picked === "all"
                ? "Standing rules for every team member, in plain words.\nFor example: Use pnpm, never npm. Do not push unless asked."
                : `Standing rules for every ${label}, in plain words.`
            }
            onChange={(event) => rules.edit(picked, event.target.value)}
          />
          {readOnly ? null : (
            <div className="rules-editor-foot">
              <button type="button" className="quiet-button" disabled={disabled || state.text === ""} onClick={() => rules.edit(picked, "")}>
                Clear block
              </button>
              {state.dirty ? (
                <button type="button" className="quiet-button" title={`Take back the edits to ${label}`} disabled={disabled} onClick={() => rules.revert(picked)}>
                  Revert
                </button>
              ) : null}
              {state.over ? (
                <p className="dialog-refusal" id={`${id}-over`} role="alert">
                  {bytesWords(state.bytes)} is {bytesWords(state.bytes - max)} over the limit of {bytesWords(max)}. Shorten this block.
                </p>
              ) : state.dirty && !state.filled ? (
                <p className="dialog-note">Empty: this block is cleared.</p>
              ) : null}
            </div>
          )}
          <p className="dialog-help rules-reach">
            {copy.reach}
            {copy.secretsSaid ? null : " Do not store secrets or tokens here."}
          </p>
        </section>
      )}
    </div>
  );
}

/** The blocks too large to be kept, each a press away, and what they hold back. */
export function OverLimit({ over, holdsBack, onPick }: { over: readonly RuleKey[]; holdsBack: "saving" | "starting"; onPick: (key: RuleKey) => void }) {
  const one = over.length === 1;
  return (
    <p className="dialog-refusal rules-over-list">
      Over the limit:{" "}
      {over.map((key, at) => (
        <span key={key}>
          {at > 0 ? ", " : ""}
          <button type="button" className="link-button" onClick={() => onPick(key)}>
            {ruleLabel(key)}
          </button>
        </span>
      ))}
      . {holdsBack === "saving" ? `Nothing is saved until ${one ? "it fits" : "they fit"}.` : `Trim ${one ? "this block" : "these blocks"} to fit before starting.`}
    </p>
  );
}
