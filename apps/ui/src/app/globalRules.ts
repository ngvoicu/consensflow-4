// The person's global rules as the Settings dialog holds them: ten blocks (one for all roles,
// one for each role a person can pick), what the host keeps of each, and what the person has
// typed since. The Architect / Advisor role has one block: rules a host still keeps apart for
// `advisor` reach it through that block (`GlobalRulesView.architectOrigin`), or, where they
// differ from the `architect` ones, as a conflict the person resolves (`architectConflict`).

import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { RoleRules } from "../bindings/RoleRules";
import type { RoleRulesConflict } from "../bindings/RoleRulesConflict";
import type { RulesConflictChoice } from "../bindings/RulesConflictChoice";
import { isSelectableRole, type SelectableMemberRole } from "./roles";

/** One rules block: the one shared by all roles, or a role's own. */
export type RuleKey = "all" | SelectableMemberRole;

/** The one block an unresolved Architect / Advisor conflict stands in for: not typed in, staged or saved until it is resolved. */
export const CONFLICT_KEY: RuleKey = "architect";

export interface RuleEntry {
  key: RuleKey;
  label: string;
}

/**
 * The blocks in the order the dialog lists them, by group. This is the order people think of
 * the team in (the Counsel beside the Chief), not the wire's `MemberRole` order.
 */
export const RULE_GROUPS: ReadonlyArray<{ title: string; entries: readonly RuleEntry[] }> = [
  { title: "Shared", entries: [{ key: "all", label: "All roles" }] },
  {
    title: "Leadership",
    entries: [
      { key: "chief", label: "Chief" },
      { key: "counsel", label: "Counsel" },
      { key: "lead", label: "Lead" },
    ],
  },
  {
    title: "Taking roles",
    entries: [
      { key: "worker", label: "Worker" },
      { key: "frontend", label: "Frontend" },
      { key: "architect", label: "Architect / Advisor" },
      { key: "reviewer", label: "Reviewer" },
      { key: "tester", label: "Tester" },
    ],
  },
  { title: "Media", entries: [{ key: "designer", label: "Image designer" }] },
];

export const RULE_ENTRIES: readonly RuleEntry[] = RULE_GROUPS.flatMap((group) => group.entries);

export type RulesByKey = Record<RuleKey, string>;

/** Every block empty: what is shown before the host has answered. */
export function noRules(): RulesByKey {
  const out = {} as RulesByKey;
  for (const { key } of RULE_ENTRIES) {
    out[key] = "";
  }
  return out;
}

/**
 * The host's rules by block. The host names only the roles that hold text, and gives the
 * Architect / Advisor rules under `architect` alone: none while the two original texts conflict.
 */
export function rulesByKey(rules: GlobalRules): RulesByKey {
  const out = noRules();
  out.all = rules.all;
  for (const one of rules.roles) {
    if (isSelectableRole(one.role) && one.role in out) {
      out[one.role] = one.text;
    }
  }
  return out;
}

/**
 * ConsensFlow's own instructions by block, as a host that tells them gives them: only the
 * blocks that hold text. A host from before them tells none. They are shown beside the
 * person's rules and are never part of them: not counted, not edited, not saved.
 */
export function builtInByKey(builtIn: GlobalRules | null | undefined): Partial<RulesByKey> {
  const out: Partial<RulesByKey> = {};
  if (!builtIn) {
    return out;
  }
  const given: Array<[string, unknown]> = [["all", builtIn.all], ...(builtIn.roles ?? []).map((one): [string, unknown] => [one.role, one.text])];
  for (const [key, text] of given) {
    const entry = RULE_ENTRIES.find((one) => one.key === key);
    if (entry && typeof text === "string" && text.trim() !== "") {
      out[entry.key] = text;
    }
  }
  return out;
}

// What the host counts as a control character (Unicode Cc), but for a new line and a tab.
const CONTROLS = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F]/g;
// What the host trims (Unicode White_Space), less the controls taken out before.
const EDGES = /^[\t\n \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]+|[\t\n \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]+$/g;

