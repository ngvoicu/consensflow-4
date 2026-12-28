// Rules as the window reads and saves them: a thread's own, and the rule sets of a host, which a
// thread is given a copy of.

import { useCallback, useEffect, useMemo, useState } from "react";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { RuleSetView } from "../bindings/RuleSetView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import {
  BLOCK_MAX_BYTES,
  blocksWords,
  builtInByKey,
  keptRules,
  NO_RULES,
  noRules,
  type RuleChange,
  type RuleKey,
  type RulesByKey,
  ruleSetDiff,
  type RulesStates,
  rulesByKey,
  rulesFrom,
  rulesStates,
  rulesWords,
  stagedDrafts,
  threadRulesSetCall,
} from "./globalRules";
import { useReadOnReconnect } from "./hooks";

type Answer<T> = { ok: true; told: T } | { ok: false; why: string };

/** A thread's rules as the host has them. `notified`: whom a save reaches while they run, as `<thread>/@<member>`. */
interface ThreadRulesTold {
  settings: GlobalRulesView;
  notified: string[];
}

async function askThreadRules(bridge: Bridge, thread: string, call: BoardCall): Promise<Answer<ThreadRulesTold>> {
  const answer = await ask(bridge, thread, call);
  if (!answer.ok) {
    return answer;
  }
  const { reply } = answer;
  return reply.reply === "threadRules"
    ? { ok: true, told: { settings: reply.settings, notified: reply.notified ?? [] } }
    : { ok: false, why: `the host answered ${reply.reply}` };
}

/** Every rule set of a host, those ConsensFlow offers first. */
interface RuleSetsTold {
  sets: readonly RuleSetView[];
  /** The one this answers a save of. */
  saved?: RuleSetView;
  maxBytes: number;
  builtIn: Partial<RulesByKey>;
}

async function askRuleSets(bridge: Bridge, call: BoardCall): Promise<Answer<RuleSetsTold>> {
  const answer = await ask(bridge, null, call);
  if (!answer.ok) {
    return answer;
  }
  const { reply } = answer;
  if (reply.reply !== "ruleSets" && reply.reply !== "ruleSetSaved" && reply.reply !== "ruleSetDeleted") {
    return { ok: false, why: `the host answered ${reply.reply}` };
  }
  return {
    ok: true,
    told: {
      sets: reply.sets,
      ...(reply.reply === "ruleSetSaved" ? { saved: reply.set } : {}),
      maxBytes: reply.block_max_bytes,
      builtIn: builtInByKey(reply.built_in),
    },
  };
}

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

/**
 * Asks the host once it is `wanted`, and keeps what it told. A read that failed is made again once the
 * host is back. What another `asked` was answered is not shown as this one's, however late it comes.
 */
function useHostRead<T>(asked: () => Promise<Answer<T>>, connected: boolean, wanted = true) {
  const [held, setHeld] = useState<{ asked: typeof asked; answer: Answer<T> } | null>(null);
  const [again, setAgain] = useState(0);
  const answer = held?.asked === asked ? held.answer : null;
  const told = answer?.ok ? answer.told : null;
  const loaded = told !== null;
  useEffect(() => {
    if (!wanted || loaded) {
      return;
    }
    let alive = true;
    setHeld(null);
    void asked().then((got) => {
      if (alive) {
        setHeld({ asked, answer: got });
      }
    });
    return () => {
      alive = false;
    };
  }, [asked, wanted, loaded, again]);
  const reload = useCallback(() => setAgain((n) => n + 1), []);
  useReadOnReconnect(connected, loaded || !wanted, reload);

  const hold = useCallback((next: T) => setHeld({ asked, answer: { ok: true, told: next } }), [asked]);
  const read: RulesRead = {
    phase: loaded ? "ready" : answer ? "failed" : "loading",
    problem: answer && !answer.ok ? answer.why : null,
    reload,
  };
  return { read, told, hold };
}

/** A thread's rules, read once there is a thread to read them of. */
function useThreadRulesRead(bridge: Bridge, thread: string | null, connected: boolean) {
  const asked = useCallback(() => askThreadRules(bridge, thread ?? "", { call: "threadRulesGet" }), [bridge, thread]);
  return useHostRead(asked, connected, thread !== null);
}

/** The rule sets of the host, to pick one of. */
export function useRuleSets(bridge: Bridge, connected: boolean, wanted = true) {
  const asked = useCallback(() => askRuleSets(bridge, { call: "ruleSetsList" }), [bridge]);
  return useHostRead(asked, connected, wanted);
}

