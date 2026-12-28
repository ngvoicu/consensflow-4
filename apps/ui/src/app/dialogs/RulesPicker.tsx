import { useId, useState } from "react";
import { NO_RULES, type RuleKey } from "../globalRules";
import { type RulesChoice, SAME } from "../useRules";
import { OverLimit, RulesEditor } from "./RulesEditor";
import { RuleSetOptions, RuleSetsUnread } from "./rulesParts";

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
          value={rules.picked ?? ""}
          disabled={disabled}
          aria-describedby={`${id}-about`}
          onChange={(event) => rules.pick(event.target.value)}
        >
          {rules.picked === null ? <option value="">{rules.setsRead.phase === "failed" ? "Pick one" : "Reading…"}</option> : null}
          {rules.source ? <option value={SAME}>Same as {rules.source.label}</option> : null}
          <RuleSetOptions sets={rules.sets} />
          <option value={NO_RULES.id}>{NO_RULES.name}</option>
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
      {/* The editor says it itself, where it is open and has nothing else to show. */}
      {rules.setsRead.phase === "failed" && !(rules.open && rules.picked === null) ? <RuleSetsUnread {...rules.setsRead} /> : null}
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
