// Rules as the window reads and saves them: a thread's own, or the Default rules (no thread named).

import { useCallback, useEffect, useMemo, useState } from "react";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import {
  BLOCK_MAX_BYTES,
  blocksWords,
  builtInByKey,
  defaultRulesSetCall,
  keptRules,
  noRules,
  presetDiff,
  RULE_PRESETS,
  type RuleChange,
  type RuleKey,
  type RulePresetId,
  type RulesByKey,
  type RuleSet,
  type RulesStates,
  rulesByKey,
  rulesFrom,
  rulesStates,
  rulesWords,
  stagedDrafts,
  threadRulesSetCall,
} from "./globalRules";
import { useReadOnReconnect } from "./hooks";

/** Rules as the host has them. `notified`: whom a save reaches while they run, as `<thread>/@<member>`. */
type RulesTold = { ok: true; settings: GlobalRulesView; notified: string[] };
type RulesAnswer = RulesTold | { ok: false; why: string };

async function askRules(bridge: Bridge, thread: string | null, call: BoardCall): Promise<RulesAnswer> {
  const answer = await ask(bridge, thread, call);
  if (!answer.ok) {
    return answer;
  }
  const { reply } = answer;
  return reply.reply === "globalRules" ? { ok: true, settings: reply.settings, notified: reply.notified ?? [] } : { ok: false, why: `the host answered ${reply.reply}` };
}

/** Reads a thread's rules, or the Default rules where `thread` is null. */
export const readRules = (bridge: Bridge, thread: string | null): Promise<RulesAnswer> =>
  askRules(bridge, thread, { call: thread === null ? "globalRulesGet" : "threadRulesGet" });

/** How a read of rules stands. */
export interface RulesRead {
  phase: "loading" | "ready" | "failed";
  /** Why they could not be read. */
  problem: string | null;
  reload: () => void;
}

/** What the rules editor edits: every block as it stands, and what may be done to one. */
export interface EditableRules extends RulesStates {
  read: RulesRead;
  /** The most one block may hold, as the host says. */
  maxBytes: number;
  /** ConsensFlow's own instructions for each block, where the host tells them: read there, and never counted or saved. */
  builtIn: Partial<RulesByKey>;
  edit: (key: RuleKey, text: string) => void;
  revert: (key: RuleKey) => void;
}

