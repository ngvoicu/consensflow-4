import { Fragment, type KeyboardEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { GlobalRulesView } from "../../bindings/GlobalRulesView";
import type { RoleRulesArchive } from "../../bindings/RoleRulesArchive";
import type { RoleRulesConflict } from "../../bindings/RoleRulesConflict";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import {
  type BlockState,
  blockState,
  builtInByKey,
  bytesWords,
  CONFLICT_KEY,
  type ConflictPick,
  normalizeRules,
  noRules,
  recommendedDiff,
  RULE_ENTRIES,
  RULE_GROUPS,
  type RuleKey,
  type RulesByKey,
  rulesByKey,
  rulesResolveCall,
  rulesSetCall,
} from "../globalRules";
import { Icon, ICONS } from "../parts";
import { resolvedWords, RulesArchive, RulesConflictPanel } from "./RulesConflict";

/** What the last save did: how many blocks it changed, and who was told to read their brief again. */
interface Saved {
  blocks: number;
  notified: string[];
}

/** What the last resolve of an Architect / Advisor conflict did, and who was told to read their brief again. */
interface Resolved {
  pick: ConflictPick;
  notified: string[];
}

/** What the last press of "Use recommended rules" did, until drafts or saved rules next change. */
interface AppliedRecommended {
  empty: number;
  replaced: number;
  unsaved: boolean;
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
  /** A save or a resolve is sent and not answered. */
  busy: boolean;
  /** Why the last save was refused. */
  refusal: string | null;
  saved: Saved | null;
  /** The Architect / Advisor block holds the host's legacy Advisor rules, not yet kept under its own name. */
  fromAdvisor: boolean;
  /**
   * The host holds different Architect and Advisor rules: until the person resolves them, the
   * Architect / Advisor block (`CONFLICT_KEY`) is not typed in, staged or saved.
   */
  conflict: RoleRulesConflict | null;
  /** Both original texts, kept read-only since a conflict was resolved. */
  archive: RoleRulesArchive | null;
  /** The replacement text typed for a conflict: kept here like a draft, and sent only by `resolve`. */
  replacement: string;
  setReplacement: (text: string) => void;
  /** The call sent and not answered is a resolve. */
  resolving: boolean;
  /** Why the last resolve was refused. */
  resolveRefusal: string | null;
  resolved: Resolved | null;
  /** Resolves the conflict as picked, for the pair of texts shown. The drafts of other blocks stay as they are. */
  resolve: (pick: ConflictPick) => Promise<void>;
  /** What closing would lose: the blocks edited and not saved, and a replacement typed and not sent. */
  unsaved: number;
  /** Empty blocks that "Use recommended rules" would fill now. */
  recommendedEmpty: RuleKey[];
  /** Non-empty blocks whose text differs from "Use recommended rules" and would be replaced. */
  recommendedReplacing: RuleKey[];
  /** What the last press of "Use recommended rules" staged, until the drafts next change. */
  appliedRecommended: AppliedRecommended | null;
  edit: (key: RuleKey, text: string) => void;
  revert: (key: RuleKey) => void;
  /** Stages the recommended text for every differing block, as drafts like any typed. Asks the host nothing. */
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
  const [fromAdvisor, setFromAdvisor] = useState(false);
  const [conflict, setConflict] = useState<RoleRulesConflict | null>(null);
  const [archive, setArchive] = useState<RoleRulesArchive | null>(null);
  const [replacement, setReplacement] = useState("");
  const [resolving, setResolving] = useState(false);
  const [resolveRefusal, setResolveRefusal] = useState<string | null>(null);
  const [resolved, setResolved] = useState<Resolved | null>(null);
  const [appliedRecommended, setAppliedRecommended] = useState<AppliedRecommended | null>(null);
  const [asked, setAsked] = useState(0);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);

  // The host's rules as it gave them, at a read, a save or a resolve: its own text from there
  // on, with whose the Architect / Advisor block is, a conflict still open and the originals kept.
  const hold = useCallback((settings: GlobalRulesView) => {
    setKept(rulesByKey(settings.rules));
    setMaxBytes(settings.blockMaxBytes);
    setBuiltIn(builtInByKey(settings.builtIn));
    setFromAdvisor(settings.architectOrigin === "advisor");
    setConflict(settings.architectConflict ?? null);
    setArchive(settings.architectArchive ?? null);
    setAppliedRecommended(null);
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
        hold(answer.reply.settings);
        if (answer.reply.settings.architectConflict) {
          // A conflict found at this read stands in for the block: what was typed there is not kept as its draft.
          setDrafts(({ [CONFLICT_KEY]: _dropped, ...rest }) => rest);
        }
        setResolveRefusal(null);
        setPhase("ready");
      } else {
        setProblem(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
        setPhase("failed");
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, supported, asked, hold]);

  const locked = conflict ? CONFLICT_KEY : null;
  const states = useMemo(() => {
    const out = {} as Record<RuleKey, BlockState>;
    for (const { key } of RULE_ENTRIES) {
      out[key] = blockState(kept[key], drafts[key], maxBytes);
    }
    return out;
  }, [kept, drafts, maxBytes]);
  const dirty = useMemo(() => RULE_ENTRIES.filter(({ key }) => states[key].dirty).map(({ key }) => key), [states]);
  const over = useMemo(() => RULE_ENTRIES.filter(({ key }) => states[key].over).map(({ key }) => key), [states]);
  const recommended = useMemo(() => recommendedDiff(kept, drafts, locked), [kept, drafts, locked]);

  const edit = useCallback(
    (key: RuleKey, text: string) => {
      if (key === locked) {
        return;
      }
      setDrafts((was) => ({ ...was, [key]: text }));
      setSaved(null);
      setResolved(null);
      setRefusal(null);
      setAppliedRecommended(null);
    },
    [locked],
  );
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
    setAppliedRecommended(null);
  }, []);
  const recommend = () => {
    const emptyCount = recommended.empty.length;
    const replaceCount = recommended.replacing.length;
    if (phase !== "ready" || busy || emptyCount + replaceCount === 0) {
      return;
    }
    const nextDrafts: Partial<RulesByKey> = { ...drafts };
    let appliedUnsaved = false;
    for (const key of [...recommended.empty, ...recommended.replacing]) {
      const text = recommended.drafts[key];
      if (text === undefined) {
        continue;
      }
      if (text === kept[key]) {
        delete nextDrafts[key];
      } else {
        nextDrafts[key] = text;
        appliedUnsaved = true;
      }
    }
    // Drafts and no more: the host hears of them at Save, as of any typed.
    setDrafts(nextDrafts);
    setAppliedRecommended({ empty: emptyCount, replaced: replaceCount, unsaved: appliedUnsaved });
    setSaved(null);
    setResolved(null);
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
    setResolveRefusal(null);
    setSaved(null);
    setResolved(null);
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
    hold(answer.reply.settings);
    setDrafts({});
    setSaved({ blocks, notified: answer.reply.notified ?? [] });
  };

  const resolve = async (pick: ConflictPick) => {
    const call = conflict && rulesResolveCall(conflict, pick, replacement, maxBytes);
    if (phase !== "ready" || busy || !call) {
      return;
    }
    setBusy(true);
    setResolving(true);
    setRefusal(null);
    setResolveRefusal(null);
    setSaved(null);
    setResolved(null);
    const answer = await ask(bridge, null, call);
    if (!here.current) {
      return;
    }
    setBusy(false);
    setResolving(false);
    if (!answer.ok) {
      setResolveRefusal(answer.why);
      return;
    }
    if (answer.reply.reply !== "globalRules") {
      setResolveRefusal(`the host answered ${answer.reply.reply}`);
      return;
    }
    // Its own act, apart from Save: what is typed in the other blocks stays typed.
    hold(answer.reply.settings);
    setReplacement("");
    setResolved({ pick, notified: answer.reply.notified ?? [] });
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
    fromAdvisor,
    conflict,
    archive,
    replacement,
    setReplacement,
    resolving,
    resolveRefusal,
    resolved,
    resolve,
    unsaved: dirty.length + (conflict !== null && normalizeRules(replacement) !== "" ? 1 : 0),
    recommendedEmpty: recommended.empty,
    recommendedReplacing: recommended.replacing,
    appliedRecommended,
    edit,
    revert,
    recommend,
    save,
    reload: () => setAsked((n) => n + 1),
  };
}

