import { describe, expect, it } from "vitest";
import {
  builtInByKey,
  defaultRulesSetCall,
  normalizeRules,
  noRules,
  presetDiff,
  presetMatch,
  RULE_ENTRIES,
  RULE_PRESETS,
  type RuleKey,
  type RulesByKey,
  rulesByKey,
  rulesFrom,
  rulesStates,
  rulesWords,
  stagedDrafts,
  threadRulesSetCall,
  utf8Bytes,
} from "./globalRules";
import { lineDiff } from "./lineDiff";

/** What the host keeps of one block at most, in UTF-8 bytes (`GLOBAL_RULES_BLOCK_MAX_BYTES` in `cf-proto`). */
const HOST_BLOCK_MAX = 2500;
const KEYS = RULE_ENTRIES.map((one) => one.key);
const [software, marketing] = RULE_PRESETS as [(typeof RULE_PRESETS)[number], (typeof RULE_PRESETS)[number]];
/** The rules of a thread a preset was put on where nothing was. */
const on = (preset: typeof software, over: Partial<RulesByKey> = {}): RulesByKey => ({ ...noRules(), ...preset.rules, ...over });
const keysOf = (changes: ReturnType<typeof presetDiff>, kind: string) => changes.filter((one) => one.kind === kind).map((one) => one.key);

describe("rules by block", () => {
  it("normalizes a block as the host does and counts UTF-8 bytes", () => {
    expect(normalizeRules("  \n\t Use pnpm. \r\n ")).toBe("Use pnpm.");
    expect(normalizeRules("a\r\nb\rc")).toBe("a\nb\nc");
    expect(normalizeRules("a\u0000b\u0007c\u001b[31md\u007fe\u0085f")).toBe("abc[31mdef");
    expect(normalizeRules("\tkeep\ttabs\n and\nlines")).toBe("keep\ttabs\n and\nlines");
    expect(normalizeRules(" \r\n\t\u0000 ")).toBe("");
    expect(utf8Bytes("é")).toBe(2);
    expect(utf8Bytes("✓")).toBe(3);
    expect(utf8Bytes("🙂")).toBe(4);
    expect(utf8Bytes("héllo ✓")).toBe(10);
  });

  it("saves of the Default rules the changed blocks alone", () => {
    const saved = rulesByKey({ all: "A", roles: [{ role: "chief", text: "C" }] });
    const call = (drafts: Partial<RulesByKey>) => defaultRulesSetCall(rulesStates(saved, drafts, HOST_BLOCK_MAX));
    // Typed, then put back (or only padded): nothing to save.
    expect(rulesStates(saved, { all: "A \n", chief: "C" }, HOST_BLOCK_MAX).dirty).toEqual([]);
    expect(rulesStates(noRules(), { worker: "  " }, HOST_BLOCK_MAX).dirty).toEqual([]);
    expect(call({ all: "B" })).toEqual({ call: "globalRulesSet", all: "B" });
    expect(call({ chief: "", counsel: " L " })).toEqual({ call: "globalRulesSet", roles: [{ role: "chief", text: "" }, { role: "counsel", text: "L" }] });
    expect(call({ consensusCoordinator: "Count." })).toEqual({ call: "globalRulesSet", consensus_coordinator: "Count." });
  });

  it("saves of a thread's rules every block, over the rules they were read as", () => {
    const saved = rulesByKey({ all: "A", roles: [{ role: "chief", text: "C" }], consensusCoordinator: "K" });
    expect(threadRulesSetCall(rulesStates(saved, { chief: "", tester: " T\n" }, HOST_BLOCK_MAX), "r7")).toEqual({
      call: "threadRulesSet",
      expected_revision: "r7",
      all: "A",
      roles: [{ role: "tester", text: "T" }],
      consensus_coordinator: "K",
    });
    // A thread with no rules has no revision to name.
    expect(threadRulesSetCall(rulesStates(noRules(), { all: "A" }, HOST_BLOCK_MAX), undefined)).toEqual({
      call: "threadRulesSet",
      expected_revision: null,
      all: "A",
      roles: [],
      consensus_coordinator: "",
    });
  });

  it("gives the host only the blocks that hold text, but for the one of all roles", () => {
    expect(rulesFrom(noRules())).toEqual({ all: "", roles: [] });
    const rules = { all: "", roles: [{ role: "video" as const, text: "V" }], consensusCoordinator: "K" };
    expect(rulesFrom(rulesByKey(rules))).toEqual(rules);
  });

  it("keeps the built-in instructions of the blocks that hold text, and none from a host that tells none", () => {
    expect(builtInByKey(undefined)).toEqual({});
    expect(builtInByKey(null)).toEqual({});
    expect(builtInByKey({ all: "", roles: [] })).toEqual({});
    const some = builtInByKey({
      all: "## Shared folder\n- One folder.\n",
      roles: [
        { role: "chief", text: "You are **@<name>**." },
        { role: "counsel", text: " \n\t" },
        // A role of a newer host, which this window has no block for.
        { role: "oracle" as never, text: "Foretell." },
      ],
    });
    // As given, not trimmed: it is shown, never saved.
    expect(some).toEqual({ all: "## Shared folder\n- One folder.\n", chief: "You are **@<name>**." });
    // Nothing for all roles, as the host holds it now: that block has none, the roles keep theirs.
    expect(builtInByKey({ all: "", roles: [{ role: "chief", text: "You are **@<name>**." }] })).toEqual({ chief: "You are **@<name>**." });
  });
});

