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
  /** A thread's rules, or the Default rules where none is named. */
  async function rulesOf(link: ReturnType<typeof fixtureLink>, thread: string | null) {
    const reply = await asked(link, thread, { call: thread === null ? "globalRulesGet" : "threadRulesGet" });
    if (reply.reply !== "globalRules") throw new Error(reply.reply);
    return reply.settings;
  }
  const save = (all: string, expected_revision: string | null): BoardCall => ({ call: "threadRulesSet", expected_revision, all, roles: [], consensus_coordinator: "" });

  it("are each thread's own: a save changes one thread, and neither its sibling nor the Default rules", async () => {
    const link = fixtureLink();
    const before = await rulesOf(link, null);
    const { revision } = await rulesOf(link, "pantry");
    expect(await asked(link, "pantry", save("Mine.", revision ?? null))).toMatchObject({ reply: "globalRules", settings: { rules: { all: "Mine.", roles: [] } }, notified: [] });
    expect((await rulesOf(link, "pantry")).rules).toEqual({ all: "Mine.", roles: [] });
    expect((await rulesOf(link, "pantry-reminders")).rules).toEqual(before.rules);
    expect(await rulesOf(link, null)).toEqual(before);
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

  it("begin a thread as given, else as the Default rules then are, and a fork as its source's", async () => {
    const link = fixtureLink();
    await asked(link, null, { call: "globalRulesSet", all: "New default.", roles: [{ role: "worker", text: "" }] });
    const defaults = (await rulesOf(link, null)).rules;
    expect(defaults).toMatchObject({ all: "New default.", roles: [{ role: "architect" }] });
    // A template: the threads there keep theirs.
    expect((await rulesOf(link, "ledger")).rules.all).toBe("- Favor simplicity, clarity and maintainability.");

    await asked(link, "ledger", { call: "projectThreadStart", name: "plain", fork: false });
    expect((await rulesOf(link, "ledger-plain")).rules).toEqual(defaults);
    const none = { all: "", roles: [] };
    await asked(link, "ledger", { call: "projectThreadStart", name: "bare", fork: false, rules: none });
    expect((await rulesOf(link, "ledger-bare")).rules).toEqual(none);
    await asked(link, "ledger-bare", { call: "projectThreadStart", name: "copy", fork: true });
    expect((await rulesOf(link, "ledger-copy")).rules).toEqual(none);
    await expect(asked(link, "ledger", { call: "projectThreadStart", name: "both", fork: true, rules: none })).rejects.toThrow(/a fork has the rules/);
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
    expect(before.capabilities).toHaveLength(6);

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
