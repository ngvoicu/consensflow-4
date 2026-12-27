// The person's global rules as the Settings dialog holds them: eleven blocks (one for all roles, one
// for each role a person can pick, and the Consensus Coordinator's, a Counsel with rules of its
// own), what the host keeps of each, and what the person has typed since. Architect / Advisor is one role with one block, kept under `architect`.

import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { RoleRules } from "../bindings/RoleRules";
import { isSelectableRole, type SelectableMemberRole } from "./roles";

/** One rules block: the one shared by all roles, a role's own, or the Consensus Coordinator's. */
export type RuleKey = "all" | "consensusCoordinator" | SelectableMemberRole;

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
      { key: "consensusCoordinator", label: "Consensus Coordinator" },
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
  {
    title: "Media",
    entries: [
      { key: "designer", label: "Image designer" },
      { key: "video", label: "Video designer" },
    ],
  },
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

/** The host's rules by block. The host names only the roles that hold text. */
export function rulesByKey(rules: GlobalRules): RulesByKey {
  const out = noRules();
  out.all = rules.all;
  out.consensusCoordinator = rules.consensusCoordinator ?? "";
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
  const given: Array<[string, unknown]> = [
    ["all", builtIn.all],
    ["consensusCoordinator", builtIn.consensusCoordinator],
    ...(builtIn.roles ?? []).map((one): [string, unknown] => [one.role, one.text]),
  ];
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
    } else if (key === "consensusCoordinator") {
      call.consensus_coordinator = kept;
    } else {
      roles.push({ role: key, text: kept });
    }
  }
  if (roles.length > 0) {
    call.roles = roles;
  }
  return blocksIn(call) === 0 ? null : call;
}

/** How many blocks a save changes. */
export function blocksIn(call: RulesSetCall): number {
  return (call.all === undefined ? 0 : 1) + (call.consensus_coordinator === undefined ? 0 : 1) + (call.roles?.length ?? 0);
}

/**
 * Software Engineering Best Practices: the text "Use recommended rules" offers for a block, in
 * the owner's approved wording, character for character. What all roles share stands once, in
 * the block for all roles; each other block adds only what applies to its role. Worker adds
 * nothing, as the shared rules cover it, so the button clears what it holds. Once in a block the
 * text is the person's own, like any they typed: nothing here is read again for it. The Consensus
 * Coordinator's block has none approved: the button leaves it as it is.
 */
export const RECOMMENDED_RULES: Readonly<Omit<RulesByKey, "consensusCoordinator"> & Partial<RulesByKey>> = {
  all: [
    "- Prefer the simplest solution that works. Follow the project's existing patterns.",
    "- Remove duplication and dead code in what you touch. Propose larger refactors instead of doing them.",
    "- Handle realistic failures. Skip theoretical edge cases unless the impact is serious.",
    "- Write code that reads naturally and states its intent.",
    "- Verify facts with available tools and sources. Respect explicit task restrictions.",
  ].join("\n"),
  chief: "Keep the project consistent. Report systemic problems to the user before starting work on them.",
  counsel: "Challenge unnecessary complexity, including the user's and the team's. Recommend simpler alternatives.",
  worker: "",
  frontend: "Check accessibility, responsiveness and consistency with existing screens.",
  architect: "Consider existing solutions first. Prefer clear boundaries grounded in actual requirements. Avoid premature abstractions.",
  reviewer: "Flag unnecessary complexity and duplication. Separate real problems from personal preferences.",
  tester: "Write tests that verify observable behavior and survive refactoring.",
  designer: "Keep related assets visually consistent.",
  video: "Keep video pacing, framing, and aspect ratio consistent.",
};

/**
 * What a press of "Use recommended rules" would change now: every block whose normalized text
 * differs from `RECOMMENDED_RULES`, split into those currently empty and those holding text
 * that would be overwritten (saved on the host or typed as a draft).
 */
export interface RecommendedDiff {
  drafts: Partial<RulesByKey>;
  empty: RuleKey[];
  replacing: RuleKey[];
}

export function recommendedDiff(saved: RulesByKey, drafts: Partial<RulesByKey>): RecommendedDiff {
  const next: Partial<RulesByKey> = {};
  const empty: RuleKey[] = [];
  const replacing: RuleKey[] = [];
  for (const { key } of RULE_ENTRIES) {
    const draft = drafts[key];
    const current = draft === undefined ? saved[key] : normalizeRules(draft);
    const target = RECOMMENDED_RULES[key];
    if (target === undefined || current === target) {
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
