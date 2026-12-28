import { describe, expect, it } from "vitest";
import type { RuleSetView } from "../bindings/RuleSetView";
import { OFFERED_SETS } from "../host/fixtureRules";
import {
  builtInByKey,
  NO_RULES,
  normalizeRules,
  noRules,
  RULE_ENTRIES,
  type RuleKey,
  type RulesByKey,
  ruleSetDiff,
  ruleSetMatch,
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
const [software, marketing] = OFFERED_SETS;
/** The rules of a thread a rule set was put on, changed since in `over`. */
const on = (set: RuleSetView, over: Partial<RulesByKey> = {}): RulesByKey => ({ ...rulesByKey(set.rules), ...over });
const keysOf = (changes: ReturnType<typeof ruleSetDiff>, kind: string) => changes.filter((one) => one.kind === kind).map((one) => one.key);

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

  it("counts as edited only what the host would keep otherwise than it has it", () => {
    const saved = rulesByKey({ all: "A", roles: [{ role: "chief", text: "C" }] });
    const dirty = (drafts: Partial<RulesByKey>) => rulesStates(saved, drafts, HOST_BLOCK_MAX).dirty;
    // Typed, then put back (or only padded): nothing to save.
    expect(dirty({ all: "A \n", chief: "C", worker: "  " })).toEqual([]);
    expect(dirty({ consensusCoordinator: "Count.", all: "B", chief: "" })).toEqual(["all", "chief", "consensusCoordinator"]);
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

describe("what putting a rule set over the rules would change", () => {
  it("is every block whose text differs: filled, replaced or cleared", () => {
    const fresh = ruleSetDiff(noRules(), {}, software);
    expect(fresh.map((one) => one.key)).toEqual(["all", "chief", "architect", "reviewer", "tester"]);
    expect(fresh.every((one) => one.kind === "fill" && one.before === "")).toBe(true);

    const saved = rulesByKey({ all: software.rules.all, roles: [{ role: "chief", text: "C" }, { role: "worker", text: "W" }] });
    // Padding alone is no difference; a draft of spaces is an empty block; a typed draft is what is lost.
    const changes = ruleSetDiff(saved, { all: `${software.rules.all}  \n`, tester: "  \n", reviewer: "R, typed" }, software);
    expect(keysOf(changes, "replace")).toEqual(["chief", "reviewer"]);
    expect(keysOf(changes, "clear")).toEqual(["worker"]);
    expect(keysOf(changes, "fill")).toEqual(["architect", "tester"]);
    expect(changes.find((one) => one.key === "reviewer")).toEqual({ key: "reviewer", before: "R, typed", after: on(software).reviewer, kind: "replace" });
  });

  it("clears the Consensus Coordinator's block like any other, where a set has no text for it", () => {
    const saved = on(software, { consensusCoordinator: "Count." });
    for (const set of [software, marketing, NO_RULES]) {
      expect(ruleSetDiff(saved, {}, set)).toContainEqual({ key: "consensusCoordinator", before: "Count.", after: "", kind: "clear" });
    }
  });

  it("is every block that holds text, for no rules at all", () => {
    expect(ruleSetDiff(on(marketing), {}, NO_RULES).map((one) => [one.key, one.kind])).toEqual(["all", "chief", "worker", "reviewer", "designer"].map((key) => [key, "clear"]));
    expect(ruleSetDiff(noRules(), {}, NO_RULES)).toEqual([]);
  });

  it("is staged as drafts, with none for a block that is back as saved", () => {
    const saved = on(software);
    const drafts = { chief: "Typed.", worker: "Typed too." };
    const changes = ruleSetDiff(saved, drafts, software);
    expect(changes.map((one) => one.key)).toEqual(["chief", "worker"]);
    expect(stagedDrafts(saved, drafts, changes)).toEqual({});
  });

  it("leaves nothing of the one before, from set to set", () => {
    const put = (base: RulesByKey, set: RuleSetView): RulesByKey => ({ ...base, ...stagedDrafts(base, {}, ruleSetDiff(base, {}, set)) });
    const first = put(on(software, { consensusCoordinator: "Count.", video: "V" }), marketing);
    expect(first).toEqual(on(marketing));
    expect(put(first, software)).toEqual(on(software));
    expect(put(first, NO_RULES)).toEqual(noRules());
  });
});

describe("what the rules are called, by their text alone", () => {
  const house: RuleSetView = { id: "own-1", name: "House", builtIn: false, rules: { all: "Ours.", roles: [{ role: "chief", text: "C" }] } };
  const sets = [software, marketing, house];

  it.each<[string, RulesByKey]>([
    ["No rules", noRules()],
    ["Software engineering", on(software)],
    ["Marketing", on(marketing)],
    ["House", on(house)],
    ["Marketing, 1 block changed", on(marketing, { chief: "Mine." })],
    ["Marketing, 2 blocks changed", on(marketing, { chief: "", video: "V" })],
    // A block the set leaves empty is part of it: text there is a change like any other.
    ["Software engineering, 1 block changed", on(software, { consensusCoordinator: "K" })],
    ["Custom", rulesByKey({ all: "Mine.", roles: [] })],
  ])("%s", (words, rules) => {
    expect(rulesWords(rules, sets)).toBe(words);
  });

  it("names no set while none is known, but tells no rules all the same", () => {
    expect(rulesWords(on(software), null)).toBe("5 filled blocks");
    expect(rulesWords(noRules(), null)).toBe("No rules");
  });

  it("is no set once more of it was changed than kept", () => {
    const rules = on(marketing);
    const filled = KEYS.filter((key) => rules[key] !== "");
    const without = (count: number) => ({ ...rules, ...Object.fromEntries(filled.slice(0, count).map((key: RuleKey) => [key, `Mine, for ${key}.`])) });
    expect(ruleSetMatch(without(2), sets)).toEqual({ set: marketing, changed: 2 });
    expect(ruleSetMatch(without(3), sets)).toBeNull();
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
