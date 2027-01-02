// The made-up board of the preview: its project, team and tasks, and what its Consensus Group asked.

import type { BoardView } from "../bindings/BoardView";
import type { ConsensusRoundSummary } from "../bindings/ConsensusRoundSummary";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import { repliesOf } from "../app/consensus";

/** What the made-up host refuses, as the host itself says it. */
export const refused = (message: string): HostResponse => ({ kind: "error", code: "refused", message });

const AT = Date.UTC(2026, 11, 8, 9, 0);
/** So many minutes into the made-up board's morning: when what is kept on it was written. */
export const minute = (n: number) => AT + n * 60_000;

/** A made-up Counsel at its terminal: three of them stack in the Counsel column. */
const counsel = (name: string, harness: string, model: string): MemberView => {
  const paneId = `pane-${name}`;
  return { name, role: "counsel", harness, model, effort: null, modelName: null, args: [], paneId, running: true, status: { state: "idle" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, tier: null, terminals: [{ task: null, paneId, running: true, status: { state: "idle" }, held: null }] };
};

/** So many minutes before the preview opened: when a made-up task came to its state, so its card tells an age. */
const minutesAgo = (minutes: number) => Date.now() - minutes * 60_000;

/** The made-up board, for a test to look at too: its team holds each slot once. */
export const FIXTURE_BOARD: BoardView = {
  project: { slug: "pantry", name: "pantry", dir: "/Users/demo/projects/pantry", description: "the household app", paused: false, workspace: { id: 1, name: "pantry" }, storeId: 1 },
  change: 1,
  unreadForYou: 1,
  defaultTeamDiffering: [],
  members: [
    { name: "chief", role: "chief", harness: "claude", model: "opus", effort: null, modelName: null, args: [], paneId: "pane-chief", running: true, status: { state: "working", msg: "Reading board inbox" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, tier: null, terminals: [{ task: null, paneId: "pane-chief", running: true, status: { state: "working", msg: "Reading board inbox" }, held: null }] },
    counsel("counsel", "claude", "opus"),
    counsel("counsel2", "codex", "gpt-5.6-luna"),
    counsel("counsel3", "pi", "openai/gpt-5.6-luna"),
    { name: "w1", role: "worker", harness: "codex", model: "gpt-5.6-luna", effort: null, modelName: null, args: [], paneId: "pane-w1", running: true, status: { state: "blocked", kind: "permission", msg: "approve Bash: npm test" }, unread: 1, held: "it waits for an answer in its terminal", stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, tier: "complex", terminals: [{ task: "T-4", paneId: "pane-w1", running: true, status: { state: "blocked", kind: "permission", msg: "approve Bash: npm test" }, held: "it waits for an answer in its terminal" }] },
    { name: "w2", role: "worker", harness: "pi", model: "openai/gpt-5.6-luna", effort: null, modelName: null, args: [], paneId: "pane-w2", running: true, status: { state: "done" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: true, note: null, availability: { state: "available" as const }, tier: "standard", terminals: [{ task: "T-5", paneId: "pane-w2", running: true, status: { state: "done" }, held: null }] },
    { name: "w3", role: "worker", harness: "devin", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, off: "ready", stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: true, note: null, availability: { state: "available" as const }, tier: "light", terminals: [] },
    // Hired as an Advisor before Architect and Advisor were one role: an Architect / Advisor like any other.
    { name: "ar1", role: "architect", storedRole: "advisor", harness: "claude", model: "opus", effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, off: "ready", stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: true, note: null, availability: { state: "available" as const }, tier: "complex", terminals: [] },
  ],
  tasks: [
    { id: "T-7", title: "Expiry reminders by email", brief: "Send at 08:00 in each household's own time zone, the day before an item expires.", state: "backlog", assignee: null, result: null, changedAtMs: minutesAgo(3 * 24 * 60 + 130), routed: null },
    { id: "T-8", title: "Compare ways to sync lists offline", brief: "Weigh a local queue against a CRDT, and recommend one.", state: "lined", assignee: null, result: null, changedAtMs: minutesAgo(18), routed: { role: "architect", tier: "complex", asked: null } },
    { id: "T-6", title: "Store each household's time zone", brief: "Add households.time_zone (an IANA name) and fill it at sign-up.", state: "queued", assignee: "w3", result: null, changedAtMs: minutesAgo(47), routed: null },
    { id: "T-4", title: "Shopping list page: add, check off, clear done", brief: "The page beside the pantry page, against the list API.", state: "working", assignee: "w1", result: null, changedAtMs: minutesAgo(72), routed: null },
    { id: "T-5", title: "Quantities with decimals round to whole numbers", brief: "Find where the page formats quantities and fix it.", state: "done", assignee: "w2", result: "Formatting keeps one decimal; 3 tests added.", changedAtMs: minutesAgo(9), routed: null },
    { id: "T-2", title: "Shopping list API: add, check off, clear", brief: "", state: "finished", assignee: "w1", result: "64 tests pass.", changedAtMs: minutesAgo(26 * 60), routed: null },
  ],
};

/** A member of a project that is not at work: no terminal, for the reason the host gives. */
export const atRest = (member: MemberView, project: ProjectView): MemberView => ({
  ...member,
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  terminals: [],
  off: project.paused ? "paused" : "ready",
  held: project.archived ? "project is archived; restore with: cf4 project restore" : project.paused ? "project is paused; resume with: cf4 project resume" : null,
});

/**
 * The rounds a made-up Consensus Group has behind it once a Coordinator is on the team: one closed
 * with its synthesis, the active one with each state that waits for the person, and one noted.
 */
export function fixtureConsensus(members: readonly MemberView[]): ConsensusView | null {
  const [first, second, third] = members.filter((one) => one.role === "counsel" && !one.isConsensusCoordinator && one.inConsensus).map((one) => one.name);
  if (!first || !members.some((one) => one.isConsensusCoordinator)) {
    return null;
  }
  const group = [first, second, third].filter((name) => name !== undefined);
  return {
    rounds: [
      {
        number: 1,
        title: "Offline list sync",
        question: "Should shopping lists sync through a **local queue** or a CRDT?",
        context: "Two phones per household on average. Edits are add, check off and clear.",
        version: 1,
        state: "closed",
        followupCount: 0,
        openedAtMs: minute(20),
        synthesis: "**Recommendation: a local queue.**\n\n1. Adopted from all: edits commute except *clear*.\n2. Rejected: a CRDT costs a schema change for no case we have.\n\nParticipation 3 of 3. Agreement 2 of 3. The decision is yours.",
        createdAtMs: minute(0),
        updatedAtMs: minute(30),
        closedAtMs: minute(30),
        participants: group.map((member) => ({ member, role: "targeted", status: "answered", liveState: "answered", seenVersion: 1, answeredVersion: 1 })),
        entries: group.map((member, at) => ({
          member,
          kind: "position",
          version: 1,
          body: [
            "1. **Local queue.** Every edit but *clear* commutes, so replaying in order is enough.\n2. Verified in `lists/api.ts`: each item has a stable id.\n3. What would change my mind: shared editing of item text.",
            "1. Local queue, with a tombstone for *clear*.\n2. Assumption: clocks differ by minutes, not hours.",
            "1. A CRDT, for the day item notes become editable.\n2. The queue fails when two phones clear and add at once.",
          ][at] ?? "",
          createdAtMs: minute(10 + at),
        })),
      },
      {
        number: 2,
        title: "When expiry reminders go out",
        question: "Should reminders go out at **08:00 local time**, or at one fixed hour for everyone?",
        context: "Amended: households may span two time zones.",
        version: 2,
        state: "active",
        followupCount: 0,
        parent: 1,
        createdAtMs: minute(140),
        updatedAtMs: minute(150),
        participants: group.map((member, at) =>
          at === 0
            ? { member, role: "targeted", status: "answered", liveState: "answered", seenVersion: 2, answeredVersion: 1 }
            : at === 1
              ? { member, role: "targeted", status: "pending", liveState: "blocked", blockReason: "approve Bash: git log", seenVersion: 2 }
              : { member, role: "targeted", status: "waiting_for_owner", liveState: "waiting_for_owner", seenVersion: 1 },
        ),
        entries: [
          { member: first, kind: "position", version: 1, body: "1. 08:00 local. A fixed hour wakes half the users at night.\n2. Verified: `households.time_zone` exists since T-6.", createdAtMs: minute(145) },
          ...(third ? [{ member: third, kind: "clarification" as const, version: 1, body: "Whose zone counts when a household spans two?", createdAtMs: minute(147) }] : []),
        ],
      },
      {
        number: 3,
        title: "Photo storage",
        question: "Keep item photos on the device or upload them?",
        context: "",
        version: 1,
        state: "noted",
        followupCount: 0,
        createdAtMs: minute(151),
        updatedAtMs: minute(151),
        participants: [],
        entries: [],
      },
    ],
  };
}

/** The rounds of the made-up Consensus Group with every word of `query` in them, or of that number: the last first. */
export function findFixtureRounds(members: readonly MemberView[], query = ""): ConsensusRoundSummary[] {
  const words = query.toLowerCase().split(/\s+/);
  return (fixtureConsensus(members)?.rounds ?? [])
    .filter((round) => {
      const text = [round.title, round.question, round.context, round.synthesis, ...round.entries.map((entry) => entry.body)].join("\n").toLowerCase();
      return query.replace("#", "") === String(round.number) || words.every((word) => text.includes(word));
    })
    .map((round) => {
      const { number, title, state, version, createdAtMs, updatedAtMs } = round;
      return { number, title, state, version, createdAtMs, updatedAtMs, ...repliesOf(round), hasSynthesis: round.synthesis !== undefined };
    })
    .reverse();
}
