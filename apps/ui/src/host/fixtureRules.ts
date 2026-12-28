// The made-up host's rules: its rule sets, and each thread's own.

import { NO_RULES, rulesByKey, rulesFrom } from "../app/globalRules";
import { NAME_MOST } from "../app/projectForms";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardReply } from "../bindings/BoardReply";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { HostResponse } from "../bindings/HostResponse";
import type { RuleSetView } from "../bindings/RuleSetView";
import { refused } from "./fixtureBoard";

const BLOCK_MAX_BYTES = 2500;
const MOST_OWN = 25;

/**
 * The two sets a host offers, by their real ids and names. Their rules are made up: the real ones are
 * written down in `cf-engine` alone, and only a real host tells them.
 */
export const OFFERED_SETS: readonly [RuleSetView, RuleSetView] = [
  {
    id: "software",
    name: "Software engineering",
    about: "Made-up rules for engineering work.",
    builtIn: true,
    rules: {
      all: "- Favor simplicity, clarity and maintainability.\n- Say what you did not check.",
      roles: [
        { role: "chief", text: "Plan in small steps." },
        { role: "architect", text: "Compare at least two options, and say what each costs.\nDesign cohesive modules with clear boundaries." },
        { role: "reviewer", text: "Name the line, the problem and the fix." },
        { role: "tester", text: "Test what a person would notice." },
      ],
    },
  },
  {
    id: "marketing",
    name: "Marketing",
    about: "Made-up rules for writing and visuals.",
    builtIn: true,
    rules: {
      all: "- Write for one reader.\n- Say what you did not check.",
      roles: [
        { role: "chief", text: "Agree on the audience first." },
        { role: "worker", text: "Say one thing a page." },
        { role: "reviewer", text: "Quote the weak line and offer a better one." },
        { role: "designer", text: "One style for a whole piece." },
      ],
    },
  },
];

/** ConsensFlow's own instructions, cut short. */
const BUILT_IN: GlobalRules = {
  all: "## Shared folder\n- Others work in this folder at the same time as you.",
  roles: [{ role: "chief", text: "You are **@<name>**, the Chief of this project on a ConsensFlow board." }],
};

/** What a host tells beside its rule sets, however they were asked for. */
export const ruleSetsReply = (sets: readonly RuleSetView[]): Extract<BoardReply, { reply: "ruleSets" }> => ({
  reply: "ruleSets",
  sets: [...sets],
  block_max_bytes: BLOCK_MAX_BYTES,
  built_in: BUILT_IN,
});

/** As the host keeps them: the blocks that hold text, in one order. */
const canonical = (rules: GlobalRules) => rulesFrom(rulesByKey(rules));

/** What names these very rules: the same for the same text, none where there is no text. */
function revisionOf(rules: GlobalRules): string | undefined {
  return rules.all === "" && rules.roles.length === 0 && !rules.consensusCoordinator ? undefined : JSON.stringify(rules);
}

function told(rules: GlobalRules): HostResponse {
  const revision = revisionOf(rules);
  return {
    kind: "board",
    reply: {
      reply: "threadRules",
      settings: { rules, blockMaxBytes: BLOCK_MAX_BYTES, builtIn: BUILT_IN, ...(revision === undefined ? {} : { revision }) },
      notified: [],
    },
  };
}

type SetsCall = Extract<BoardCall, { call: "ruleSetsList" | "ruleSetSave" | "ruleSetDelete" }>;
type RulesCall = SetsCall | Extract<BoardCall, { call: "threadRulesGet" | "threadRulesSet" }>;

export class FixtureRules {
  /** The person's own sets, in the order they were made. */
  private own: RuleSetView[] = [];
  private made = 0;
  /** By the thread's slug. */
  private readonly threads = new Map<string, GlobalRules>();

  constructor(slugs: readonly string[]) {
    for (const slug of slugs) this.begin(slug, OFFERED_SETS[0].rules);
  }

  /** The rules a thread begins with: those it is given, or none. */
  begin(slug: string, rules: GlobalRules = NO_RULES.rules): void {
    this.threads.set(slug, canonical(rules));
  }

  of(slug: string): GlobalRules | undefined {
    return this.threads.get(slug);
  }

  answer(call: RulesCall, slug: string | null): HostResponse {
    if (call.call === "ruleSetsList") return { kind: "board", reply: ruleSetsReply(this.sets()) };
    if (call.call === "ruleSetSave") return this.save(call);
    if (call.call === "ruleSetDelete") {
      const why = this.notChanged(call.id, call.expected_revision);
      if (why !== null) return refused(why);
      this.own = this.own.filter((one) => one.id !== call.id);
      return { kind: "board", reply: { ...ruleSetsReply(this.sets()), reply: "ruleSetDeleted", id: call.id } };
    }
    const rules = slug === null ? undefined : this.threads.get(slug);
    if (slug === null || !rules) return refused("no such project");
    if (call.call === "threadRulesGet") return told(rules);
    if (call.expected_revision !== (revisionOf(rules) ?? null)) {
      return refused("this thread's rules were changed since you opened them: open them again, then save");
    }
    const now = canonical({ all: call.all, roles: call.roles, consensusCoordinator: call.consensus_coordinator });
    this.threads.set(slug, now);
    return told(now);
  }

  private sets(): RuleSetView[] {
    return [...OFFERED_SETS, ...this.own];
  }

  /** Why the set `id` may not be changed, in the host's words; null where it may, being just as `revision` names it. */
  private notChanged(id: string, revision: string | null): string | null {
    const offered = OFFERED_SETS.find((one) => one.id === id);
    if (offered) return `${offered.name} comes with ConsensFlow and stays as it is: make a rule set of your own from it, and change that`;
    const set = this.own.find((one) => one.id === id);
    if (!set) return "this rule set is not there any more";
    return set.revision === revision ? null : "this rule set was changed since you opened it: open it again, then save or delete it";
  }

  private save(call: Extract<SetsCall, { call: "ruleSetSave" }>): HostResponse {
    const name = call.name.trim();
    if (name === "") return refused("a rule set's name is some text");
    if (name.length > NAME_MOST) return refused(`a rule set's name is at most ${NAME_MOST} characters`);
    if (["none", "no rules"].includes(name.toLowerCase())) return refused(`"${name}" says that a thread has no rules: give the rule set another name`);
    const why = call.id === null ? (this.own.length < MOST_OWN ? null : `you have ${MOST_OWN} rule sets of your own, the most there may be: delete one first`) : this.notChanged(call.id, call.expected_revision);
    if (why !== null) return refused(why);
    const id = call.id ?? `own-${(this.made += 1)}`;
    if (this.sets().some((one) => one.id !== id && [one.id, one.name].some((taken) => taken.toLowerCase() === name.toLowerCase()))) {
      return refused(`there is a rule set called "${name}" already: give this one another name`);
    }
    const rules = canonical(call.rules);
    const set: RuleSetView = { id, name, builtIn: false, revision: JSON.stringify([name, rules]), rules };
    this.own = call.id === null ? [...this.own, set] : this.own.map((one) => (one.id === id ? set : one));
    return { kind: "board", reply: { ...ruleSetsReply(this.sets()), reply: "ruleSetSaved", set } };
  }
}
