import { useId } from "react";
import { blocksWords, type RuleChange, type RuleKey, ruleLabel } from "../globalRules";
import { type DiffLine, lineDiff } from "../lineDiff";
import { capitalize, listed } from "../projectForms";

const DOES = { replace: "Replaces", clear: "Clears", fill: "Fills" } as const;

/** "Replaces 2 blocks, clears 1 block and fills 6 empty blocks". */
export function changesWords(changes: readonly RuleChange[]): string {
  const of = (kind: RuleChange["kind"]) => changes.filter((change) => change.kind === kind).length;
  const [replaced, cleared, filled] = [of("replace"), of("clear"), of("fill")];
  return capitalize(
    listed([
      ...(replaced > 0 ? [`replaces ${blocksWords(replaced)}`] : []),
      ...(cleared > 0 ? [`clears ${blocksWords(cleared)}`] : []),
      ...(filled > 0 ? [`fills ${blocksWords(filled, "empty ")}`] : []),
    ]),
  );
}

/** One side of a change, its lines that are not on the other side marked. */
function Side({ title, lines, as: Mark, empty }: { title: string; lines: readonly DiffLine[]; as: "del" | "ins"; empty: string }) {
  return (
    <div className="rules-change-side">
      <h5>{title}</h5>
      {lines.length === 0 ? (
        <p className="dialog-note">{empty}</p>
      ) : (
        <div className="rules-change-text">
          {lines.map(({ text, changed }, at) => (
            // Keyed by place: the lines are drawn whole each time and never move.
            <div key={at} data-changed={changed ? "true" : undefined}>
              {changed ? <Mark>{text}</Mark> : text}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * Asked before a rule set overwrites or clears any text: each block it would, as it is now beside
 * as it would be. The empty blocks it fills are only named. Applying puts all of it in the drafts.
 */
export function RulesReview({
  name,
  changes,
  unsaved,
  onApply,
  onCancel,
}: {
  /** The rule set's name. */
  name: string;
  changes: readonly RuleChange[];
  /** The blocks whose text now is an edit not saved: lost once it is written over. */
  unsaved: readonly RuleKey[];
  onApply: () => void;
  onCancel: () => void;
}) {
  const titleId = useId();
  const over = changes.filter((change) => change.kind !== "fill");
  const filled = changes.filter((change) => change.kind === "fill").map((change) => ruleLabel(change.key));
  return (
    <section
      className="rules-review"
      aria-labelledby={titleId}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          onCancel();
        }
      }}
    >
      <header className="rules-review-head">
        <h3 id={titleId}>Apply {name}?</h3>
        <p className="dialog-help">
          {changesWords(changes)}. It goes into the drafts: nothing is saved until you press Save, and each block can be reverted.
        </p>
      </header>
      {/* Reached by keyboard, to be scrolled by it. */}
      <div className="rules-review-list" role="region" aria-label="Blocks with text that would change" tabIndex={0}>
        {over.map(({ key, kind, before, after }) => {
          const lines = lineDiff(before, after);
          return (
            <article key={key} className="rules-change" data-key={key} data-kind={kind}>
              <h4>
                {ruleLabel(key)} <span className="rules-change-kind">{DOES[kind]}</span>
              </h4>
              <div className="rules-change-sides">
                <Side title={unsaved.includes(key) ? "Now, your unsaved edit" : "Now"} lines={lines.before} as="del" empty="Empty" />
                <Side title={name} lines={lines.after} as="ins" empty="Empty: the block is cleared." />
              </div>
            </article>
          );
        })}
        {filled.length > 0 ? (
          <p className="dialog-help rules-review-fills">
            Also fills {blocksWords(filled.length, "empty ")}: {listed(filled)}.
          </p>
        ) : null}
      </div>
      <footer className="settings-foot">
        <div className="settings-foot-actions">
          <button type="button" className="quiet-button" autoFocus onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="primary-button" onClick={onApply}>
            Apply as drafts
          </button>
        </div>
      </footer>
    </section>
  );
}
