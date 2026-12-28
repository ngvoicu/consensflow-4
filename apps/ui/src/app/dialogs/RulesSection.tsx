import { useEffect, useRef, useState } from "react";
import type { GlobalRules } from "../../bindings/GlobalRules";
import type { Bridge } from "../../host/bridge";
import { blocksWords, keptRules, presetMatch, RULE_PRESETS, type RuleKey, ruleLabel, type RuleSet, rulesByKey, rulesWords } from "../globalRules";
import { useLatest } from "../hooks";
import { listed } from "../projectForms";
import { readRules, type RulesNotice, useSavedRules } from "../useRules";
import type { SaveState } from "./CapabilitiesSection";
import { OverLimit, type RulesCopy, RulesEditor } from "./RulesEditor";
import { changesWords, RulesReview } from "./RulesReview";

const DEFAULT_COPY: RulesCopy = {
  what: "the Default rules",
  where: "in new threads",
  reach: "A template: new threads begin with a copy of it. Threads you already have keep their rules until you apply the default rules and save, in their Thread settings → Rules.",
  // In the head of App settings, over every section of it.
  secretsSaid: true,
};

const THREAD_COPY: RulesCopy = {
  what: "this thread's rules",
  where: "in this thread",
  reach:
    "Running Chief, Counsels, and Consensus Coordinator pick up updated rules on their next turn. Running task terminals finish on the rules they started with.",
};

/** What was last done, said beside Save. */
function noticeWords(notice: Exclude<RulesNotice, { did: "applied" }>, thread: string | null): string {
  if (notice.did === "saved") {
    if (thread === null) {
      return "New threads begin with these rules. Existing threads keep theirs.";
    }
    const seats = notice.notified.map((seat) => seat.slice(seat.indexOf("@")));
    return seats.length === 0
      ? "Only this thread's rules changed."
      : `${listed(seats)} ${seats.length === 1 ? "picks up the updated rules on its" : "pick up the updated rules on their"} next turn.`;
  }
  if (notice.kept === 0) {
    return "None of your edits differ from them.";
  }
  const kept = `Your ${blocksWords(notice.kept, "edited ")} ${notice.kept === 1 ? "is" : "are"} kept over them, not saved yet.`;
  return notice.both.length === 0 ? kept : `${kept} ${listed(notice.both.map(ruleLabel))} changed there too: Save replaces that text, Revert shows it.`;
}

/**
 * Rules kept on the host, edited and saved: the Default rules (App settings) where `thread` is null,
 * else those of one thread (Thread settings).
 *
 * Above the blocks, which preset the rules are on, told by their text, and what may be put over
 * them: a preset, and on a thread the Default rules. Where that fills empty blocks alone it is
 * staged at once; where it would overwrite or clear any text, the old and the new are shown side by
 * side first. Either way it only fills the drafts, which the one Save sends.
 */