/** Reads rules once they are `wanted`, and keeps them. A read that failed is made again once the host is back. */
function useRulesRead(bridge: Bridge, thread: string | null, connected: boolean, wanted = true) {
  const [held, setHeld] = useState<{ bridge: Bridge; thread: string | null; answer: RulesAnswer } | null>(null);
  const [asked, setAsked] = useState(0);
  // What was read of another thread, or from another host, is not shown as this one's.
  const answer = held && held.bridge === bridge && held.thread === thread ? held.answer : null;
  const settings = answer?.ok ? answer.settings : null;
  const loaded = settings !== null;
  useEffect(() => {
    if (!wanted || loaded) {
      return;
    }
    let alive = true;
    setHeld(null);
    void readRules(bridge, thread).then((got) => {
      if (alive) {
        setHeld({ bridge, thread, answer: got });
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, thread, wanted, loaded, asked]);
  const reload = useCallback(() => setAsked((n) => n + 1), []);
  useReadOnReconnect(connected, loaded || !wanted, reload);

  const hold = useCallback((told: RulesTold) => setHeld({ bridge, thread, answer: told }), [bridge, thread]);
  const read: RulesRead = {
    phase: loaded ? "ready" : answer ? "failed" : "loading",
    problem: answer && !answer.ok ? answer.why : null,
    reload,
  };
  const maxBytes = settings?.blockMaxBytes ?? BLOCK_MAX_BYTES;
  const builtIn = useMemo(() => builtInByKey(settings?.builtIn), [settings]);
  return { read, settings, hold, maxBytes, builtIn };
}

/** What was last done with the rules shown, until they next change. */
export type RulesNotice =
  /** `notified`: the running members given the changed rules with their next turn. */
  | { did: "saved"; blocks: number; notified: string[] }
  /** A rule set was put in the drafts; with nothing left to save, it is what was saved already. */
  | { did: "applied"; name: string; unsaved: boolean }
  /** The newer rules were read, with these drafts kept over them; `both` were changed there too. */
  | { did: "reloaded"; kept: number; both: RuleKey[] };

/** Rules kept on the host, with what the person has typed over them and the one save of it. */
export interface SavedRules extends EditableRules {
  /** A save or a reload is sent and not answered. */
  busy: boolean;
  /** Why the last save, or reload, was refused. */
  refusal: string | null;
  notice: RulesNotice | null;
  /** What putting `set` over the rules would change now. */
  changesBy: (set: RuleSet) => RuleChange[];
  /** Puts `set` in the drafts. Asks the host nothing. */
  stage: (set: RuleSet) => void;
  discard: () => void;
  save: () => Promise<void>;
  /** Reads the rules again under the drafts: after a save was refused, as another window saved first. */
  takeNewer: () => Promise<void>;
}

/**
 * The rules of one thread, or the Default rules where `thread` is null. A thread's are saved whole,
 * over the very rules they were read as; the Default rules by the blocks that changed.
 */
export function useSavedRules(bridge: Bridge, thread: string | null, connected: boolean): SavedRules {
  const { read, settings, hold, maxBytes, builtIn } = useRulesRead(bridge, thread, connected);
  const saved = useMemo(() => (settings ? rulesByKey(settings.rules) : noRules()), [settings]);
  const [drafts, setDrafts] = useState<Partial<RulesByKey>>({});
  const now = useMemo(() => rulesStates(saved, drafts, maxBytes), [saved, drafts, maxBytes]);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [notice, setNotice] = useState<RulesNotice | null>(null);

  const redraft = (next: Partial<RulesByKey>, said: RulesNotice | null = null) => {
    setDrafts(next);
    setNotice(said);
    setRefusal(null);
  };
  const changesBy = (set: RuleSet) => presetDiff(saved, drafts, set);

  const save = async () => {
    const blocks = now.dirty.length;
    if (!settings || busy || blocks === 0 || now.over.length > 0) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setNotice(null);
    const answer = await askRules(bridge, thread, thread === null ? defaultRulesSetCall(now) : threadRulesSetCall(now, settings.revision));
    setBusy(false);
    if (!answer.ok) {
      setRefusal(`Not saved: ${answer.why}`);
      return;
    }
    // The host's own text from here on: what it trimmed or took out is not an edit.
    hold(answer);
    redraft({}, { did: "saved", blocks, notified: answer.notified });
  };

  const takeNewer = async () => {
    setBusy(true);
    const answer = await readRules(bridge, thread);
    setBusy(false);
    if (!answer.ok) {
      setRefusal(`Not reloaded: ${answer.why}`);
      return;
    }
    const newer = rulesByKey(answer.settings.rules);
    // Only what the person changed stays over the newer rules: a block typed in and put back is no edit.
    const kept: Partial<RulesByKey> = Object.fromEntries(now.dirty.filter((key) => now.states[key].kept !== newer[key]).map((key) => [key, now.states[key].text]));
    const keys = Object.keys(kept) as RuleKey[];
    hold(answer);
    redraft(kept, { did: "reloaded", kept: keys.length, both: keys.filter((key) => newer[key] !== saved[key]) });
  };

  return {
    ...now,
    read,
    maxBytes,
    builtIn,
    busy,
    refusal,
    notice,
    edit: (key, text) => redraft({ ...drafts, [key]: text }),
    revert: (key) => {
      const { [key]: _, ...rest } = drafts;
      redraft(rest);
    },
    changesBy,
    stage: (set) => {
      const next = stagedDrafts(saved, drafts, changesBy(set));
      redraft(next, { did: "applied", name: set.name, unsaved: rulesStates(saved, next, maxBytes).dirty.length > 0 });
    },
    discard: () => redraft({}),
    save,
    takeNewer,
  };
}

/** The rules a new thread may begin with. "same": those of the thread it is started from. */
export type RulesPick = "same" | "default" | RulePresetId | "none";

/** The thread a new one is started from, whose rules it may take. */
export interface RulesSource {
  slug: string;
  label: string;
}

/** The rules picked for a thread about to be started, and edited for it alone. */
export interface RulesChoice extends EditableRules {
  options: ReadonlyArray<{ pick: RulesPick; label: string }>;
  picked: RulesPick;
  pick: (pick: RulesPick) => void;
  /** Whether they are shown to be read and edited. */
  open: boolean;
  setOpen: (open: boolean) => void;
  /** One line on what is picked. */
  about: string;
  /** Whose rules the editor reads, as its errors name them. */
  what: string;
  /** Whether a start may send them: they are read, where they must be, and every block fits. */
  ready: boolean;
  /** What a start sends: nothing for the Default rules as they are, which the host itself gives a new thread. */
  send: { rules?: GlobalRules };
}

/**
 * The rules a new project's Main (`source` null) or a new thread begins with. The source's own are
 * read at once; the Default rules only when they are to be seen, as a start leaves them to the host.
 * A preset, or none, is the window's own text: of the host's it takes only the limit and the built-in
 * instructions, and is there to be edited without them.
 * What is edited is kept with each pick, so looking at another loses none of it.
 */
export function useRulesChoice(bridge: Bridge, source: RulesSource | null, connected: boolean): RulesChoice {
  const [picked, pick] = useState<RulesPick>(source ? "same" : "default");
  const [open, setOpen] = useState(false);
  const [edited, setEdited] = useState<Record<string, Partial<RulesByKey>>>({});
  const same = picked === "same" ? source : null;
  const defaults = useRulesRead(bridge, null, connected, open && !same);
  const sources = useRulesRead(bridge, source?.slug ?? null, connected, same !== null);
  const { read, settings, maxBytes, builtIn } = same ? sources : defaults;

  const preset = RULE_PRESETS.find((one) => one.id === picked);
  const local = preset !== undefined || picked === "none";
  const base = useMemo(() => {
    if (preset) {
      return { ...noRules(), ...preset.rules };
    }
    return picked === "none" || !settings ? noRules() : rulesByKey(settings.rules);
  }, [preset, picked, settings]);
  const slot = same ? `same:${same.slug}` : picked;
  const drafts = edited[slot] ?? {};
  const now = useMemo(() => rulesStates(base, edited[slot] ?? {}, maxBytes), [base, edited, slot, maxBytes]);

  let about: string;
  if (same) {
    about = `Copies the rules of ${same.label}${settings ? `: ${rulesWords(base)}` : ""}.`;
  } else if (preset) {
    about = preset.about;
  } else {
    about = picked === "none" ? "No standing rules: the team works by its built-in role briefs alone." : "What new threads on this host begin with, as set in App settings → Default rules.";
  }
  const asPicked = now.dirty.length === 0;
  let send: RulesChoice["send"];
  if (asPicked && picked === "default") {
    send = {};
  } else {
    send = { rules: asPicked && same && settings ? settings.rules : rulesFrom(keptRules(now.states)) };
  }

  return {
    ...now,
    read: local ? { ...read, phase: "ready" } : read,
    maxBytes,
    builtIn,
    edit: (key, text) => setEdited({ ...edited, [slot]: { ...drafts, [key]: text } }),
    revert: (key) => {
      const { [key]: _, ...rest } = drafts;
      setEdited({ ...edited, [slot]: rest });
    },
    options: [
      ...(source ? [{ pick: "same" as const, label: `Same as ${source.label}` }] : []),
      { pick: "default", label: "Default rules" },
      ...RULE_PRESETS.map(({ id, name }) => ({ pick: id, label: name })),
      { pick: "none", label: "No rules" },
    ],
    picked,
    pick,
    open,
    setOpen,
    about: asPicked ? about : `${about} ${blocksWords(now.dirty.length)} edited for this thread.`,
    what: same ? `the rules of ${same.label}` : "the Default rules",
    ready: now.over.length === 0 && (!same || settings !== null),
    send,
  };
}
