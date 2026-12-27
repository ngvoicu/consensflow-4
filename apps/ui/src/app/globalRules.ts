// Rules as the window edits them, a thread's own or the Default rules a new thread begins with:
// eleven blocks (one for all roles, one for each role a person can pick, and the Consensus
// Coordinator's, a Counsel with rules of its own), what is kept of each, what the person has typed
// since, and the presets offered for them. Architect / Advisor is one role with one block, kept
// under `architect`.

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

type DefaultRulesSetCall = Extract<BoardCall, { call: "globalRulesSet" }>;
type ThreadRulesSetCall = Extract<BoardCall, { call: "threadRulesSet" }>;

/**
 * The one call that saves what changed in the Default rules, and nothing else: `all` only when it
 * changed, a role only when its block changed, an empty text to clear.
 */
export function defaultRulesSetCall({ states, dirty }: RulesStates): DefaultRulesSetCall {
  const call: DefaultRulesSetCall = { call: "globalRulesSet" };
  const roles: RoleRules[] = [];
  for (const key of dirty) {
    const text = states[key].kept;
    if (key === "all") {
      call.all = text;
    } else if (key === "consensusCoordinator") {
      call.consensus_coordinator = text;
    } else {
      roles.push({ role: key, text });
    }
  }
  return roles.length > 0 ? { ...call, roles } : call;
}

/** The call that saves a thread's rules, every block of them, made from the rules `revision` names. */
export function threadRulesSetCall({ states }: RulesStates, revision: string | undefined): ThreadRulesSetCall {
  const { all, roles, consensusCoordinator } = rulesFrom(keptRules(states));
  return { call: "threadRulesSet", expected_revision: revision ?? null, all, roles, consensus_coordinator: consensusCoordinator ?? "" };
}

/** Rules by name, to be put over those there: a block it leaves out stays as it is, an empty one is cleared. */
export interface RuleSet {
  name: string;
  rules: Readonly<Partial<RulesByKey>>;
}

export type RulePresetId = "software" | "marketing";

/**
 * Rules ConsensFlow offers for one kind of work. Once in a block the text is the person's own, like
 * any they typed: which preset a thread is on is never stored, only told by its text (`presetMatch`).
 */
export interface RulePreset extends RuleSet {
  id: RulePresetId;
  /** One line on what it is for. */
  about: string;
}

/**
 * The presets, in the order they are offered and in the owner's approved wording, character for
 * character. What all roles share stands once, in the block for all roles; each other block adds
 * only what applies to its role.
 */
