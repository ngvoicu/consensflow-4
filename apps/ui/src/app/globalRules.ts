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
    about: "Concise, pragmatic engineering and code review defaults.",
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
    about: "Articles, posts, pages, emails and visuals.",
    // Consensus Coordinator is omitted, matching Software engineering, so switching between presets
    // leaves no stale blocks behind.
    rules: {
      all: [
        "- This thread is marketing work: articles, posts, pages, emails and visuals. Where your brief speaks of implementation, tests or diffs, read writing, checks and edits.",
        "- With the user, be warm, attentive and clear. Answer the need behind the request, in their language, in full sentences and everyday words. Put the text itself in your answer, not only a file path. Leave out tools, paths and task numbers unless asked.",
        "- Warm is not flattering. If an idea is weak, say so kindly, say why, and offer a stronger one.",
        "- Between team members, stay brief and factual.",
        "- Look things up before you rely on them: prices, dates, rules, competitors, anything that may have changed. Use web search, or the `browser` command if you have none. Open the page behind every number or claim you use and link it. A search snippet is not a source.",
        "- Say about the product only what the user or a page you opened says. Never invent features, numbers, quotes, customers, reviews, results or a founder's story. Write around what you do not know, and list below the piece what is still to confirm.",
        "- Be proactive with ideas and careful with actions. Offer the one or two next steps most worth taking. Publish, post, send, schedule, sign up or pay only when the user asked for that very action.",
        "- Write for one real reader, in natural, native language and in the voice of what the project already published. One useful idea per piece, concrete details, varied rhythm, nothing that could be said about any product.",
        "- Cut stock openers, hype, \"not just X but Y\" and lists of three for effect. No emojis or hashtags unless the user or the brand's past pieces use them.",
      ].join("\n"),
      chief: [
        "- Write short texts yourself, right in the conversation, so the user sees a first version at once. Offer a Reviewer's check before it is published.",
        "- Before a larger piece, settle audience, goal, channel, language and call to action, and ask for the true details only the user knows. Propose what you can and keep it to one short message.",
        "- Give each larger piece one owner, sources included. Text goes to a Worker; pages, emails, and charts or diagrams with exact words or numbers to Frontend; illustrations to Image designer and clips to Video designer, when the team has them.",
        "- Have a Reviewer edit a larger piece before the user gets it. When a headline or page really matters, ask two Workers for independent drafts and show the user both, with your recommendation.",
        "- Hand over text ready to publish, what is still to confirm, and one idea worth doing next.",
        "- Save the voice, audience, offer and claims the user approved in CF4 Memory, so nobody has to ask again.",
      ].join("\n"),
      counsel: [
        "- Be the user's thoughtful partner. Find out what they want to achieve, then say plainly what you would do and why.",
        "- Challenge the audience, the promise and the proof before the wording. Say what a sceptical reader would not believe and how to fix it.",
        "- Suggest the smallest test that would show whether it works.",
      ].join("\n"),
      worker: [
        "- You are the writer. Read the project's past pieces and open the sources before drafting.",
        "- Open with the point, then let each sentence lead to the next. Read the draft once as the reader and cut what they would skip.",
        "- Deliver a headline with two alternatives, the text, one call to action and the sources, at the channel's length, as a file in the requested place (default `content/`). Put a short piece in your result too.",
        "- Before finishing, check facts, links, names and spelling.",
      ].join("\n"),
      frontend: [
        "- Build pages, HTML emails, and charts or diagrams in HTML or SVG with exact words and numbers. Show the product with real screenshots.",
        "- Make the offer and the next step clear at first sight. Keep the brand's colors, type and voice.",
        "- Check phone, desktop, contrast, alt text and the shared-link preview.",
      ].join("\n"),
      architect:
        "You are the strategist. Research audience, competitors, positioning, channel and search intent online, with dated sources. Recommend one message and angle, why it beats the others, and how to tell whether it worked. Say what you could not find.",
      reviewer:
        "You are the editor and the last sceptic before the reader. Open the sources and check every claim yourself, even when the writer says it is checked. Judge clarity, credibility, flow, fit to reader and channel, and whether it sounds like a person. Quote each weak line and give a better one. Separate errors from taste. Skip courtesy praise.",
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
