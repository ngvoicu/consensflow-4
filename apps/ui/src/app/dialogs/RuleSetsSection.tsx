import { useEffect, useRef, useState } from "react";
import type { GlobalRules } from "../../bindings/GlobalRules";
import type { RuleSetView } from "../../bindings/RuleSetView";
import type { Bridge } from "../../host/bridge";
import { blocksWords, NO_RULES, type RuleKey } from "../globalRules";
import { NAME_MOST } from "../projectForms";
import { useRuleSetLibrary } from "../useRules";
import type { SaveState } from "./CapabilitiesSection";
import { FieldDialog } from "./FieldDialog";
import { type RulesCopy, RulesEditor } from "./RulesEditor";
import { aboutSet, RulesFoot, RuleSetOptions, saveKey, useSaveTold } from "./rulesParts";
import { LeaveStrip, useLeaving } from "./settingsParts";

const copyFor = (set: RuleSetView | null): RulesCopy => ({
  what: "the rule sets",
  where: "in a thread that has these rules",
  reach: set?.builtIn
    ? "Comes with ConsensFlow and stays as it is."
    : "New projects and threads can begin with a copy, and Thread settings → Rules puts one on a thread. A copy already made never changes with the set.",
  // In the head of App settings, over every section of it.
  secretsSaid: true,
});

const savedWords = () => "Threads that have a copy keep it as it was.";

/** "House copy", or "House copy 2" where that is taken, short enough to be a name. */
function copyName(name: string, sets: readonly RuleSetView[]): string {
  const taken = new Set(sets.map((one) => one.name.toLowerCase()));
  for (let n = 1; ; n += 1) {
    const end = n === 1 ? " copy" : ` copy ${n}`;
    const wanted = `${name.slice(0, NAME_MOST - end.length).trimEnd()}${end}`;
    if (!taken.has(wanted.toLowerCase())) {
      return wanted;
    }
  }
}

/** The one-field dialog that is open: what it is called, what it starts with, and what comes of the name. */
interface Naming {
  title: string;
  help: string;
  start: string;
  save: string;
  onSave: (name: string) => Promise<string | null>;
}

/**
 * The rule sets of this host (App settings): one shown at a time, with its eleven blocks. Those that
 * come with ConsensFlow are read, and duplicated into sets of the person's own, which are named,
 * edited and deleted here. Whatever would leave edits not saved asks about them first.
 */
