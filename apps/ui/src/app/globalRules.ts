// Rules as the window edits them, a thread's own or those of a rule set: eleven blocks (one for all
// roles, one for each role a person can pick, and the Consensus Coordinator's, a Counsel with rules of
// its own), what is kept of each, what the person has typed since, and what putting a rule set over
// them would change. Architect / Advisor is one role with one block, kept under `architect`.

import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { RoleRules } from "../bindings/RoleRules";
import type { RuleSetView } from "../bindings/RuleSetView";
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

/** Rules by block. The host names only the roles that hold text. */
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

/** The rules as the host takes them: only the blocks that hold text, but for the one of all roles. */
export function rulesFrom(blocks: RulesByKey): GlobalRules {
  const roles: RoleRules[] = [];
  for (const { key } of RULE_ENTRIES) {
    if (key !== "all" && key !== "consensusCoordinator" && blocks[key] !== "") {
      roles.push({ role: key, text: blocks[key] });
    }
  }
  return { all: blocks.all, roles, ...(blocks.consensusCoordinator === "" ? {} : { consensusCoordinator: blocks.consensusCoordinator }) };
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

/** The most one block may hold, in UTF-8 bytes, where the host has not said it. */
export const BLOCK_MAX_BYTES = 2500;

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

function blockState(saved: string, draft: string | undefined, maxBytes: number): BlockState {
  const text = draft ?? saved;
  const kept = draft === undefined ? saved : normalizeRules(draft);
  const bytes = utf8Bytes(kept);
  return { text, kept, bytes, filled: kept !== "", dirty: kept !== saved, over: bytes > maxBytes };
}

/** Every block, with the ones a save would change (`dirty`) and the ones too large for it (`over`). */
export interface RulesStates {
  states: Record<RuleKey, BlockState>;
  dirty: RuleKey[];
  over: RuleKey[];
}

export function rulesStates(saved: RulesByKey, drafts: Partial<RulesByKey>, maxBytes: number): RulesStates {
  const states = {} as Record<RuleKey, BlockState>;
  for (const { key } of RULE_ENTRIES) {
    states[key] = blockState(saved[key], drafts[key], maxBytes);
  }
  const keysThat = (test: (state: BlockState) => boolean) => RULE_ENTRIES.filter(({ key }) => test(states[key])).map(({ key }) => key);
  return { states, dirty: keysThat((state) => state.dirty), over: keysThat((state) => state.over) };
}

/** The rules as they would be saved: what is kept, with the drafts over it. */
export function keptRules(states: Record<RuleKey, BlockState>): RulesByKey {
  const out = noRules();
  for (const { key } of RULE_ENTRIES) {
    out[key] = states[key].kept;
  }
  return out;
}

type ThreadRulesSetCall = Extract<BoardCall, { call: "threadRulesSet" }>;

/** The call that saves a thread's rules, every block of them, made from the rules `revision` names. */
export function threadRulesSetCall({ states }: RulesStates, revision: string | undefined): ThreadRulesSetCall {
  const { all, roles, consensusCoordinator } = rulesFrom(keptRules(states));
  return { call: "threadRulesSet", expected_revision: revision ?? null, all, roles, consensus_coordinator: consensusCoordinator ?? "" };
}

/** Offered beside the rule sets, to have no rules. The host gives no set of its own this id or name. */
export const NO_RULES: RuleSetView = {
  id: "none",
  name: "No rules",
  about: "No standing rules: the team works by its built-in role briefs alone.",
  builtIn: true,
  rules: { all: "", roles: [] },
};

/** What a rule set would do to one block now. */
export interface RuleChange {
  key: RuleKey;
  /** The text there now, normalized: the person's draft, or what is kept. */
  before: string;
  after: string;
  kind: "fill" | "replace" | "clear";
}

/**
 * What putting `set` over the rules would change: each block whose text differs, in the list's order.
 * A set is whole: a block it has no text for is cleared.
 */
export function ruleSetDiff(saved: RulesByKey, drafts: Partial<RulesByKey>, set: Pick<RuleSetView, "rules">): RuleChange[] {
  const given = rulesByKey(set.rules);
  return RULE_ENTRIES.flatMap(({ key }): RuleChange[] => {
    const draft = drafts[key];
    const before = draft === undefined ? saved[key] : normalizeRules(draft);
    const after = given[key];
    if (after === before) {
      return [];
    }
    return [{ key, before, after, kind: before === "" ? "fill" : after === "" ? "clear" : "replace" }];
  });
}

/** The drafts with those changes in them. A block that is back to what is saved is no draft. */
export function stagedDrafts(saved: RulesByKey, drafts: Partial<RulesByKey>, changes: readonly RuleChange[]): Partial<RulesByKey> {
  const next = { ...drafts };
  for (const { key, after } of changes) {
    if (after === saved[key]) {
      delete next[key];
    } else {
      next[key] = after;
    }
  }
  return next;
}

/**
 * The rule set the rules are on, told by their text alone as which one they were copied from is not
 * kept, and how many blocks were changed since: the one with the fewest changed, while more of its
 * texts than that are still there.
 */
export function ruleSetMatch(rules: RulesByKey, sets: readonly RuleSetView[]): { set: RuleSetView; changed: number } | null {
  let best: { set: RuleSetView; changed: number; same: number } | null = null;
  for (const set of sets) {
    const given = rulesByKey(set.rules);
    const changed = ruleSetDiff(rules, {}, set).length;
    const same = RULE_ENTRIES.filter(({ key }) => given[key] !== "" && given[key] === rules[key]).length;
    if (same > changed && (!best || changed < best.changed || (changed === best.changed && same > best.same))) {
      best = { set, changed, same };
    }
  }
  return best && { set: best.set, changed: best.changed };
}

/** "1 block", "2 blocks". */
export function blocksWords(count: number, kind = ""): string {
  return `${count} ${kind}${count === 1 ? "block" : "blocks"}`;
}

/**
 * What the rules are: "Marketing", "Marketing, 2 blocks changed", "Custom" or "No rules". While the
 * rule sets are not known (null), how much of them there is: "9 filled blocks".
 */
export function rulesWords(rules: RulesByKey, sets: readonly RuleSetView[] | null): string {
  const filled = RULE_ENTRIES.filter(({ key }) => rules[key] !== "").length;
  if (filled === 0) {
    return NO_RULES.name;
  }
  if (!sets) {
    return blocksWords(filled, "filled ");
  }
  const match = ruleSetMatch(rules, sets);
  if (!match) {
    return "Custom";
  }
  return match.changed === 0 ? match.set.name : `${match.set.name}, ${blocksWords(match.changed)} changed`;
}

export const ruleLabel = (key: RuleKey): string => RULE_ENTRIES.find((entry) => entry.key === key)?.label ?? key;