export const RULE_PRESETS: readonly RulePreset[] = [
  {
    id: "software",
    name: "Software engineering",
    about: "Engineering principles for the whole team, with a short guideline for each role.",
    // Worker adds nothing, as the shared rules cover it, so its block is cleared. The Consensus
    // Coordinator has no approved text: left out, its block stays as it is.
    rules: {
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
    },
  },
  {
    id: "marketing",
    name: "Marketing",
    about: "For articles, posts, pages, emails and visuals: how to write, what to check, and nothing published unasked.",
    rules: {
      all: [
        "- This is marketing work: articles, posts, pages, emails and visuals. Where your brief says feature, implementation, tests or diff, read piece, writing, checks and text changes.",
        "- Write for one named reader, one useful idea per piece, in the audience's language and the voice of what the project already published.",
        "- Sound like a person who knows the subject. Use concrete examples and numbers. Cut stock openers, hype, \"not just X but Y\", threes for rhythm, decorative emojis and hashtags.",
        "- Every claim, number and quote needs a source you opened. Never invent customers, reviews or results. Mark what you could not confirm.",
        "- Prepare, do not publish. Post, send, schedule or spend only when the user asked for that very piece.",
      ].join("\n"),
      chief: [
        "- Before writing starts, settle audience, goal, channel, language and call to action with the user, in one short message.",
        "- One owner per piece, sources included. Text goes to Worker; pages, emails, and diagrams or charts with exact words or numbers to Frontend; illustrations to Image designer and clips to Video designer, when the team has them.",
        "- A Reviewer edits every piece before the user sees it. Hand over files ready to publish and say what is still unconfirmed.",
      ].join("\n"),
      counsel:
        "Challenge the audience, the promise and the proof before the wording. Say what a sceptical reader would not believe. Suggest the smallest test that would show whether it works.",
      consensusCoordinator: "",
      worker: [
        "- You are the writer. Read the project's past pieces and the sources before drafting.",
        "- Open with the point. Deliver headline, text, one call to action and sources, at the channel's length, as a file in the requested place (default `content/`).",
        "- Before finishing, check facts, links, names and spelling, then cut what the reader would skip.",
      ].join("\n"),
      frontend: [
        "- Build pages, HTML emails, and diagrams or charts in HTML or SVG with exact words and numbers. Show the product with real screenshots.",
        "- Keep the brand's colors, type and voice. Check phone, desktop, contrast, alt text and the shared-link preview.",
      ].join("\n"),
      architect:
        "You are the strategist. Research audience, competitors, positioning, channel and search intent, with sources. Recommend one message and angle, why it beats the others, and how to tell whether it worked.",
      reviewer:
        "You are the editor. Open the sources and check every claim. Judge clarity, credibility, fit to reader and channel, and whether it sounds like a person. Quote each weak line and give a better one. Separate errors from taste.",
      tester: "Check links, forms, share previews and rendering on phone and desktop. Never submit real forms or send real messages.",
      designer:
        "Support the message of the piece in one consistent style, at the size the channel needs. No words in the image unless the brief gives them. Never pass a generated image off as a real photo, customer, event or product screen.",
      video: "One idea per clip, clear without sound, at the channel's length and aspect ratio. Never pass generated footage off as real.",
    },
  },
];

/** What a rule set would do to one block now. */
export interface RuleChange {
  key: RuleKey;
  /** The text there now, normalized: the person's draft, or what is kept. */
  before: string;
  after: string;
  kind: "fill" | "replace" | "clear";
}

/** What putting `preset` over the rules would change: each block it names whose text differs, in the list's order. */
export function presetDiff(saved: RulesByKey, drafts: Partial<RulesByKey>, preset: Pick<RuleSet, "rules">): RuleChange[] {
  return RULE_ENTRIES.flatMap(({ key }): RuleChange[] => {
    const draft = drafts[key];
    const before = draft === undefined ? saved[key] : normalizeRules(draft);
    const after = preset.rules[key];
    if (after === undefined || after === before) {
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
 * The preset the rules are on, told by their text alone, and how many of its blocks they changed:
 * the one with the most of its texts still there, while those outnumber the changed ones.
 */
export function presetMatch(rules: RulesByKey): { preset: RulePreset; changed: number } | null {
  let best: { preset: RulePreset; changed: number; same: number } | null = null;
  for (const preset of RULE_PRESETS) {
    const changed = presetDiff(rules, {}, preset).length;
    const same = RULE_ENTRIES.filter(({ key }) => preset.rules[key] && preset.rules[key] === rules[key]).length;
    if (same > changed && same > (best?.same ?? 0)) {
      best = { preset, changed, same };
    }
  }
  return best && { preset: best.preset, changed: best.changed };
}

/** "1 block", "2 blocks". */
export function blocksWords(count: number, kind = ""): string {
  return `${count} ${kind}${count === 1 ? "block" : "blocks"}`;
}

/** What the rules are: "Marketing", "Marketing, 2 blocks changed", "Custom" or "No rules". */
export function rulesWords(rules: RulesByKey): string {
  if (RULE_ENTRIES.every(({ key }) => rules[key] === "")) {
    return "No rules";
  }
  const match = presetMatch(rules);
  if (!match) {
    return "Custom";
  }
  return match.changed === 0 ? match.preset.name : `${match.preset.name}, ${blocksWords(match.changed)} changed`;
}

export const ruleLabel = (key: RuleKey): string => RULE_ENTRIES.find((entry) => entry.key === key)?.label ?? key;