// The approved wording, written out here a second time, so a change to either is a change to both.
const APPROVED = {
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
/** Marketing by the size of each block: a word changed there is meant to be changed here too. */
const MARKETING_BYTES: Record<Exclude<RuleKey, "consensusCoordinator">, number> = {
  all: 1642,
  chief: 969,
  counsel: 314,
  worker: 486,
  frontend: 305,
  architect: 244,
  reviewer: 340,
  tester: 117,
  designer: 224,
  video: 123,
};

describe("the presets", () => {
  it("are Software engineering, as approved character for character, and Marketing", () => {
    expect(RULE_PRESETS.map((one) => [one.id, one.name])).toEqual([["software", "Software engineering"], ["marketing", "Marketing"]]);
    // It has no text for the Consensus Coordinator, and so leaves that block as it is.
    expect(software.rules).toEqual(APPROVED);
    expect(utf8Bytes(APPROVED.all)).toBe(413);
  });

  it("name the ten non-coordinator blocks in Marketing with verified sizes, leaving Consensus Coordinator omitted", () => {
    const marketingKeys = KEYS.filter((key): key is Exclude<RuleKey, "consensusCoordinator"> => key !== "consensusCoordinator");
    expect(Object.fromEntries(marketingKeys.map((key) => [key, utf8Bytes(marketing.rules[key]!)]))).toEqual(MARKETING_BYTES);
    expect(Object.keys(marketing.rules).sort()).toEqual([...marketingKeys].sort());
    expect(marketing.rules.consensusCoordinator).toBeUndefined();
    expect(utf8Bytes(marketing.rules.all!) + utf8Bytes(marketing.rules.chief!)).toBe(2611);
    expect(marketing.rules.all).toContain("- This thread is marketing work: articles, posts, pages, emails and visuals.");
    expect(marketing.rules.all).toContain("Publish, post, send, schedule, sign up or pay only when the user asked for that very action.");
    expect(marketing.rules.worker).toContain("(default `content/`)");
  });

  it("switch cleanly between Software engineering and Marketing with no stale blocks left behind", () => {
    const applyAll = (base: RulesByKey, preset: typeof software): RulesByKey => {
      const changes = presetDiff(base, {}, preset);
      return { ...base, ...stagedDrafts(base, {}, changes) };
    };
    const sw = applyAll(noRules(), software);
    const mkt = applyAll(sw, marketing);
    expect(mkt).toEqual(on(marketing));
    expect(rulesWords(mkt)).toBe("Marketing");
    const backToSw = applyAll(mkt, software);
    expect(backToSw).toEqual(on(software));
    expect(rulesWords(backToSw)).toBe("Software engineering");
    // Consensus Coordinator text set by the user stays intact across both switches.
    const withCoordinator = applyAll(rulesByKey({ all: "", roles: [], consensusCoordinator: "Count." }), marketing);
    expect(withCoordinator.consensusCoordinator).toBe("Count.");
    expect(applyAll(withCoordinator, software).consensusCoordinator).toBe("Count.");
  });

  it.each(RULE_PRESETS)("hold in $name only text the host keeps as it is, within its limit", ({ rules }) => {
    for (const text of Object.values(rules)) {
      expect(normalizeRules(text)).toBe(text);
      expect(utf8Bytes(text)).toBeLessThanOrEqual(HOST_BLOCK_MAX);
    }
  });
});

describe("what a preset would change", () => {
  it("is every block it names whose text differs: filled, replaced or cleared", () => {
    const fresh = presetDiff(noRules(), {}, software);
    expect(fresh.every((one) => one.kind === "fill" && one.before === "")).toBe(true);
    // Worker is to be empty, and is.
    expect(fresh.map((one) => one.key)).toEqual(KEYS.filter((key) => key !== "worker" && key !== "consensusCoordinator"));

    const saved = rulesByKey({ all: APPROVED.all, roles: [{ role: "chief", text: "C" }, { role: "worker", text: "W" }], consensusCoordinator: "K" });
    // Padding alone is no difference; a draft of spaces is an empty block; a typed draft is what is lost.
    const changes = presetDiff(saved, { all: `${APPROVED.all}  \n`, tester: "  \n", designer: "D, typed" }, software);
    expect(keysOf(changes, "replace")).toEqual(["chief", "designer"]);
    expect(keysOf(changes, "clear")).toEqual(["worker"]);
    expect(keysOf(changes, "fill")).toEqual(["counsel", "frontend", "architect", "reviewer", "tester", "video"]);
    expect(changes.find((one) => one.key === "designer")).toEqual({ key: "designer", before: "D, typed", after: APPROVED.designer, kind: "replace" });
    // Marketing omits the Consensus Coordinator's block, leaving it as it is (matching Software engineering).
    expect(keysOf(presetDiff(saved, {}, marketing), "clear")).toEqual([]);
  });

  it("is staged as drafts, with none for a block that is back as saved", () => {
    const saved = on(software);
    const changes = presetDiff(saved, { chief: "Typed.", worker: "Typed too." }, software);
    expect(changes.map((one) => one.key)).toEqual(["chief", "worker"]);
    expect(stagedDrafts(saved, { chief: "Typed.", worker: "Typed too." }, changes)).toEqual({});
    // A draft it says nothing of stays.
    expect(stagedDrafts(noRules(), { consensusCoordinator: "K" }, presetDiff(noRules(), {}, software))).toEqual({
      ...Object.fromEntries(Object.entries(APPROVED).filter(([, text]) => text !== "")),
      consensusCoordinator: "K",
    });
  });
});

describe("what the rules are called, by their text alone", () => {
  it.each<[string, RulesByKey]>([
    ["No rules", noRules()],
    ["Software engineering", on(software)],
    ["Marketing", on(marketing)],
    ["Marketing, 1 block changed", on(marketing, { chief: "Mine." })],
    ["Marketing, 2 blocks changed", on(marketing, { chief: "", worker: "W" })],
    // Both presets omit the Consensus Coordinator: its rules do not count against either.
    ["Marketing", on(marketing, { consensusCoordinator: "K" })],
    // Its Worker block is to be empty: text there is a change like any other.
    ["Software engineering, 1 block changed", on(software, { worker: "W" })],
    ["Software engineering", on(software, { consensusCoordinator: "K" })],
    ["Custom", rulesByKey({ all: "Mine.", roles: [] })],
  ])("%s", (words, rules) => {
    expect(rulesWords(rules)).toBe(words);
  });

  it("is no preset once more of it was changed than kept", () => {
    const rules = on(marketing);
    const filled = KEYS.filter((key) => rules[key] !== "");
    const without = (count: number) => ({ ...rules, ...Object.fromEntries(filled.slice(0, count).map((key: RuleKey) => [key, `Mine, for ${key}.`])) });
    expect(presetMatch(without(4))).toMatchObject({ preset: { id: "marketing" }, changed: 4 });
    expect(presetMatch(without(5))).toBeNull();
  });
});

describe("two texts line by line", () => {
  const marks = (lines: ReturnType<typeof lineDiff>["before"]) => lines.map(({ text, changed }) => `${changed ? "*" : " "}${text}`);

  it("marks the lines that went and the ones that came, and none both hold in order", () => {
    const { before, after } = lineDiff("a\nb\nc\nd", "a\nx\nc\nd\ny");
    expect(marks(before)).toEqual([" a", "*b", " c", " d"]);
    expect(marks(after)).toEqual([" a", "*x", " c", " d", "*y"]);
  });

  it("has no line for an empty text", () => {
    expect(lineDiff("", "a")).toEqual({ before: [], after: [{ text: "a", changed: true }] });
    expect(lineDiff("a", "")).toEqual({ before: [{ text: "a", changed: true }], after: [] });
  });
});
