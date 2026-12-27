// The made-up host's rules: the Default rules, and each thread's own.

import { rulesByKey, rulesFrom } from "../app/globalRules";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { HostResponse } from "../bindings/HostResponse";
import { refused } from "./fixtureBoard";

const BLOCK_MAX_BYTES = 2500;

const DEFAULT_RULES: GlobalRules = {
  all: "- Favor simplicity, clarity and maintainability.",
  roles: [
    { role: "worker", text: "Use meaningful names and straightforward control flow." },
    { role: "architect", text: "Compare at least two options, and say what each costs.\nDesign cohesive modules with clear boundaries." },
  ],
};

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
    reply: { reply: "globalRules", settings: { rules, blockMaxBytes: BLOCK_MAX_BYTES, ...(revision === undefined ? {} : { revision }) }, notified: [] },
  };
}

type RulesCall = Extract<BoardCall, { call: "globalRulesGet" | "globalRulesSet" | "threadRulesGet" | "threadRulesSet" }>;

export class FixtureRules {
  private defaults = canonical(DEFAULT_RULES);
  /** By the thread's slug. */
  private readonly threads = new Map<string, GlobalRules>();

  constructor(slugs: readonly string[]) {
    for (const slug of slugs) this.begin(slug);
  }

  /** The rules a thread begins with: those it is given, else a copy of the Default rules as they are now. */
  begin(slug: string, rules: GlobalRules = this.defaults): void {
    this.threads.set(slug, canonical(rules));
  }

  of(slug: string): GlobalRules | undefined {
    return this.threads.get(slug);
  }

  answer(call: RulesCall, slug: string | null): HostResponse {
    if (call.call === "globalRulesGet") return told(this.defaults);
    if (call.call === "globalRulesSet") {
      // A template: only the blocks given change, and no thread's rules do.
      const was = rulesByKey(this.defaults);
      this.defaults = rulesFrom({
        ...was,
        ...Object.fromEntries((call.roles ?? []).map(({ role, text }) => [role, text])),
        all: call.all ?? was.all,
        consensusCoordinator: call.consensus_coordinator ?? was.consensusCoordinator,
      });
      return told(this.defaults);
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
}