export function RulesSection({
  bridge,
  thread,
  connected,
  onDirtyCount,
  onSaveState,
}: {
  bridge: Bridge;
  thread: string | null;
  connected: boolean;
  onDirtyCount: (count: number) => void;
  onSaveState: (state: SaveState) => void;
}) {
  const rules = useSavedRules(bridge, thread, connected);
  const { notice, refusal, busy, dirty, over } = rules;
  const copy = thread === null ? DEFAULT_COPY : THREAD_COPY;
  const ready = rules.read.phase === "ready";
  const [picked, setPicked] = useState<RuleKey>("all");

  const told = useLatest({ onDirtyCount, onSaveState });
  useEffect(() => told.current.onDirtyCount(dirty.length), [told, dirty.length]);
  useEffect(() => told.current.onSaveState(busy ? "saving" : refusal !== null ? "refused" : "idle"), [told, busy, refusal]);

  const now = keptRules(rules.states);
  const [chosen, setChosen] = useState<string | null>(null);
  const preset = RULE_PRESETS.find((one) => one.id === chosen) ?? presetMatch(now)?.preset ?? RULE_PRESETS[0]!;
  const offered = rules.changesBy(preset);

  /** What is being reviewed. Its changes are told afresh each time, so none is confirmed that no longer stands. */
  const [review, setReview] = useState<RuleSet | null>(null);
  const [reading, setReading] = useState(false);
  /** Why the Default rules were not applied: they could not be read, or are here already. */
  const [notApplied, setNotApplied] = useState<{ words: string; bad: boolean } | null>(null);
  const reviewed = review ? rules.changesBy(review) : [];
  const reviewing = review !== null && ready && !busy && reviewed.length > 0;

  const panel = useRef<HTMLDivElement>(null);
  const asker = useRef<HTMLButtonElement | null>(null);
  /** Puts `set` in the drafts, asking first where text would be lost. `from`: the button that asked, given the focus back. */
  const offer = (set: RuleSet, from: HTMLButtonElement) => {
    asker.current = from;
    if (rules.changesBy(set).some((change) => change.kind !== "fill")) {
      setReview(set);
    } else {
      rules.stage(set);
    }
  };
  // By the newest render, as the answer comes after the one the press was made in.
  const offerDefault = useLatest((defaults: GlobalRules, from: HTMLButtonElement) => {
    const set = { name: "Default rules", rules: rulesByKey(defaults) };
    if (rules.changesBy(set).length === 0) {
      setNotApplied({ words: "This thread's rules match the Default rules.", bad: false });
    } else {
      offer(set, from);
    }
  });
  /** Counts the reads of the Default rules asked for or called off: only the newest is answered to. */
  const latestRead = useRef(0);
  const applyDefault = async (from: HTMLButtonElement) => {
    const turn = ++latestRead.current;
    setReading(true);
    setNotApplied(null);
    const answer = await readRules(bridge, null);
    if (turn !== latestRead.current) {
      return;
    }
    setReading(false);
    if (answer.ok) {
      offerDefault.current(answer.settings.rules, from);
    } else {
      setNotApplied({ words: `The Default rules could not be read: ${answer.why}`, bad: true });
    }
  };

  /** Where the focus goes once the review is gone: to what asked for it or, once applied, to the blocks it changed. */
  const afterReview = useRef<(() => HTMLElement | null | undefined) | null>(null);
  const endReview = (applied: boolean) => {
    setReview(null);
    afterReview.current = applied ? () => panel.current?.querySelector<HTMLElement>('.rules-entry[aria-current="true"]') : () => asker.current;
  };
  useEffect(() => {
    if (!reviewing && afterReview.current) {
      afterReview.current()?.focus();
      afterReview.current = null;
    }
  }, [reviewing]);
  // Said until the rules next change or a save begins. A read still out is called off by the same, and
  // by closing: its review would take the place of what the person has gone on to.
  useEffect(() => {
    setNotApplied(null);
    return () => {
      latestRead.current += 1;
      setReading(false);
    };
  }, [rules.states, busy]);

  /** Nothing may be put over the rules now. */
  const held = !ready || busy || reading;
  const canSave = ready && connected && !busy && dirty.length > 0 && over.length === 0;
  const applied = notice?.did === "applied" ? notice : null;

  return (
    <div
      className="settings-panel"
      ref={panel}
      onKeyDown={(event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
          event.preventDefault();
          if (canSave && !reviewing) {
            void rules.save();
          }
        }
      }}
    >
      {reviewing ? (
        <RulesReview
          name={review.name}
          changes={reviewed}
          unsaved={dirty}
          onCancel={() => endReview(false)}
          onApply={() => {
            rules.stage(review);
            endReview(true);
          }}
        />
      ) : null}
      {/* Kept while a review is shown: the block picked, and what is open in it. */}
      <div className="settings-panel" hidden={reviewing}>
        <section className="rules-presets" aria-label="Rule presets">
          <p className="rules-presets-now">
            Rules now <strong>{ready ? rulesWords(now) : "…"}</strong>
          </p>
          <div className="rules-presets-offer">
            <select aria-label="Preset" value={preset.id} disabled={held} onChange={(event) => setChosen(event.target.value)}>
              {RULE_PRESETS.map((one) => (
                <option key={one.id} value={one.id}>
                  {one.name}
                </option>
              ))}
            </select>
            <button type="button" className="quiet-button" disabled={held || offered.length === 0} onClick={(event) => offer(preset, event.currentTarget)}>
              Apply preset
            </button>
            {thread !== null ? (
              <button
                type="button"
                className="quiet-button"
                title="Put this host's Default rules, set in App settings, over this thread's"
                disabled={held || !connected}
                onClick={(event) => void applyDefault(event.currentTarget)}
              >
                {reading ? "Reading…" : "Apply default"}
              </button>
            ) : null}
          </div>
          <div className="rules-presets-state">
            {/* There before a press, to be heard when one fills it. */}
            <p className="dialog-note" role="status" data-tone="pending">
              {applied
                ? applied.unsaved
                  ? `Applied ${applied.name} as drafts. Look through the edited blocks, then Save.`
                  : `Applied ${applied.name}: the same as what is saved.`
                : notApplied && !notApplied.bad
                  ? notApplied.words
                  : null}
            </p>
            {notApplied?.bad ? (
              <p className="dialog-refusal" role="alert">
                {notApplied.words}
              </p>
            ) : null}
            {ready && !applied && !notApplied ? (
              <p className="dialog-note">
                {preset.about} {offered.length === 0 ? "These rules match it." : `${changesWords(offered)}.`}
              </p>
            ) : null}
          </div>
        </section>

        <RulesEditor rules={rules} copy={copy} disabled={busy} picked={picked} onPick={setPicked} />

        <footer className="settings-foot">
          <div className="settings-foot-status">
            {over.length > 0 ? <OverLimit over={over} holdsBack="saving" onPick={setPicked} /> : null}
            {refusal ? (
              <div className="rules-refusal">
                <p className="dialog-refusal" role="alert">
                  {refusal}
                </p>
                {thread !== null ? (
                  <button type="button" className="link-button" title="Read the newer rules, and keep your edits over them" disabled={busy} onClick={() => void rules.takeNewer()}>
                    Reload and keep my edits
                  </button>
                ) : null}
              </div>
            ) : null}
            {!connected ? (
              <p className="dialog-note">
                Not connected to the host.{dirty.length > 0 ? " What you typed is kept here until it is back." : " Nothing can be saved until it is back."}
              </p>
            ) : null}
            {notice && notice.did !== "applied" ? (
              <div className="rules-saved" role="status">
                <strong>{notice.did === "saved" ? `Saved ${blocksWords(notice.blocks)}.` : "Read the newer rules."}</strong> {noticeWords(notice, thread)}
              </div>
            ) : ready && over.length === 0 && !refusal ? (
              <p className="dialog-note" data-unsaved={dirty.length > 0 ? "true" : undefined}>
                {dirty.length > 0 ? `${blocksWords(dirty.length)} edited, not saved yet.` : "No unsaved changes."}
              </p>
            ) : null}
          </div>
          <div className="settings-foot-actions">
            <button type="button" className="quiet-button" disabled={busy || dirty.length === 0} onClick={rules.discard}>
              Discard
            </button>
            <button type="button" className="primary-button" title="Save every edited block (Ctrl/⌘ S)" disabled={!canSave} onClick={() => void rules.save()}>
              {busy ? "Saving…" : "Save"}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