/**
 * A block as the host will keep it (`check_rules_block` in `cf-proto`): line ends made `\n`,
 * control characters but `\n` and `\t` taken out, the edges trimmed. A block is counted, told
 * filled from empty, and told changed from saved on this, so a trailing new line neither
 * blocks a save nor passes for an edit.
 */
export function normalizeRules(raw: string): string {
  return raw.replace(/\r\n?/g, "\n").replace(CONTROLS, "").replace(EDGES, "");
}

const encoder = new TextEncoder();

/** A text's size as the host measures it: UTF-8 bytes, not characters. */
export function utf8Bytes(text: string): number {
  return encoder.encode(text).length;
}

const grouped = new Intl.NumberFormat("en-US");

/** "2,500 B". */
export function bytesWords(bytes: number): string {
  return `${grouped.format(bytes)} B`;
}

/** Where one block stands: what it will be saved as, its size, and whether that differs from the host's. */
export interface BlockState {
  /** What the editor shows: the person's draft, or the host's text. */
  text: string;
  /** The text as it would be saved. */
  kept: string;
  bytes: number;
  filled: boolean;
  dirty: boolean;
  over: boolean;
}

export function blockState(saved: string, draft: string | undefined, maxBytes: number): BlockState {
  const text = draft ?? saved;
  const kept = draft === undefined ? saved : normalizeRules(draft);
  const bytes = utf8Bytes(kept);
  return { text, kept, bytes, filled: kept !== "", dirty: kept !== saved, over: bytes > maxBytes };
}

export type RulesSetCall = Extract<BoardCall, { call: "globalRulesSet" }>;

/**
 * The one call that saves what changed, and nothing else: `all` only when it changed, a role
 * only when its block changed, an empty text to clear. `null` when nothing changed.
 */
export function rulesSetCall(saved: RulesByKey, drafts: Partial<RulesByKey>): RulesSetCall | null {
  const call: RulesSetCall = { call: "globalRulesSet" };
  const roles: RoleRules[] = [];
  for (const { key } of RULE_ENTRIES) {
    const draft = drafts[key];
    if (draft === undefined) {
      continue;
    }
    const kept = normalizeRules(draft);
    if (kept === saved[key]) {
      continue;
    }
    if (key === "all") {
      call.all = kept;
    } else {
      roles.push({ role: key, text: kept });
    }
  }
  if (roles.length > 0) {
    call.roles = roles;
  }
  return call.all === undefined && roles.length === 0 ? null : call;
}

/**
 * Software Engineering Best Practices: the text "Use recommended rules" offers for a block, in
 * the owner's approved wording, character for character. What all roles share stands once, in
 * the block for all roles; each other block adds only what applies to its role. Once in a
 * block the text is the person's own, like any they typed: nothing here is read again for it.
 */
