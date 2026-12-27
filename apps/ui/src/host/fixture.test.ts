import { describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardReply } from "../bindings/BoardReply";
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
