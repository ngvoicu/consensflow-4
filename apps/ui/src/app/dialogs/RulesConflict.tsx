import { useEffect, useId, useRef, useState } from "react";
import type { RoleRulesArchive } from "../../bindings/RoleRulesArchive";
import type { RoleRulesConflict } from "../../bindings/RoleRulesConflict";
import { formatLocalTime } from "../boardMessages";
import { blockState, bytesWords, type ConflictPick, rulesResolveCall, utf8Bytes } from "../globalRules";
import { Icon, ICONS } from "../parts";
import type { RulesModel } from "./GlobalRulesSection";

/** The role both blocks belong to now, as it is named wherever a person reads it. */
const ROLE = "Architect / Advisor";

/** The four ways to resolve, in the order they are offered: what each is called, what it does, and its press. */
const PICKS: ReadonlyArray<{ pick: ConflictPick; label: string; does: string }> = [
  { pick: "keepArchitect", label: "Keep Architect rules", does: "The Architect text becomes the role's rules." },
  { pick: "keepAdvisor", label: "Keep Advisor rules", does: "The Advisor text becomes the role's rules." },
  { pick: "replace", label: "Write replacement text", does: "A text you write here becomes the role's rules." },
  { pick: "clear", label: `Clear ${ROLE} rules`, does: "The role has no rules of its own, only those for all roles." },
];

/** What the last resolve did, as the foot of the page says it. */
export function resolvedWords(pick: ConflictPick): string {
  switch (pick) {
    case "keepArchitect":
      return `Resolved: every ${ROLE} is given the Architect rules.`;
    case "keepAdvisor":
      return `Resolved: every ${ROLE} is given the Advisor rules.`;
    case "replace":
      return `Resolved: every ${ROLE} is given your replacement text.`;
    case "clear":
      return `Resolved: the ${ROLE} rules are cleared.`;
  }
}

/** One of the two original texts, as the host keeps it: read, selected and scrolled, never typed in. */
function RulesOriginal({ whose, text, bytes }: { whose: "Architect" | "Advisor"; text: string; bytes: number }) {
  const title = `${whose} rules`;
  return (
    <article className="rules-original" data-original={whose.toLowerCase()}>
      <h4 className="rules-original-head">
        {title} <span className="rules-original-bytes">{bytesWords(bytes)}</span>
      </h4>
      {/* Reached by keyboard, to be scrolled by it. */}
      <div className="rules-original-text" role="region" aria-label={`${title}, read-only, ${bytesWords(bytes)}`} tabIndex={0}>
        {text}
      </div>
    </article>
  );
}

/**
 * The Architect / Advisor block while this host holds different rules for `architect` and for
 * the legacy `advisor`: both originals with their sizes, and the person's one explicit choice
 * between them, a text of their own, or none. Nothing is picked for them, a clear is asked about
 * once more, and the choice is sent for the pair shown (`conflict.token`), so a pair changed
 * elsewhere meanwhile is refused by the host and read again here. The texts and choices scroll;
 * the press that sends the choice, and what is said of it, keep their own row under them.
 */