const labelOf = (key: RuleKey) => RULE_ENTRIES.find((entry) => entry.key === key)?.label ?? key;
const count = new Intl.NumberFormat("en-US");
const fieldWord = (n: number) => (n === 1 ? "field" : "fields");

/** What a press of "Use recommended rules" would do now. */
function offerWords(empty: number, replacing: number): string {
  if (empty === 0 && replacing === 0) {
    return "Already using recommended rules.";
  }
  if (replacing === 0) {
    return `Fills ${empty} empty ${fieldWord(empty)}.`;
  }
  if (empty === 0) {
    return `Replaces ${replacing} ${fieldWord(replacing)} with different text.`;
  }
  return `Fills ${empty} empty ${fieldWord(empty)} and replaces ${replacing} ${fieldWord(replacing)} with different text.`;
}

/** What the last press of "Use recommended rules" did. */
function appliedWords(applied: AppliedRecommended): string {
  const { empty, replaced, unsaved } = applied;
  if (!unsaved) {
    const total = empty + replaced;
    return `Restored ${total} ${fieldWord(total)} to the saved recommended rules.`;
  }
  if (replaced === 0) {
    return `Filled ${empty} empty ${empty === 1 ? "field as a draft" : "fields as drafts"}, not saved yet.`;
  }
  if (empty === 0) {
    return `Replaced ${replaced} ${replaced === 1 ? "field as a draft" : "fields as drafts"}, not saved yet.`;
  }
  return `Filled ${empty} empty ${fieldWord(empty)} and replaced ${replaced} ${fieldWord(replaced)} as drafts, not saved yet.`;
}

