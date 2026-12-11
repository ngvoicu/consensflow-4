// The person's global rules as the Settings dialog holds them: thirteen blocks (one for all
// roles, one for each role), what the host keeps of each, and what the person has typed since.

import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { MemberRole } from "../bindings/MemberRole";
import type { RoleRules } from "../bindings/RoleRules";

/** One rules block: the one shared by all roles, or a role's own. */
export type RuleKey = "all" | MemberRole;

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
      { key: "architect", label: "Architect" },
      { key: "researcher", label: "Researcher" },
      { key: "advisor", label: "Advisor" },
      { key: "reviewer", label: "Reviewer" },
      { key: "tester", label: "Tester" },
      { key: "integrator", label: "Integrator" },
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

/** The host's rules by block. The host names only the roles that hold text. */
export function rulesByKey(rules: GlobalRules): RulesByKey {
  const out = noRules();
  out.all = rules.all;
  for (const one of rules.roles) {
    if (one.role in out) {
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