export function RuleSetsSection({
  bridge,
  connected,
  onDirtyCount,
  onSaveState,
}: {
  bridge: Bridge;
  connected: boolean;
  onDirtyCount: (count: number) => void;
  onSaveState: (state: SaveState) => void;
}) {
  const library = useRuleSetLibrary(bridge, connected);
  const { sets, set, gone, busy, dirty } = library;
  const [block, setBlock] = useState<RuleKey>("all");
  useSaveTold(library, onDirtyCount, onSaveState);
  const own = set !== null && !set.builtIn;
  const noneOwn = sets.every((one) => one.builtIn);
  /** The host is asked for one thing at a time, and for nothing while it is not reached. */
  const held = set === null || busy || !connected;

  const [naming, setNaming] = useState<Naming | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const deleting = deletingId !== null && deletingId === set?.id && own && !gone;

  /** What the person went for, done once the edits it would lose are discarded. */
  const next = useRef<() => void>(() => undefined);
  const leave = useLeaving({
    unsaved: dirty.length,
    saves: { set: busy ? "saving" : "idle" },
    onRefused: () => undefined,
    onClose: () => {
      library.discard();
      next.current();
    },
  });
  const goTo = (go: () => void) => {
    setDeletingId(null);
    next.current = go;
    if (leave.mayClose()) {
      go();
    }
  };

  // Back to what was pressed once a question is answered, or to the sets where that is gone.
  const picker = useRef<HTMLSelectElement>(null);
  const asker = useRef<HTMLButtonElement | null>(null);
  const ask = (from: HTMLButtonElement, what: Naming | "delete") => {
    asker.current = from;
    if (what === "delete") {
      setDeletingId(set?.id ?? null);
    } else {
      setNaming(what);
    }
  };
  useEffect(() => {
    if (deletingId !== null && (deletingId !== set?.id || !own || gone)) {
      setDeletingId(null);
    }
  }, [deletingId, set?.id, own, gone]);
  const make = (from: HTMLButtonElement, title: string, help: string, start: string, rules: GlobalRules) =>
    goTo(() => ask(from, { title, help, start, save: "Create", onSave: (name) => library.create(name, rules) }));
  const asking = naming !== null || deleting;
  useEffect(() => {
    if (!asking && !busy && asker.current) {
      (asker.current.isConnected ? asker.current : picker.current)?.focus();
      asker.current = null;
    }
  }, [asking, busy]);

  return (
    <div className="settings-panel" onKeyDown={saveKey(library, naming !== null)}>
      <section className="rules-bar" aria-label="Rule sets">
        <div className="rules-bar-set">
          <select ref={picker} aria-label="Rule set" value={set?.id ?? ""} disabled={set === null || busy} onChange={({ target: { value } }) => goTo(() => library.pick(value))}>
            <RuleSetOptions sets={sets} />
            {gone && set ? <option value={set.id}>{set.name} (deleted)</option> : null}
          </select>
          {set?.builtIn ? <span className="rules-builtin-tag">Read-only</span> : null}
        </div>
        {/* The two that are always there stand last, so that they keep their place. */}
        <div className="rules-bar-offer">
          {own ? (
            <>
              <button
                type="button"
                className="danger-button"
                disabled={held || gone}
                onClick={(event) => {
                  leave.stay();
                  ask(event.currentTarget, "delete");
                }}
              >
                Delete
              </button>
              <button
                type="button"
                className="quiet-button"
                disabled={held || gone}
                onClick={(event) =>
                  ask(event.currentTarget, { title: "Rename rule set", help: "Its rules stay as they are, and so do the threads that have a copy.", start: set.name, save: "Rename", onSave: library.rename })
                }
              >
                Rename
              </button>
            </>
          ) : null}
          <button
            type="button"
            className="quiet-button"
            disabled={held || gone}
            onClick={(event) => set && make(event.currentTarget, "Duplicate rule set", `A set of your own with the rules of ${set.name}, to change as you like.`, copyName(set.name, sets), set.rules)}
          >
            Duplicate
          </button>
          <button type="button" className="quiet-button" disabled={held} onClick={(event) => make(event.currentTarget, "New rule set", "A set of your own with every block empty, to write from scratch.", "", NO_RULES.rules)}>
            New
          </button>
        </div>
        {set ? (
          <p className="dialog-note rules-bar-state">
            {aboutSet(set)}
            {noneOwn ? " You have none of your own yet: Duplicate this one, or begin with New." : ""}
          </p>
        ) : null}
      </section>

      <LeaveStrip leave={leave} waits={`Saving ${set?.name}…`} asks={`${set?.name} has ${blocksWords(dirty.length)} edited and not saved.`} discard="Discard edits" />
      {deleting && set ? (
        <div className="settings-leave" role="alert">
          <span>
            Delete {set.name}
            {dirty.length > 0 ? `, with ${blocksWords(dirty.length)} edited and not saved` : ""}? This cannot be undone. Threads that have a copy keep it.
          </span>
          <button type="button" className="quiet-button" autoFocus onClick={() => setDeletingId(null)}>
            Cancel
          </button>
          <button
            type="button"
            className="danger-button"
            disabled={held}
            onClick={() => {
              setDeletingId(null);
              void library.remove();
            }}
          >
            Delete rule set
          </button>
        </div>
      ) : null}

      <RulesEditor rules={library} copy={copyFor(set)} disabled={busy} readOnly={!own} picked={block} onPick={setBlock} />
      <RulesFoot
        rules={library}
        connected={connected}
        readOnly={set?.builtIn ? "Read-only. Duplicate it to make a set of your own." : null}
        savedWords={savedWords}
        onPick={setBlock}
      />

      {naming ? (
        <FieldDialog {...naming} label="Name" most={NAME_MOST} required onSave={(name) => naming.onSave(name.trim())} onClose={() => setNaming(null)} />
      ) : null}
    </div>
  );
}
