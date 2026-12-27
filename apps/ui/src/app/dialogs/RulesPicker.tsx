import { useId, useState } from "react";
import type { RuleKey } from "../globalRules";
import { capitalize } from "../projectForms";
import type { RulesChoice, RulesPick } from "../useRules";
import { OverLimit, RulesEditor } from "./RulesEditor";

/** The rules a thread about to be started begins with: one pick, and all of them to read and edit where asked. */
export function RulesPicker({ rules, disabled = false }: { rules: RulesChoice; disabled?: boolean | undefined }) {
  const id = useId();
  const [block, setBlock] = useState<RuleKey>("all");
  return (
    <div className="rules-picker">
      <label htmlFor={`${id}-pick`}>Rules</label>
      <div className="rules-picker-row">
        <select
          id={`${id}-pick`}
          name="rules"
          value={rules.picked}
          disabled={disabled}
          aria-describedby={`${id}-about`}
          onChange={(event) => rules.pick(event.target.value as RulesPick)}
        >
          {rules.options.map(({ pick, label }) => (
            <option key={pick} value={pick}>
              {label}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="quiet-button"
          aria-expanded={rules.open}
          aria-controls={`${id}-editor`}
          onClick={() => rules.setOpen(!rules.open)}
        >
          {rules.open ? "Hide rules" : "View & edit"}
        </button>
        <p className="dialog-help" id={`${id}-about`}>
          {rules.about}
        </p>
      </div>
      {/* The editor says it itself, where it is open. */}
      {!rules.open && rules.read.phase === "failed" && !rules.ready ? (
        <div className="rules-refusal">
          <p className="dialog-refusal" role="alert">
            {capitalize(rules.what)} could not be read: {rules.read.problem}
          </p>
          <button type="button" className="link-button" onClick={rules.read.reload}>
            Try again
          </button>
        </div>
      ) : null}
      {rules.over.length > 0 ? (
        <OverLimit
          over={rules.over}
          holdsBack="starting"
          onPick={(key) => {
            setBlock(key);
            rules.setOpen(true);
          }}
        />
      ) : null}
      <div className="rules-picker-editor" id={`${id}-editor`} hidden={!rules.open}>
        {rules.open ? (
          <RulesEditor
            rules={rules}
            copy={{ what: rules.what, where: "in this thread", reach: "In place before any terminal starts. Change them later in Thread settings → Rules." }}
            disabled={disabled}
            picked={block}
            onPick={setBlock}
          />
        ) : null}
      </div>
    </div>
  );
}