/** Inline confirmation text when pressing "Use recommended rules" would replace existing text. */
function confirmWords(empty: RuleKey[], replacing: RuleKey[]): string {
  const replacePart =
    replacing.length === 1 && replacing[0] !== undefined
      ? `Replace existing text in ${labelOf(replacing[0])}`
      : `Replace existing text in ${replacing.length} fields`;
  const emptyPart = empty.length === 0 ? "" : ` and fill ${empty.length} empty ${fieldWord(empty.length)}`;
  return `${replacePart}${emptyPart} with recommended rules? Changes stay as drafts until you Save.`;
}

/** Who a save or a resolve told to read their role brief again, each as the board names it. */
function Notified({ seats }: { seats: readonly string[] }) {
  return seats.length > 0 ? (
    <>
      Told to re-read their role brief:{" "}
      <span className="rules-seats">
        {seats.map((seat) => (
          <code key={seat} className="rules-seat">
            {seat}
          </code>
        ))}
      </span>
    </>
  ) : (
    "No running Chief, Lead or Counsel needed a note."
  );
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
 * Settings → Global rules: ten blocks in a grouped list (which hold text, how large each
 * is, which are edited or too large), one editor for the block picked, and one Save for all
 * that changed. Drafts live in the model, so picking another block loses none of them. Above
 * the editor, folded until asked for, ConsensFlow's own instructions for the block picked:
 * read there, and no part of what is typed, counted or saved.
 *
 * Above the blocks, for the whole page, Software Engineering Best Practices: one button that
 * stages the recommended text as drafts in every block that currently differs from it. When all
 * differing blocks are empty it stages at once; when any existing text would be replaced it asks
 * inline first. Nothing is filled unasked, and what it stages is shown in the list and saved, or
 * not, by the one Save. Its heading, its help and its label are read here and are no part of any block.
 *
 * While the host holds different Architect and Advisor rules, the Architect / Advisor block is
 * that conflict (`RulesConflictPanel`): said at the top of the page, marked in the list, and
 * resolved by the person's own choice alone. Neither Save nor "Use recommended rules" touches
 * it, and every other block is edited and saved as ever.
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
  const [confirmRecommend, setConfirmRecommend] = useState(false);
  const rail = useRef<HTMLElement>(null);
  const recommendButton = useRef<HTMLButtonElement>(null);

  // Close any open overwrite confirmation if drafts, saved rules, or loading state change underneath it.
  useEffect(() => {
    setConfirmRecommend(false);
  }, [model.states, model.busy, model.phase]);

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
  const conflict = ready ? model.conflict : null;
  const state = model.states[picked];
  const label = labelOf(picked);
  const max = model.maxBytes;
  const builtIn = model.builtIn[picked];
  const tone = state.over ? "over" : state.bytes > max * 0.9 ? "near" : "ok";
  const canSave = ready && connected && !model.busy && model.dirty.length > 0 && model.over.length === 0;
  const saveSent = model.busy && !model.resolving;
  const hasRecommendedDiff = model.recommendedEmpty.length + model.recommendedReplacing.length > 0;
  const confirmingRecommend = confirmRecommend && ready && !model.busy && model.recommendedReplacing.length > 0;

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
      {conflict ? (
        <div className="rules-conflict-banner" role="alert">
          <span>
            <strong>{labelOf(CONFLICT_KEY)} rules need your choice.</strong> This host holds different rules for Architect and for Advisor, which are
            one role now. New {labelOf(CONFLICT_KEY)} tasks wait until you choose which to keep.
          </span>
          {picked === CONFLICT_KEY ? null : (
            <button type="button" className="quiet-button" onClick={() => setPicked(CONFLICT_KEY)}>
              Review
            </button>
          )}
        </div>
      ) : null}
      <section className="rules-recommend" aria-labelledby="rules-recommend-title">
        <h3 id="rules-recommend-title">Software Engineering Best Practices</h3>
        <p className="dialog-help" id="rules-recommend-help">
          Apply recommended engineering principles and role-specific guidelines as editable drafts. You can edit or remove them at any time.
        </p>
        <div className="rules-recommend-state" id="rules-recommend-state">
          {/* There before a press, to be heard when one fills it. */}
          <p className="dialog-note" role="status" data-tone="pending">
            {model.appliedRecommended === null ? null : appliedWords(model.appliedRecommended)}
          </p>
          {ready && model.appliedRecommended === null ? (
            <p className="dialog-note">{offerWords(model.recommendedEmpty.length, model.recommendedReplacing.length)}</p>
          ) : null}
          {conflict ? <p className="dialog-note">Leaves {labelOf(CONFLICT_KEY)} as it is, until its conflict is resolved.</p> : null}
        </div>
        <button
          ref={recommendButton}
          type="button"
          className="quiet-button"
          aria-describedby="rules-recommend-help rules-recommend-state"
          disabled={!ready || model.busy || !hasRecommendedDiff}
          onClick={() => {
            if (model.recommendedReplacing.length > 0) {
              setConfirmRecommend(true);
            } else {
              model.recommend();
            }
          }}
        >
          Use recommended rules
        </button>
        {confirmingRecommend ? (
          <div
            className="rules-recommend-confirm"
            role="alert"
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setConfirmRecommend(false);
                recommendButton.current?.focus();
              }
            }}
          >
            <span>{confirmWords(model.recommendedEmpty, model.recommendedReplacing)}</span>
            <button
              type="button"
              className="quiet-button"
              autoFocus
              onClick={() => {
                setConfirmRecommend(false);
                recommendButton.current?.focus();
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              className="danger-button"
              onClick={() => {
                setConfirmRecommend(false);
                model.recommend();
              }}
            >
              Replace
            </button>
          </div>
        ) : null}
      </section>
      <div className="rules-body">
        <nav className="rules-rail" aria-label="Rule blocks" ref={rail} onKeyDown={railKey}>
          {RULE_GROUPS.map((group) => (
            <section key={group.title} className="rules-group" aria-label={group.title}>
              <h3 className="rules-group-title">{group.title}</h3>
              <ul>
                {group.entries.map((entry) => {
                  const one = model.states[entry.key];
                  const inConflict = conflict !== null && entry.key === CONFLICT_KEY;
                  const said = !ready
                    ? entry.label
                    : inConflict
                      ? `${entry.label}: Architect and Advisor rules conflict, needs your choice`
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
                        data-conflict={inConflict ? "true" : undefined}
                        aria-current={entry.key === picked ? "true" : undefined}
                        aria-label={said}
                        title={said}
                        disabled={!ready}
                        onClick={() => setPicked(entry.key)}
                      >
                        <span className="rules-entry-dot" aria-hidden="true" />
                        <span className="rules-entry-label">{entry.label}</span>
                        {ready && one.dirty ? <span className="rules-entry-edited">edited</span> : null}
                        {inConflict ? (
                          <span className="rules-entry-conflict">conflict</span>
                        ) : ready ? (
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
        ) : conflict && picked === CONFLICT_KEY ? (
          <RulesConflictPanel model={model} conflict={conflict} connected={connected} />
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
            {picked === CONFLICT_KEY && model.archive ? <RulesArchive archive={model.archive} /> : null}
            {picked === CONFLICT_KEY && model.fromAdvisor ? (
              <p className="rules-origin" role="note">
                <span className="rules-builtin-tag">From Advisor</span>
                These are the rules you wrote for the Advisor. Architect and Advisor are one role now, so every {label} is given them. They are kept
                under {label} once you change this block and save it.
              </p>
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
          {model.resolved ? (
            <div className="rules-saved" role="status">
              <strong>{resolvedWords(model.resolved.pick)}</strong> <Notified seats={model.resolved.notified} />
            </div>
          ) : null}
          {model.saved && model.dirty.length === 0 ? (
            <div className="rules-saved" role="status">
              <strong>
                Saved {model.saved.blocks} {model.saved.blocks === 1 ? "block" : "blocks"}.
              </strong>{" "}
              <Notified seats={model.saved.notified} />
            </div>
          ) : ready && model.over.length === 0 && !model.refusal && !(model.resolved && model.dirty.length === 0) ? (
            <p className="dialog-note" data-unsaved={model.unsaved > 0 ? "true" : undefined}>
              {model.dirty.length > 0
                ? `${model.dirty.length} ${model.dirty.length === 1 ? "block" : "blocks"} edited, not saved yet.`
                : model.unsaved > 0
                  ? // Typed for the conflict, which Save does not send: said here, where a close would lose it.
                    `A replacement for ${labelOf(CONFLICT_KEY)} is written and not sent yet.`
                  : "No unsaved changes."}
            </p>
          ) : null}
        </div>
        <div className="settings-foot-actions">
          <button type="button" className="primary-button" title="Save every edited block (Ctrl/⌘ S)" disabled={!canSave} onClick={() => void model.save()}>
            {saveSent ? "Saving…" : "Save"}
          </button>
        </div>
      </footer>
    </div>
  );
}
