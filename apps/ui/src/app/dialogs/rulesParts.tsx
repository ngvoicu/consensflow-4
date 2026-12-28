import { type KeyboardEvent, useEffect } from "react";
import type { RuleSetView } from "../../bindings/RuleSetView";
import { blocksWords, type RuleKey, ruleLabel } from "../globalRules";
import { useLatest } from "../hooks";
import { listed } from "../projectForms";
import type { RulesNotice, SavedRules } from "../useRules";
import type { SaveState } from "./CapabilitiesSection";
import { OverLimit } from "./RulesEditor";

/** The rule sets to pick from: those ConsensFlow offers, then the person's own. */
export function RuleSetOptions({ sets }: { sets: readonly RuleSetView[] }) {
  return [
    { label: "Built in", of: sets.filter((one) => one.builtIn) },
    { label: "Yours", of: sets.filter((one) => !one.builtIn) },
  ].map(({ label, of }) =>
    of.length > 0 ? (
      <optgroup key={label} label={label}>
        {of.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </optgroup>
    ) : null,
  );
}

/** One line on a rule set: the person's own say nothing of themselves. */
export const aboutSet = (set: RuleSetView): string => set.about ?? "Your own rule set.";

/** Why the rule sets could not be read, where they are only to be picked from. */
export function RuleSetsUnread({ problem, reload }: { problem: string | null; reload: () => void }) {
  return (
    <div className="rules-refusal">
      <p className="dialog-refusal" role="alert">
        The rule sets could not be read: {problem}
      </p>
      <button type="button" className="link-button" onClick={reload}>
        Try again
      </button>
    </div>
  );
}

/** Tells the dialog around rules how much is typed there and not saved, and how the save of it stands. */
export function useSaveTold({ dirty, busy, refusal }: SavedRules, onDirtyCount: (count: number) => void, onSaveState: (state: SaveState) => void): void {
  const told = useLatest({ onDirtyCount, onSaveState });
  useEffect(() => told.current.onDirtyCount(dirty.length), [told, dirty.length]);
  useEffect(() => told.current.onSaveState(busy ? "saving" : refusal !== null ? "refused" : "idle"), [told, busy, refusal]);
}

/** Ctrl/⌘ S saves; `held` while a question stands over the editor. */
export const saveKey = (rules: SavedRules, held: boolean) => (event: KeyboardEvent) => {
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
    event.preventDefault();
    if (rules.canSave && !held) {
      void rules.save();
    }
  }
};

/** What was last done, said beside Save: in a word, then what comes of it. A set put in the drafts is said above them. */
function noticeWords(notice: RulesNotice, savedWords: (notified: readonly string[]) => string): [string, string] | null {
  switch (notice.did) {
    case "applied":
      return null;
    case "saved":
      return [`Saved ${blocksWords(notice.blocks)}.`, savedWords(notice.notified)];
    case "made":
      return [`Made ${notice.name}.`, ""];
    case "renamed":
      return [`Renamed to ${notice.name}.`, ""];
    case "deleted":
      return [`${notice.name} is deleted.`, "Threads that have a copy keep it."];
    case "reloaded": {
      if (notice.kept === 0) {
        return ["Read the newer rules.", "You have no edits over them."];
      }
      const kept = `Your ${blocksWords(notice.kept, "edited ")} ${notice.kept === 1 ? "is" : "are"} kept over them, not saved yet.`;
      return ["Read the newer rules.", notice.both.length === 0 ? kept : `${kept} ${listed(notice.both.map(ruleLabel))} changed there too: Save replaces that text, Revert shows it.`];
    }
  }
}

/** Under rules kept on the host: how they stand, and the one Save of what was typed. */
export function RulesFoot({
  rules,
  connected,
  readOnly = null,
  savedWords,
  onPick,
}: {
  rules: SavedRules;
  connected: boolean;
  /** Why these rules cannot be changed, where they cannot: there is no Save then. */
  readOnly?: string | null | undefined;
  /** What comes of a save, given the running members it reaches (`<thread>/@<member>`). */
  savedWords: (notified: readonly string[]) => string;
  onPick: (key: RuleKey) => void;
}) {
  const { dirty, over, busy, refusal } = rules;
  const said = rules.notice && noticeWords(rules.notice, savedWords);
  return (
    <footer className="settings-foot">
      <div className="settings-foot-status">
        {over.length > 0 ? <OverLimit over={over} holdsBack="saving" onPick={onPick} /> : null}
        {refusal ? (
          <div className="rules-refusal">
            <p className="dialog-refusal" role="alert">
              {refusal}
            </p>
            <button type="button" className="link-button" title="Read the newer rules, and keep your edits over them" disabled={busy} onClick={() => void rules.takeNewer()}>
              {dirty.length > 0 ? "Reload and keep my edits" : "Reload"}
            </button>
          </div>
        ) : null}
        {!connected ? (
          <p className="dialog-note">
            Not connected to the host.{dirty.length > 0 ? " What you typed is kept here until it is back." : " Nothing can be saved until it is back."}
          </p>
        ) : null}
        {said ? (
          <div className="rules-saved" role="status">
            <strong>{said[0]}</strong> {said[1]}
          </div>
        ) : rules.read.phase === "ready" && over.length === 0 && !refusal ? (
          <p className="dialog-note" data-unsaved={dirty.length > 0 ? "true" : undefined}>
            {readOnly ?? (dirty.length > 0 ? `${blocksWords(dirty.length)} edited, not saved yet.` : "No unsaved changes.")}
          </p>
        ) : null}
      </div>
      {readOnly === null ? (
        <div className="settings-foot-actions">
          <button type="button" className="quiet-button" disabled={busy || dirty.length === 0} onClick={rules.discard}>
            Discard
          </button>
          <button type="button" className="primary-button" title="Save every edited block (Ctrl/⌘ S)" disabled={!rules.canSave} onClick={() => void rules.save()}>
            {busy ? "Saving…" : "Save"}
          </button>
        </div>
      ) : null}
    </footer>
  );
}
