import { useEffect, useRef, useState } from "react";
import type { RuleSetView } from "../../bindings/RuleSetView";
import type { Bridge } from "../../host/bridge";
import { keptRules, NO_RULES, type RuleKey, ruleSetMatch, rulesWords } from "../globalRules";
import { listed } from "../projectForms";
import { useRuleSets, useThreadRules } from "../useRules";
import type { SaveState } from "./CapabilitiesSection";
import { type RulesCopy, RulesEditor } from "./RulesEditor";
import { aboutSet, RulesFoot, RuleSetOptions, RuleSetsUnread, saveKey, useSaveTold } from "./rulesParts";
import { changesWords, RulesReview } from "./RulesReview";

const COPY: RulesCopy = {
  what: "this thread's rules",
  where: "in this thread",
  reach:
    "Running Chief, Counsels, and Consensus Coordinator pick up updated rules on their next turn. Running task terminals finish on the rules they started with.",
};

function savedWords(notified: readonly string[]): string {
  const seats = notified.map((seat) => seat.slice(seat.indexOf("@")));
  return seats.length === 0
    ? "Only this thread's rules changed."
    : `${listed(seats)} ${seats.length === 1 ? "picks up the updated rules on its" : "pick up the updated rules on their"} next turn.`;
}

/**
 * One thread's rules, edited and saved (Thread settings).
 *
 * Above the blocks, which rule set the rules are on, told by their text, and a rule set to put over
 * them, or none. Where that fills empty blocks alone it is staged at once; where it would overwrite or
 * clear any text, the old and the new are shown side by side first. Either way a copy goes into the
 * drafts, which the one Save sends: the set and the thread have nothing more to do with each other.
 */
export function RulesSection({
  bridge,
  thread,
  connected,
  onDirtyCount,
  onSaveState,
}: {
  bridge: Bridge;
  thread: string;
  connected: boolean;
  onDirtyCount: (count: number) => void;
  onSaveState: (state: SaveState) => void;
}) {
  const rules = useThreadRules(bridge, thread, connected);
  const { busy, notice } = rules;
  const ready = rules.read.phase === "ready";
  const [picked, setPicked] = useState<RuleKey>("all");
  useSaveTold(rules, onDirtyCount, onSaveState);

  const library = useRuleSets(bridge, connected);
  const sets = library.told?.sets ?? null;
  const now = keptRules(rules.states);
  const [chosen, setChosen] = useState<string | null>(null);
  const set = sets ? ([...sets, NO_RULES].find((one) => one.id === chosen) ?? ruleSetMatch(now, sets)?.set ?? sets[0] ?? NO_RULES) : null;
  const offered = set ? rules.changesBy(set) : [];

  /** What is being reviewed. Its changes are told afresh each time, so none is confirmed that no longer stands. */
  const [review, setReview] = useState<RuleSetView | null>(null);
  const reviewed = review ? rules.changesBy(review) : [];
  const reviewing = review !== null && ready && !busy && reviewed.length > 0;

  const panel = useRef<HTMLDivElement>(null);
  const apply = useRef<HTMLButtonElement>(null);
  /** Where the focus goes once the review is gone: back to what asked for it or, once applied, to the blocks it changed. */
  const afterReview = useRef<(() => HTMLElement | null | undefined) | null>(null);
  const endReview = (applied: boolean) => {
    setReview(null);
    afterReview.current = applied ? () => panel.current?.querySelector<HTMLElement>('.rules-entry[aria-current="true"]') : () => apply.current;
  };
  useEffect(() => {
    if (!reviewing && afterReview.current) {
      afterReview.current()?.focus();
      afterReview.current = null;
    }
  }, [reviewing]);

  const applied = notice?.did === "applied" ? notice : null;

  return (
    <div className="settings-panel" ref={panel} onKeyDown={saveKey(rules, reviewing)}>
      {reviewing ? (
        <RulesReview
          name={review.name}
          changes={reviewed}
          unsaved={rules.dirty}
          onCancel={() => endReview(false)}
          onApply={() => {
            rules.stage(review);
            endReview(true);
          }}
        />
      ) : null}
      {/* Kept while a review is shown: the block picked, and what is open in it. */}
      <div className="settings-panel" hidden={reviewing}>
        <section className="rules-bar" aria-label="Rule set for this thread">
          <div className="rules-bar-now">
            <p>
              Rules now <strong>{ready ? rulesWords(now, sets) : "…"}</strong>
            </p>
            <p className="dialog-note">Copied once. Changes here affect only this thread.</p>
          </div>
          <div className="rules-bar-offer">
            <select aria-label="Rule set" value={set?.id ?? ""} disabled={!set || !ready || busy} onChange={(event) => setChosen(event.target.value)}>
              {sets ? (
                <>
                  <RuleSetOptions sets={sets} />
                  <option value={NO_RULES.id}>{NO_RULES.name}</option>
                </>
              ) : (
                <option value="">{library.read.phase === "failed" ? "Not read" : "Reading…"}</option>
              )}
            </select>
            <button
              ref={apply}
              type="button"
              className="quiet-button"
              disabled={!set || !ready || busy || offered.length === 0}
              onClick={() => {
                if (set && offered.some((change) => change.kind !== "fill")) {
                  setReview(set);
                } else if (set) {
                  rules.stage(set);
                }
              }}
            >
              Apply rule set
            </button>
          </div>
          <div className="rules-bar-state">
            {/* There before a press, to be heard when one fills it. */}
            <p className="dialog-note" role="status" data-tone="pending">
              {applied
                ? applied.unsaved
                  ? `Applied ${applied.name} as drafts. Look through the edited blocks, then Save.`
                  : `Applied ${applied.name}: the same as what is saved.`
                : null}
            </p>
            {ready && library.read.phase === "failed" ? (
              <RuleSetsUnread {...library.read} />
            ) : ready && set && !applied ? (
              <p className="dialog-note">
                {aboutSet(set)} {offered.length === 0 ? "These rules match it." : `${changesWords(offered)}.`}
              </p>
            ) : null}
          </div>
        </section>

        <RulesEditor rules={rules} copy={COPY} disabled={busy} picked={picked} onPick={setPicked} />
        <RulesFoot rules={rules} connected={connected} savedWords={savedWords} onPick={setPicked} />
      </div>
    </div>
  );
}