export function RulesConflictPanel({ model, conflict, connected }: { model: RulesModel; conflict: RoleRulesConflict; connected: boolean }) {
  const [pick, setPick] = useState<ConflictPick | null>(null);
  const [confirmingClear, setConfirmingClear] = useState(false);
  const group = useId();
  const overId = useId();
  const resolveButton = useRef<HTMLButtonElement>(null);
  const texts = useRef<HTMLDivElement>(null);
  const max = model.maxBytes;
  const replacement = blockState("", model.replacement, max);
  const call = pick === null ? null : rulesResolveCall(conflict, pick, model.replacement, max);
  const canResolve = connected && !model.busy && call !== null;
  const tone = replacement.over ? "over" : replacement.bytes > max * 0.9 ? "near" : "ok";
  const picked = PICKS.find((one) => one.pick === pick);

  // The replacement opens last in the scroll: brought into sight when asked for, and not focused,
  // so the arrow keys still walk the four choices.
  useEffect(() => {
    if (pick === "replace" && texts.current) {
      texts.current.scrollTop = texts.current.scrollHeight;
    }
  }, [pick]);

  const choose = (next: ConflictPick) => {
    setPick(next);
    setConfirmingClear(false);
  };
  const resolve = () => {
    setConfirmingClear(false);
    if (pick !== null) {
      void model.resolve(pick);
    }
  };

  return (
    <section className="rules-conflict" aria-labelledby="rules-editor-title">
      <div className="rules-editor" ref={texts}>
        <header className="rules-editor-head">
          <div className="rules-editor-about">
            <h3 id="rules-editor-title">
              {ROLE} <span className="rules-conflict-tag">Conflict</span>
            </h3>
            <p className="dialog-help">
              Architect and Advisor are one role now, and this host holds different rules for each. Choose what every {ROLE} is given from here on;
              until then, those already hired keep the rules they had. Both texts stay readable here after you choose.
            </p>
          </div>
        </header>
        <div className="rules-originals">
          <RulesOriginal whose="Architect" text={conflict.architect} bytes={conflict.architectBytes} />
          <RulesOriginal whose="Advisor" text={conflict.advisor} bytes={conflict.advisorBytes} />
        </div>
        <fieldset className="rules-conflict-picks" disabled={model.busy}>
          <legend>Resolve as</legend>
          {PICKS.map((one) => (
            <label key={one.pick} className="rules-conflict-pick" data-picked={pick === one.pick ? "true" : undefined}>
              <input type="radio" name={group} value={one.pick} checked={pick === one.pick} onChange={() => choose(one.pick)} />
              <span className="rules-conflict-pick-label">{one.label}</span>
              <span className="rules-conflict-pick-does">{one.does}</span>
            </label>
          ))}
        </fieldset>
        {pick === "replace" ? (
          <>
            <textarea
              className="rules-text rules-replacement"
              aria-label={`Replacement rules for ${ROLE}`}
              aria-invalid={replacement.over ? "true" : undefined}
              aria-describedby={replacement.over ? overId : undefined}
              value={model.replacement}
              disabled={model.busy}
              placeholder={`Standing rules for every ${ROLE}, in plain words.`}
              onChange={(event) => model.setReplacement(event.target.value)}
            />
            <div className="rules-meter rules-replacement-meter" data-tone={tone}>
              <span className="rules-meter-count">
                {bytesWords(replacement.bytes)} of {bytesWords(max)}
              </span>
            </div>
          </>
        ) : null}
      </div>
      <div className="rules-conflict-act">
        {model.resolveRefusal ? (
          <div className="rules-conflict-refused">
            <p className="dialog-refusal" role="alert">
              Not resolved: {model.resolveRefusal}
            </p>
            <button type="button" className="quiet-button" onClick={model.reload}>
              Read the rules again
            </button>
          </div>
        ) : null}
        {confirmingClear && pick === "clear" && !model.busy ? (
          <div
            className="rules-recommend-confirm"
            role="alert"
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setConfirmingClear(false);
                resolveButton.current?.focus();
              }
            }}
          >
            <span>
              Clear the {ROLE} rules? The role has no rules of its own until you write some. Both texts stay readable here, and neither is put back
              by itself.
            </span>
            <button
              type="button"
              className="quiet-button"
              autoFocus
              onClick={() => {
                setConfirmingClear(false);
                resolveButton.current?.focus();
              }}
            >
              Cancel
            </button>
            <button type="button" className="danger-button" onClick={resolve}>
              Clear rules
            </button>
          </div>
        ) : null}
        <div className="rules-editor-foot">
          <button
            ref={resolveButton}
            type="button"
            className={pick === "clear" ? "danger-button" : "primary-button"}
            disabled={!canResolve}
            onClick={() => (pick === "clear" ? setConfirmingClear(true) : resolve())}
          >
            {model.resolving ? "Resolving…" : (picked?.label ?? "Resolve conflict")}
          </button>
          {replacement.over && pick === "replace" ? (
            <p className="dialog-refusal" id={overId} role="alert">
              {bytesWords(replacement.bytes)} is {bytesWords(replacement.bytes - max)} over the limit of {bytesWords(max)}. Shorten the replacement
              to resolve.
            </p>
          ) : pick === "replace" && !replacement.filled ? (
            <p className="dialog-note">Write the replacement text first. To give the role no rules, choose Clear {ROLE} rules.</p>
          ) : pick === null ? (
            <p className="dialog-note">Nothing is chosen for you: pick one of the four.</p>
          ) : !connected ? (
            <p className="dialog-note">Not connected to the host. Nothing can be resolved until it is back.</p>
          ) : null}
        </div>
      </div>
    </section>
  );
}

/**
 * Both original texts as they stood when the person resolved their conflict: folded under one
 * quiet line above the block's editor, and read only. Nothing here puts either back in use,
 * after a clear as after any other choice.
 */
export function RulesArchive({ archive }: { archive: RoleRulesArchive }) {
  const [open, setOpen] = useState(false);
  const panel = useId();
  const resolved = new Date(archive.resolvedAtMs);
  return (
    <>
      <button
        type="button"
        className="rules-builtin-toggle"
        aria-expanded={open}
        aria-controls={panel}
        aria-label="Earlier Architect and Advisor rules, kept read-only"
        onClick={() => setOpen((was) => !was)}
      >
        <Icon paths={ICONS.archive} />
        <span>Earlier Architect and Advisor rules</span>
        <Icon paths={ICONS.fold} />
      </button>
      <div className="rules-archive" id={panel} hidden={!open}>
        {open ? (
          <>
            <p className="rules-builtin-note">
              <span className="rules-builtin-tag">Read-only</span>
              Kept as they were when their conflict was resolved on{" "}
              <time dateTime={Number.isFinite(resolved.getTime()) ? resolved.toISOString() : undefined}>{formatLocalTime(archive.resolvedAtMs)}</time>.
              Neither is in use, and neither is put back by itself.
            </p>
            <div className="rules-originals">
              <RulesOriginal whose="Architect" text={archive.architect} bytes={utf8Bytes(archive.architect)} />
              <RulesOriginal whose="Advisor" text={archive.advisor} bytes={utf8Bytes(archive.advisor)} />
            </div>
          </>
        ) : null}
      </div>
    </>
  );
}
