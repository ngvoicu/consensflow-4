import { describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardReply } from "../bindings/BoardReply";
import type { HostRequest } from "../bindings/HostRequest";
import { fixtureLink } from "./fixture";

/** The preview's projects as its list tells them: each thread's own name under its project's. */
async function shown(link: ReturnType<typeof fixtureLink>) {
  const reply = await asked(link, null, { call: "projectList" });
  if (reply.reply !== "projects") throw new Error(reply.reply);
  return Object.fromEntries(reply.projects.map((one) => [one.slug, `${one.workspace?.name} / ${one.name}`]));
}

async function asked(link: ReturnType<typeof fixtureLink>, project: string | null, call: BoardCall): Promise<BoardReply> {
  const answer = await link.request({ op: "board", member: null, project, session: null, call });
  if (answer.kind !== "board") throw new Error(JSON.stringify(answer));
  return answer.reply;
}

describe("the preview's threads", () => {
  it("starts one beside the thread it is asked of, forked only where asked, and none from an archived one", async () => {
    const link = fixtureLink();
    const plain = await asked(link, "ledger", { call: "projectThreadStart", name: "Year End", fork: false });
    expect(plain).toMatchObject({ reply: "projectStarted", project: { slug: "ledger-year-end", dir: "/Users/demo/projects/ledger", paused: false } });
    expect(plain.reply === "projectStarted" && "forkedFrom" in plain.project).toBe(false);
    const fork = await asked(link, "ledger", { call: "projectThreadStart", name: "Year End", fork: true });
    expect(fork).toMatchObject({ project: { slug: "ledger-year-end-2", forkedFrom: "ledger", workspace: { name: "ledger" } } });
    await expect(asked(link, "attic", { call: "projectThreadStart", name: "Boxes", fork: false })).rejects.toThrow(/attic is archived/);
  });

  it("renames one thread alone, or its project over all of them", async () => {
    const link = fixtureLink();
    await asked(link, "pantry-reminders", { call: "projectRename", name: "nudges" });
    expect(await shown(link)).toMatchObject({ pantry: "pantry / pantry", "pantry-reminders": "pantry / nudges" });
    expect(await asked(link, "pantry-reminders", { call: "projectRename", name: "larder", workspace: true })).toMatchObject({ was: "pantry" });
    expect(await shown(link)).toMatchObject({ pantry: "larder / larder", "pantry-reminders": "larder / nudges", ledger: "ledger / ledger" });
  });

  it("keeps a sole thread and its project independently named", async () => {
    const link = fixtureLink();
    expect(await asked(link, "ledger", { call: "projectRename", name: "accounts", workspace: false })).toMatchObject({ was: "ledger" });
    expect(await shown(link)).toMatchObject({ ledger: "ledger / accounts" });
    await asked(link, "ledger", { call: "projectRename", name: "reports" });
    expect(await shown(link)).toMatchObject({ ledger: "ledger / reports" });
    await asked(link, "ledger", { call: "projectRename", workspace: true, name: "finance" });
    expect(await shown(link)).toMatchObject({ ledger: "finance / reports" });
  });
});