export const RECOMMENDED_RULES: Readonly<RulesByKey> = {
  all: [
    "- Favor simplicity, clarity and maintainability.",
    "- Design modular, reusable and cohesive components with clear responsibilities.",
    "- Prefer consistent patterns and standardized solutions across the project.",
    "- Treat refactoring, simplification and optimization as part of everyday development.",
    "- Eliminate duplication, dead code, obsolete implementations and unnecessary abstractions.",
    "- Improve existing solutions whenever better approaches emerge.",
    "- Focus on realistic use cases and failure scenarios. Avoid speculative complexity, unnecessary defensive programming and theoretical edge cases with no practical relevance. Account for rare failures when their impact is significant.",
    "- Optimize where there is a tangible benefit.",
    "- Write code that reads naturally and expresses its intent clearly.",
    "- Leave the codebase cleaner, simpler and easier to understand than you found it.",
    "- Independently investigate and verify information using available tools, documentation, knowledge bases and web search when useful. Respect explicit task restrictions.",
  ].join("\n"),
  chief:
    "Maintain architectural and engineering consistency across the entire project. Identify systemic problems and initiate improvements when they provide lasting value.",
  counsel:
    "Challenge unnecessary complexity, technical debt and flawed assumptions, including those of the user and the team. Recommend simpler and more effective alternatives.",
  lead: "Maintain consistency across related tasks and implementations. Identify opportunities to consolidate shared functionality and prevent architectural fragmentation.",
  worker:
    "Use meaningful names, straightforward control flow and well-structured code. Simplify existing implementations and remove obsolete code as part of your work.",
  frontend: "Build reusable components and consistent interaction patterns. Continuously improve usability, accessibility, visual quality and responsiveness.",
  // One role, one text: what was approved for the Advisor (weigh the options), then what was
  // approved for the Architect (design), each sentence as it was.
  architect:
    "Consider existing solutions before proposing new ones. Evaluate alternatives against simplicity, effectiveness, maintainability and long-term cost. Design cohesive modules with clear boundaries and minimal coupling. Favor extensible designs grounded in actual requirements. Avoid premature abstractions.",
  reviewer:
    "Identify unnecessary complexity, duplication, obsolete code and opportunities for simplification. Distinguish meaningful improvements from personal preferences.",
  tester:
    "Prioritize realistic workflows, regressions and meaningful failure scenarios. Write clear, reliable tests that verify observable behavior and survive internal refactoring.",
  designer: "Maintain visual consistency, clarity and attention to detail across related assets.",
};

/**
 * What a press of "Use recommended rules" would change now: every block whose normalized text
 * differs from `RECOMMENDED_RULES`, split into those currently empty and those holding text
 * that would be overwritten (saved on the host or typed as a draft). A block in `skip` is left
 * as it is: the one an unresolved conflict stands in for reads as empty and is not to be filled.
 */
export interface RecommendedDiff {
  drafts: Partial<RulesByKey>;
  empty: RuleKey[];
  replacing: RuleKey[];
}

export function recommendedDiff(saved: RulesByKey, drafts: Partial<RulesByKey>, skip: RuleKey | null = null): RecommendedDiff {
  const next: Partial<RulesByKey> = {};
  const empty: RuleKey[] = [];
  const replacing: RuleKey[] = [];
  for (const { key } of RULE_ENTRIES) {
    if (key === skip) {
      continue;
    }
    const draft = drafts[key];
    const current = draft === undefined ? saved[key] : normalizeRules(draft);
    const target = RECOMMENDED_RULES[key];
    if (current === target) {
      continue;
    }
    next[key] = target;
    if (current === "") {
      empty.push(key);
    } else {
      replacing.push(key);
    }
  }
  return { drafts: next, empty, replacing };
}

/**
 * The recommended text for every block whose normalized text currently differs from
 * `RECOMMENDED_RULES`. Blocks that already match are omitted.
 */
export function recommendedDrafts(saved: RulesByKey, drafts: Partial<RulesByKey>): Partial<RulesByKey> {
  return recommendedDiff(saved, drafts).drafts;
}

/** How an Architect / Advisor rules conflict is resolved: one original kept, a text written in their place, or none. */
export type ConflictPick = RulesConflictChoice["kind"];

export type RulesResolveCall = Extract<BoardCall, { call: "globalRulesResolve" }>;

/**
 * The call that resolves `conflict` as picked, for the pair of texts the person was shown (its
 * `token`: the host refuses the call when either has changed since). `replacement` is sent as
 * the host will keep it, and only with "replace"; `null` where that text is empty (which would
 * clear the rules, and is "clear"'s to ask) or over `maxBytes`.
 */
export function rulesResolveCall(conflict: RoleRulesConflict, pick: ConflictPick, replacement: string, maxBytes: number): RulesResolveCall | null {
  if (pick !== "replace") {
    return { call: "globalRulesResolve", choice: { kind: pick }, expected_token: conflict.token };
  }
  const { kept, filled, over } = blockState("", replacement, maxBytes);
  return filled && !over ? { call: "globalRulesResolve", choice: { kind: "replace", text: kept }, expected_token: conflict.token } : null;
}