/** What was last done with the rules shown, until they next change. */
export type RulesNotice =
  /** `notified`: the running members given the changed rules with their next turn. */
  | { did: "saved"; blocks: number; notified: string[] }
  /** A rule set was put in the drafts; with nothing left to save, it is what was saved already. */
  | { did: "applied"; name: string; unsaved: boolean }
  /** The newer rules were read, with these drafts kept over them; `both` were changed there too. */
  | { did: "reloaded"; kept: number; both: RuleKey[] }
  /** The rule set of that name was made, given that name, or is no more. */
  | { did: "made" | "renamed" | "deleted"; name: string };

/** Rules kept on the host, with what the person has typed over them and the one save of it. */
export interface SavedRules extends EditableRules {
  /** Something is sent and not answered: nothing else may be, nor typed. */
  busy: boolean;
  /** Why what was last sent was refused. */
  refusal: string | null;
  notice: RulesNotice | null;
  canSave: boolean;
  discard: () => void;
  save: () => Promise<void>;
  /** Reads the rules again under the drafts: after a save was refused, as another window saved first. */
  takeNewer: () => Promise<void>;
}

/** What is typed over `saved` and not sent, and how what is sent stands. */
function useDrafts(saved: RulesByKey, maxBytes: number) {
  const [drafts, setDrafts] = useState<Partial<RulesByKey>>({});
  const now = useMemo(() => rulesStates(saved, drafts, maxBytes), [saved, drafts, maxBytes]);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [notice, setNotice] = useState<RulesNotice | null>(null);

  /** Says what was done, in place of what was said before. */
  const say = (said: RulesNotice | null) => {
    setNotice(said);
    setRefusal(null);
  };
  const redraft = (next: Partial<RulesByKey>, said: RulesNotice | null = null) => {
    setDrafts(next);
    say(said);
  };
  return {
    drafts,
    now,
    busy,
    refusal,
    notice,
    say,
    refuse: setRefusal,
    redraft,
    /** Sends something, with nothing else let through until it is answered. */
    send: async <T>(answer: Promise<Answer<T>>): Promise<Answer<T>> => {
      setBusy(true);
      say(null);
      const got = await answer;
      setBusy(false);
      return got;
    },
    /** Keeps over `newer` only what the person changed: a block typed in and put back is no edit. */
    rebase: (newer: RulesByKey) => {
      const kept: Partial<RulesByKey> = Object.fromEntries(now.dirty.filter((key) => now.states[key].kept !== newer[key]).map((key) => [key, now.states[key].text]));
      const keys = Object.keys(kept) as RuleKey[];
      redraft(kept, { did: "reloaded", kept: keys.length, both: keys.filter((key) => newer[key] !== saved[key]) });
    },
    edit: (key: RuleKey, text: string) => redraft({ ...drafts, [key]: text }),
    revert: (key: RuleKey) => {
      const { [key]: _, ...rest } = drafts;
      redraft(rest);
    },
  };
}

/** A thread's own rules, which a rule set may be put over. */
export interface ThreadRules extends SavedRules {
  /** What putting `set` over the rules would change now. */
  changesBy: (set: RuleSetView) => RuleChange[];
  /** Puts a copy of `set` in the drafts. Asks the host nothing. */
  stage: (set: RuleSetView) => void;
}

/** The rules of one thread, saved whole over the very rules they were read as. */
export function useThreadRules(bridge: Bridge, thread: string, connected: boolean): ThreadRules {
  const { read, told, hold } = useThreadRulesRead(bridge, thread, connected);
  const settings = told?.settings ?? null;
  const saved = useMemo(() => (settings ? rulesByKey(settings.rules) : noRules()), [settings]);
  const builtIn = useMemo(() => builtInByKey(settings?.builtIn), [settings]);
  const maxBytes = settings?.blockMaxBytes ?? BLOCK_MAX_BYTES;
  const { drafts, now, busy, refusal, notice, refuse, redraft, send, rebase, edit, revert } = useDrafts(saved, maxBytes);
  const canSave = settings !== null && connected && !busy && now.dirty.length > 0 && now.over.length === 0;
  const changesBy = (set: RuleSetView) => ruleSetDiff(saved, drafts, set);

  return {
    ...now,
    read,
    maxBytes,
    builtIn,
    busy,
    refusal,
    notice,
    canSave,
    edit,
    revert,
    changesBy,
    stage: (set) => {
      const next = stagedDrafts(saved, drafts, changesBy(set));
      redraft(next, { did: "applied", name: set.name, unsaved: rulesStates(saved, next, maxBytes).dirty.length > 0 });
    },
    discard: () => redraft({}),
    save: async () => {
      if (!canSave) {
        return;
      }
      const answer = await send(askThreadRules(bridge, thread, threadRulesSetCall(now, settings.revision)));
      if (!answer.ok) {
        refuse(`Not saved: ${answer.why}`);
        return;
      }
      // The host's own text from here on: what it trimmed or took out is not an edit.
      hold(answer.told);
      redraft({}, { did: "saved", blocks: now.dirty.length, notified: answer.told.notified });
    },
    takeNewer: async () => {
      const answer = await send(askThreadRules(bridge, thread, { call: "threadRulesGet" }));
      if (!answer.ok) {
        refuse(`Not reloaded: ${answer.why}`);
        return;
      }
      hold(answer.told);
      rebase(rulesByKey(answer.told.settings.rules));
    },
  };
}

