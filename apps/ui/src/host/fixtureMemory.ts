// The made-up projects' memory: what the board remembers to start with, and what the preview saves and withdraws since.

import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemoryRecordView } from "../bindings/MemoryRecordView";
import type { MemorySearchHit } from "../bindings/MemorySearchHit";
import type { ProjectView } from "../bindings/ProjectView";
import { FIXTURE_BOARD, minute, refused } from "./fixtureBoard";

/** What every made-up memory entry says of itself unless it says otherwise: saved by a team member at a task's finish. */
const REMEMBERED = { origin: "finish", scope: "task", basis: "observed", limitation: "none_stated" } as const;

/**
 * The made-up board's memory, oldest first: current entries of each kind, and three no longer
 * current (one superseded, one withdrawn, one of a cancelled task) that show with history only.
 */
const MEMORY: MemoryRecordView[] = [
  { ...REMEMBERED, handle: "M-1", author: "chief", authorRole: "chief", createdAtMs: minute(20), origin: "save", scope: "project", basis: "reported", kind: "decision", topic: "choice", summary: "Reminders go out by email only.", supersededBy: "M-7", supersededByAuthor: "you", supersededByRole: "person" },
  { ...REMEMBERED, handle: "M-2", author: "w1", authorRole: "worker", createdAtMs: minute(49), sourceTaskId: "T-2", kind: "verification", topic: "test", verdict: "pass", summary: "Shopping list API: add, check off and clear each answer as the page expects; 64 tests pass on a clean database." },
  { ...REMEMBERED, handle: "M-3", author: "w2", authorRole: "worker", createdAtMs: minute(80), sourceTaskId: "T-5", limitation: "partial", kind: "attempt", topic: "change", attempt: "failed", summary: "Rounding quantities in the database instead of on the page: it lost the half units already saved, so it was rolled back." },
  { ...REMEMBERED, handle: "M-4", author: "w2", authorRole: "worker", createdAtMs: minute(97), sourceTaskId: "T-5", kind: "finding", topic: "risk", summary: "Quantities are formatted in two places, the pantry page and the weekly email. A fix to one does not reach the other." },
  { ...REMEMBERED, handle: "M-5", author: "w3", authorRole: "worker", createdAtMs: minute(104), sourceTaskId: "T-9", sourceCancelled: true, limitation: "sample", kind: "verification", topic: "test", verdict: "inconclusive", summary: "Import from the old spreadsheet: 9 of 12 sample rows came through; the other 3 have no unit." },
  { ...REMEMBERED, handle: "M-6", author: "w1", authorRole: "worker", createdAtMs: minute(118), sourceTaskId: "T-4", basis: "reported", limitation: "unknown", kind: "finding", topic: "gap", summary: "The shopping list has no order of its own.", withdrawnAtMs: minute(126), withdrawnByName: "chief", withdrawnByRole: "chief" },
  { ...REMEMBERED, handle: "M-7", author: "you", authorRole: "person", createdAtMs: minute(132), origin: "save", scope: "project", kind: "decision", topic: "choice", supersedes: "M-1", summary: "Reminders go out as a push notification first, and by email only where push is off." },
  { ...REMEMBERED, handle: "M-8", author: "chief", authorRole: "chief", createdAtMs: minute(141), origin: "save", scope: "project", basis: "reported", kind: "decision", topic: "requirement", summary: "Reminders are sent the evening before an item expires, in the household's own time zone, never on the day itself." },
];

/** The made-up host's memory search: the host's own filters and bounds, with the simplest match (any word of the query) and the newest first. */
export function fixtureMemorySearch(
  memory: readonly MemoryRecordView[],
  call: Extract<BoardCall, { call: "memorySearch" }>,
): { hits: MemorySearchHit[]; total_matched: number; truncated: boolean } {
  const terms = (call.query ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  const hits = memory
    .filter((record) => call.history || !(record.supersededBy || record.withdrawnAtMs !== undefined || record.sourceCancelled))
    .filter((record) => (call.kind === undefined || record.kind === call.kind) && (call.topic === undefined || record.topic === call.topic))
    .map((record) => {
      const words = [record.handle, record.kind, record.topic, record.author, record.sourceTaskId ?? "", record.summary ?? ""].join(" ").toLowerCase();
      return { record, matchedTerms: terms.filter((term) => words.includes(term)) };
    })
    .filter((hit) => terms.length === 0 || hit.matchedTerms.length > 0)
    .reverse();
  const limit = Math.min(call.limit ?? 5, 20);
  return { hits: hits.slice(0, limit), total_matched: hits.length, truncated: hits.length > limit };
}

/** A made-up entry as it is kept: with the thread it was saved in, which only the others are told. */
type Kept = MemoryRecordView & { savedIn: ProjectView };

export class FixtureMemory {
  /** By store: the threads that have the same one read and change the same entries. */
  private memories = new Map([[FIXTURE_BOARD.project.storeId, MEMORY.map((one): Kept => ({ ...one, savedIn: FIXTURE_BOARD.project }))]]);

  /** `project`: the one asked of, where the made-up host has it. An archived project's memory is only read. */
  answer(call: Extract<BoardCall, { call: "memorySearch" | "memorySave" | "memoryWithdraw" }>, project: ProjectView | undefined): HostResponse {
    if (!project) return refused("no such project");
    const memory = this.memories.get(project.storeId) ?? [];
    this.memories.set(project.storeId, memory);
    if (call.call === "memorySearch") {
      const read = memory.map(({ savedIn, ...one }) => (savedIn.slug === project.slug ? one : { ...one, originThread: savedIn.name }));
      return { kind: "board", reply: { reply: "memorySearch", ...fixtureMemorySearch(read, call) } };
    }
    return project.archived
      ? refused("this project is archived: memory cannot be changed while a project is archived")
      : this.change(memory, call, project);
  }

  /** Saves or withdraws a made-up memory entry as the host does, the person's own each time. */
  private change(memory: Kept[], call: Extract<BoardCall, { call: "memorySave" | "memoryWithdraw" }>, savedIn: ProjectView): HostResponse {
    const current = (handle: string | undefined) => memory.find((one) => one.handle === handle && !one.supersededBy && one.withdrawnAtMs === undefined);
    const you = { name: "you", role: "person" };
    const now = Date.now();
    if (call.call === "memoryWithdraw") {
      const target = current(call.handle);
      if (!target) return refused("cannot withdraw the specified memory record");
      const withdrawn = { withdrawnAtMs: now, withdrawnByName: you.name, withdrawnByRole: you.role };
      Object.assign(target, withdrawn);
      return { kind: "board", reply: { reply: "memoryWithdrawn", withdrawn: { handle: target.handle, ...withdrawn } } };
    }
    const { call: _, task_id: __, supersedes, ...fields } = call;
    const superseded = current(supersedes);
    if (supersedes && !superseded) return refused("cannot supersede the specified memory record");
    const saved: Kept = {
      ...REMEMBERED,
      basis: "reported",
      limitation: "unknown",
      ...fields,
      handle: `M-${memory.length + 1}`,
      author: you.name,
      authorRole: you.role,
      createdAtMs: now,
      origin: "save",
      scope: "project",
      ...(supersedes ? { supersedes } : {}),
      savedIn,
    };
    if (superseded) Object.assign(superseded, { supersededBy: saved.handle, supersededByAuthor: you.name, supersededByRole: you.role });
    memory.push(saved);
    const { handle, origin, scope, kind, topic } = saved;
    return { kind: "board", reply: { reply: "memorySaved", saved: { handle, origin, scope, kind, topic, ...(supersedes ? { supersedes } : {}) } } };
  }
}