describe("the preview's rules", () => {
  type Preview = ReturnType<typeof fixtureLink>;
  async function rulesOf(link: Preview, thread: string) {
    const reply = await asked(link, thread, { call: "threadRulesGet" });
    if (reply.reply !== "threadRules") throw new Error(reply.reply);
    return reply.settings;
  }
  const save = (all: string, expected_revision: string | null): BoardCall => ({ call: "threadRulesSet", expected_revision, all, roles: [], consensus_coordinator: "" });
  const NONE = { all: "", roles: [] };
  const MINE = { all: "Mine.", roles: [] };

  it("are each thread's own: a save changes one thread, and neither its sibling nor a rule set", async () => {
    const link = fixtureLink();
    const sets = await asked(link, null, { call: "ruleSetsList" });
    const { revision, rules } = await rulesOf(link, "pantry");
    expect(await asked(link, "pantry", save("Mine.", revision ?? null))).toMatchObject({ reply: "threadRules", settings: { rules: MINE }, notified: [] });
    expect((await rulesOf(link, "pantry")).rules).toEqual(MINE);
    expect((await rulesOf(link, "pantry-reminders")).rules).toEqual(rules);
    expect(await asked(link, null, { call: "ruleSetsList" })).toEqual(sets);
  });

  it("are saved only over the rules they were read as, none of them read as no revision", async () => {
    const link = fixtureLink();
    const { revision } = await rulesOf(link, "pantry");
    await asked(link, "pantry", save("", revision ?? null));
    expect((await rulesOf(link, "pantry")).revision).toBeUndefined();
    await expect(asked(link, "pantry", save("Late.", revision ?? null))).rejects.toThrow(/changed since you opened them/);
    expect((await rulesOf(link, "pantry")).rules.all).toBe("");
    await asked(link, "pantry", save("In time.", null));
    expect((await rulesOf(link, "pantry")).rules.all).toBe("In time.");
  });

  it("begin a project as given, else with none, and a thread as given, else as its source's", async () => {
    const link = fixtureLink();
    const start = (dir: string, rules?: typeof MINE) => asked(link, null, { call: "projectStart", dir, name: null, members: [], ...(rules ? { rules } : {}) });
    await start("/work/given", MINE);
    expect((await rulesOf(link, "given")).rules).toEqual(MINE);
    await start("/work/plain");
    expect((await rulesOf(link, "plain")).rules).toEqual(NONE);

    await asked(link, "given", { call: "projectThreadStart", name: "same", fork: false });
    expect((await rulesOf(link, "given-same")).rules).toEqual(MINE);
    await asked(link, "given", { call: "projectThreadStart", name: "bare", fork: false, rules: NONE });
    expect((await rulesOf(link, "given-bare")).rules).toEqual(NONE);
    await asked(link, "given-bare", { call: "projectThreadStart", name: "copy", fork: true });
    expect((await rulesOf(link, "given-copy")).rules).toEqual(NONE);
    await expect(asked(link, "given", { call: "projectThreadStart", name: "both", fork: true, rules: NONE })).rejects.toThrow(/a fork has the rules/);
  });

  it("keep the person's own rule sets beside the two that are never changed", async () => {
    const link = fixtureLink();
    const put = (name: string, id: string | null = null, expected_revision: string | null = null) => asked(link, null, { call: "ruleSetSave", id, expected_revision, name, rules: MINE });
    const made = await put(" House ");
    if (made.reply !== "ruleSetSaved") throw new Error(made.reply);
    const { id, revision = "" } = made.set;
    expect(made.set).toMatchObject({ name: "House", builtIn: false, rules: MINE });
    expect(made.sets.map((one) => [one.name, one.builtIn])).toEqual([["Software engineering", true], ["Marketing", true], ["House", false]]);

    await expect(put("house")).rejects.toThrow(/there is a rule set called .*house.* already/);
    await expect(put("No rules")).rejects.toThrow("says that a thread has no rules");
    await expect(put(" ")).rejects.toThrow("a rule set's name is some text");
    await expect(put("Mine", "software", "r")).rejects.toThrow("Software engineering comes with ConsensFlow and stays as it is");
    await expect(asked(link, null, { call: "ruleSetDelete", id: "marketing", expected_revision: "r" })).rejects.toThrow("Marketing comes with ConsensFlow and stays as it is");

    expect(await put("Berlin", id, revision)).toMatchObject({ set: { id, name: "Berlin" } });
    await expect(put("Late", id, revision)).rejects.toThrow("this rule set was changed since you opened it");
    await expect(asked(link, null, { call: "ruleSetDelete", id, expected_revision: revision })).rejects.toThrow("this rule set was changed since you opened it");
    const now = await asked(link, null, { call: "ruleSetsList" });
    const last = now.reply === "ruleSets" ? now.sets.at(-1)?.revision : undefined;
    expect(await asked(link, null, { call: "ruleSetDelete", id, expected_revision: last ?? "" })).toMatchObject({ reply: "ruleSetDeleted", id, sets: [{ id: "software" }, { id: "marketing" }] });
    await expect(put("Berlin", id, revision)).rejects.toThrow("this rule set is not there any more");
  });
});

describe("the preview's usage", () => {
  it("measures its accounts, and stops new work at a threshold the person sets, telling every listener", async () => {
    const link = fixtureLink();
    const told: string[] = [];
    link.onEvent((event) => told.push(event.event));
    const read = async (request: HostRequest) => {
      const answer = await link.request(request);
      if (answer.kind !== "quotaStatus") throw new Error(JSON.stringify(answer));
      return answer.view;
    };
    const before = await read({ op: "quotaStatusGet" });
    expect(before.sources.map(({ harness, atThreshold }) => [harness, atThreshold])).toEqual([["claude", false], ["codex", false]]);
    expect(before.capabilities).toHaveLength(7);

    const scope_key = before.sources[0]!.scopeKey;
    const set = await read({ op: "quotaThresholdSet", scope_key, enabled: true, threshold_pct: 80 });
    expect(set.sources.map((one) => one.atThreshold)).toEqual([true, false]);
    expect((await read({ op: "quotaRefresh", scope_key })).sources[0]?.threshold).toEqual({ scopeKey: scope_key, enabled: true, thresholdPct: 80 });
    expect(told).toEqual(["quotaChanged"]);
  });
});

describe("the preview's Consensus search", () => {
  it("finds its Group's rounds by word or number, the last first, and none in another project", async () => {
    const link = fixtureLink();
    await asked(link, "pantry", { call: "memberAdd", name: "coordinator", role: "counsel", tier: null, harness: "claude", model: null, effort: null, read: null, args: [], is_consensus_coordinator: true });
    await asked(link, "pantry", { call: "memberConsensusSet", name: "counsel", in_consensus: true });
    const found = async (project: string, query?: string) => {
      const reply = await asked(link, project, { call: "consensusSearch", limit: 20, ...(query === undefined ? {} : { query }) });
      if (reply.reply !== "consensusSearch") throw new Error(reply.reply);
      return reply.rounds.map((round) => round.number);
    };
    expect(await found("pantry")).toEqual([3, 2, 1]);
    expect(await found("pantry", "Local QUEUE")).toEqual([1]);
    expect(await found("pantry", "#2")).toEqual([2]);
    expect(await found("ledger")).toEqual([]);
  });
});