/** The rule sets of a host, and the one of them shown: read, and where it is the person's own, edited. */
export interface RuleSetLibrary extends SavedRules {
  sets: readonly RuleSetView[];
  /** The set shown; none until they are read. */
  set: RuleSetView | null;
  /** It was deleted meanwhile, with edits here not saved: they stay, and a save makes it again. */
  gone: boolean;
  /** Shows another set. What is typed over this one and not saved goes. */
  pick: (id: string) => void;
  /** Makes a set of the person's own and shows it. Answers why not, or nothing once it is there. */
  create: (name: string, rules: GlobalRules) => Promise<string | null>;
  /** Renames the set shown, with what is typed over it left as it is. Answers as `create`. */
  rename: (name: string) => Promise<string | null>;
  /** Deletes the set shown, with what is typed over it. */
  remove: () => Promise<void>;
}

/** Each set of the person's own is saved whole, over the very name and rules it was read as. */
export function useRuleSetLibrary(bridge: Bridge, connected: boolean): RuleSetLibrary {
  const { read, told, hold } = useRuleSets(bridge, connected);
  const sets = told?.sets ?? [];
  // Kept as it was read: what is typed is typed over that, whatever the list says since.
  const [opened, setOpened] = useState<RuleSetView | null>(null);
  const set = told ? (opened ?? told.sets[0] ?? null) : null;
  const gone = set !== null && !sets.some((one) => one.id === set.id);
  const saved = useMemo(() => (set ? rulesByKey(set.rules) : noRules()), [set]);
  const maxBytes = told?.maxBytes ?? BLOCK_MAX_BYTES;
  const { now, busy, refusal, notice, say, refuse, redraft, send, rebase, edit, revert } = useDrafts(saved, maxBytes);
  const canSave = set !== null && !set.builtIn && connected && !busy && now.dirty.length > 0 && now.over.length === 0;

  /** Saves a set, or makes one where `over` is null, and shows it as the host now has it. */
  const put = async (over: RuleSetView | null, name: string, rules: GlobalRules): Promise<string | null> => {
    const answer = await send(askRuleSets(bridge, { call: "ruleSetSave", id: over?.id ?? null, expected_revision: over?.revision ?? null, name, rules }));
    if (!answer.ok) {
      return answer.why;
    }
    hold(answer.told);
    setOpened(answer.told.saved ?? null);
    return null;
  };

  return {
    ...now,
    sets,
    set,
    gone,
    read,
    maxBytes,
    builtIn: told?.builtIn ?? {},
    busy,
    refusal,
    notice,
    canSave,
    edit,
    revert,
    pick: (id) => {
      setOpened(sets.find((one) => one.id === id) ?? null);
      redraft({});
    },
    discard: () => {
      if (gone) {
        setOpened(null);
      }
      redraft({});
    },
    save: async () => {
      if (!canSave) {
        return;
      }
      const why = await put(gone ? null : set, set.name, rulesFrom(keptRules(now.states)));
      if (why === null) {
        redraft({}, { did: "saved", blocks: now.dirty.length, notified: [] });
      } else {
        refuse(`Not saved: ${why}`);
      }
    },
    create: async (name, rules) => {
      const why = await put(null, name, rules);
      if (why === null) {
        redraft({}, { did: "made", name });
      }
      return why;
    },
    rename: async (name) => {
      if (!set || name === set.name) {
        return null;
      }
      const why = await put(set, name, set.rules);
      if (why === null) {
        say({ did: "renamed", name });
      } else {
        // Said here too: where the set was changed meanwhile, it is to be read again.
        refuse(`Not renamed: ${why}`);
      }
      return why;
    },
    remove: async () => {
      if (!set) {
        return;
      }
      const answer = await send(askRuleSets(bridge, { call: "ruleSetDelete", id: set.id, expected_revision: set.revision ?? "" }));
      if (!answer.ok) {
        refuse(`Not deleted: ${answer.why}`);
        return;
      }
      hold(answer.told);
      setOpened(null);
      redraft({}, { did: "deleted", name: set.name });
    },
    takeNewer: async () => {
      const answer = await send(askRuleSets(bridge, { call: "ruleSetsList" }));
      if (!answer.ok) {
        refuse(`Not reloaded: ${answer.why}`);
        return;
      }
      hold(answer.told);
      const newer = answer.told.sets.find((one) => one.id === set?.id);
      if (newer) {
        setOpened(newer);
        rebase(rulesByKey(newer.rules));
      } else if (set && now.dirty.length > 0) {
        refuse(`${set.name} was deleted since you opened it. Save makes it again, with your edits.`);
      } else {
        setOpened(null);
        redraft({}, set && { did: "deleted", name: set.name });
      }
    },
  };
}

/** Picked for the rules of the thread a new one is started from. No rule set has this id. */
export const SAME = "same";
/** The rule set a new project begins with, unless another is picked. */
const FIRST_PICK = "software";

/** The thread a new one is started from, whose rules it may take. */
export interface RulesSource {
  slug: string;
  label: string;
}

/** The rules picked for a thread about to be started, and edited for it alone. */
export interface RulesChoice extends EditableRules {
  source: RulesSource | null;
  sets: readonly RuleSetView[];
  /** How the read of the rule sets stands, whichever is picked. */
  setsRead: RulesRead;
  /** `SAME`, or the id of a rule set or of `NO_RULES`; null until there is a rule set to pick. */
  picked: string | null;
  pick: (id: string) => void;
  /** Whether they are shown to be read and edited. */
  open: boolean;
  setOpen: (open: boolean) => void;
  /** One line on what is picked. */
  about: string;
  /** Whose rules the editor reads, as its errors name them. */
  what: string;
  /** Whether a start may send them: something is picked, what is edited was read, and every block fits. */
  ready: boolean;
  /** What a start sends: nothing for its source's rules as they are, which the host itself then copies. */
  send: { rules?: GlobalRules };
}

/**
 * The rules a new project's Main (`source` null) or a new thread begins with: a rule set's, none, or
 * its source's, which a new thread has unless others are picked. A project's first pick waits for the
 * rule sets to be read, and gives way to what the person picked meanwhile.
 * What is edited is kept with each pick, so looking at another loses none of it.
 */
export function useRulesChoice(bridge: Bridge, source: RulesSource | null, connected: boolean, wanted = true): RulesChoice {
  const [chosen, setChosen] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [edited, setEdited] = useState<Record<string, Partial<RulesByKey>>>({});
  const library = useRuleSets(bridge, connected, wanted);
  const sets = library.told?.sets ?? [];
  const offered = [...sets, NO_RULES];
  const first = source ? SAME : (sets.find((one) => one.id === FIRST_PICK) ?? sets[0])?.id;
  const picked = (chosen === SAME && source) || offered.some((one) => one.id === chosen) ? chosen : (first ?? null);
  const set = offered.find((one) => one.id === picked) ?? null;
  const same = picked === SAME ? source : null;
  const own = useThreadRulesRead(bridge, wanted && same ? same.slug : null, connected);

  const settings = own.told?.settings ?? null;
  const given = same ? settings?.rules : set?.rules;
  const base = useMemo(() => (given ? rulesByKey(given) : noRules()), [given]);
  const maxBytes = (same ? settings?.blockMaxBytes : library.told?.maxBytes) ?? BLOCK_MAX_BYTES;
  const builtIn = useMemo(() => (same ? builtInByKey(settings?.builtIn) : (library.told?.builtIn ?? {})), [same, settings, library.told]);
  const slot = same ? `${SAME}:${same.slug}` : (picked ?? "");
  const drafts = edited[slot];
  const now = useMemo(() => rulesStates(base, drafts ?? {}, maxBytes), [base, drafts, maxBytes]);
  const redraft = (next: Partial<RulesByKey>) => setEdited({ ...edited, [slot]: next });
  const asPicked = now.dirty.length === 0;

  let about = "";
  if (same) {
    about = `Copies the rules of ${same.label}${settings ? `: ${rulesWords(base, library.told?.sets ?? null)}` : ""}.`;
  } else if (set) {
    about = set.about ?? "Your own rule set, as in App settings → Rules.";
  } else if (library.read.phase === "loading") {
    about = "Reading the rule sets…";
  }

  return {
    ...now,
    source,
    sets,
    setsRead: library.read,
    read: same ? own.read : set ? { ...library.read, phase: "ready" } : library.read,
    maxBytes,
    builtIn,
    edit: (key, text) => redraft({ ...drafts, [key]: text }),
    revert: (key) => {
      const { [key]: _, ...rest } = drafts ?? {};
      redraft(rest);
    },
    picked,
    pick: setChosen,
    open,
    setOpen,
    about: asPicked ? about : `${about} ${blocksWords(now.dirty.length)} edited for this thread.`,
    what: same ? `the rules of ${same.label}` : "the rule sets",
    ready: now.over.length === 0 && (same ? settings !== null || Object.keys(drafts ?? {}).length === 0 : set !== null),
    send: same && asPicked ? {} : { rules: rulesFrom(keptRules(now.states)) },
  };
}
