// A stand-in for the host, for looking at the screens in a plain browser with no host and
// no harness. Nothing here is real: the board is made up, and the terminals show what a
// harness wrote in one recorded task. The window says so in its top bar.

import type { ConsensusView } from "../bindings/ConsensusView";
import type { DefaultCounsel } from "../bindings/DefaultCounsel";
import type { BoardView } from "../bindings/BoardView";
import type { BrowserAuthSessionView } from "../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../bindings/BrowserLoginRequestView";
import type { BrowserRuntimeStatusView } from "../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../bindings/CapabilityKind";
import type { DesktopLeaseHolder } from "../bindings/DesktopLeaseHolder";
import type { DesktopLeaseSnapshot } from "../bindings/DesktopLeaseSnapshot";
import type { DesktopReadinessView } from "../bindings/DesktopReadinessView";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { HarnessCapabilityRow } from "../bindings/HarnessCapabilityRow";
import type { HarnessNativeSource } from "../bindings/HarnessNativeSource";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { BoardCall } from "../bindings/BoardCall";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { MemoryRecordView } from "../bindings/MemoryRecordView";
import type { MemorySearchHit } from "../bindings/MemorySearchHit";
import type { MessageView } from "../bindings/MessageView";
import type { ProjectView } from "../bindings/ProjectView";
import type { TeamSlot } from "../bindings/TeamSlot";
import type { Tier } from "../bindings/Tier";
import { memberSignature } from "../app/defaultTeam";
import { NAME_PREFIX, nextName, SLOT_ROLES, slotRoleOf, TIERS } from "../app/projectForms";
import claudeUrl from "../terminal/replays/claude.bin?url";
import codexUrl from "../terminal/replays/codex.bin?url";
import piUrl from "../terminal/replays/pi.bin?url";
import { toBase64 } from "./bridge";
import { FixtureRoutines } from "./fixtureRoutines";
import type { Link, LinkState } from "./link";

const RECORDINGS: Record<string, string> = {
  "pane-chief": claudeUrl,
  "pane-w1": codexUrl,
  "pane-w2": piUrl,
  "pane-counsel": claudeUrl,
  "pane-counsel2": codexUrl,
  "pane-counsel3": piUrl,
};

/** A made-up Counsel at its terminal: three of them stack in the Counsel column. */
const counsel = (name: string, harness: string, model: string): MemberView => {
  const paneId = `pane-${name}`;
  return { name, role: "counsel", harness, model, effort: null, modelName: null, args: [], paneId, running: true, status: { state: "idle" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, tier: null, terminals: [{ task: null, paneId, running: true, status: { state: "idle" }, held: null }] };
};

/** So many minutes before the preview opened: when a made-up task came to its state, so its card tells an age. */
const minutesAgo = (minutes: number) => Date.now() - minutes * 60_000;

const BOARD: BoardView = {
  project: { slug: "pantry", name: "pantry", dir: "/Users/demo/projects/pantry", description: "the household app", paused: false, workspace: { id: 1, name: "pantry" } },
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
/** The made-up board, for a test to look at: its team holds each slot once. */
export const FIXTURE_BOARD = BOARD;

const AT = Date.UTC(2026, 11, 8, 9, 0);
const minute = (n: number) => AT + n * 60_000;

/** The Chief's question waiting in your inbox: the one message unread for you. */
const ASKED_YOU: MessageView = { id: "m-11", from: "chief", fromRole: "chief", to: "you", taskId: "T-6", kind: "question", body: "Should reminders go out at 08:00 local time, or at one fixed hour for everyone?", replyTo: null, createdAtMs: minute(140) };

/**
 * Every message on the made-up board, oldest first, as `logPage` tells them: read ones, a question
 * and its answer, one waiting for your approval, one declined, and the two unread the board counts
 * (yours, and w1's, noted as not having reached its terminal).
 */
const LOG: MessageView[] = [
  { id: "m-1", from: "chief", fromRole: "chief", to: "w1", taskId: "T-2", kind: "task", body: "Shopping list API: add, check off, clear. Keep the routes beside the pantry ones.", replyTo: null, createdAtMs: minute(0), readAtMs: minute(1) },
  { id: "m-2", from: "w1", fromRole: "worker", to: "chief", taskId: "T-2", kind: "result", body: "Done: three routes, 64 tests pass.", replyTo: null, createdAtMs: minute(48), readAtMs: minute(49) },
  { id: "m-3", from: "chief", fromRole: "chief", to: "w2", taskId: "T-5", kind: "task", body: "Quantities with decimals round to whole numbers: find where the page formats them and fix it.", replyTo: null, createdAtMs: minute(52), readAtMs: minute(52) },
  { id: "m-4", from: "chief", fromRole: "chief", to: "w1", taskId: "T-4", kind: "task", body: "Shopping list page: add, check off, clear done, against the list API.", replyTo: null, createdAtMs: minute(55), readAtMs: minute(56) },
  { id: "m-5", from: "w1", fromRole: "worker", to: "chief", taskId: "T-4", kind: "question", body: "Should \"Clear done\" ask before it clears?", replyTo: null, createdAtMs: minute(71), readAtMs: minute(72) },
  { id: "m-6", from: "chief", fromRole: "chief", to: "w1", taskId: "T-4", kind: "answer", body: "No: clear at once, and offer Undo for a few seconds.", replyTo: "m-5", createdAtMs: minute(74), readAtMs: minute(75) },
  { id: "m-7", from: "w2", fromRole: "worker", to: "chief", taskId: "T-5", kind: "result", body: "Formatting keeps one decimal; 3 tests added.", replyTo: null, createdAtMs: minute(96), readAtMs: minute(98) },
  { id: "m-8", from: "board", fromRole: null, to: "w1", taskId: "T-4", kind: "nudge", body: "Still on T-4? Say where it stands.", replyTo: null, createdAtMs: minute(110), withheld: "declined" },
  { id: "m-9", from: "chief", fromRole: "chief", to: "w3", taskId: "T-6", kind: "task", body: "Store each household's time zone: add households.time_zone (an IANA name) and fill it at sign-up.", replyTo: null, createdAtMs: minute(124), withheld: "pending" },
  { id: "m-10", from: "w1", fromRole: "worker", to: "chief", taskId: "T-4", kind: "note", body: "The page is up; checking off works. Running the tests next.", replyTo: null, createdAtMs: minute(131), readAtMs: minute(133) },
  ASKED_YOU,
  { id: "m-12", from: "you", fromRole: null, to: "w1", taskId: "T-4", kind: "note", body: "Use the pantry page's buttons on this page too.", replyTo: null, createdAtMs: minute(146), unreached: true },
];

/** The host's own bounds on a page of the log: none or 0 asks for 200, and no page is over 500. */
const LOG_PAGE_DEFAULT = 200;
const LOG_PAGE_MOST = 500;
const messageNumber = (id: string) => Number(/^m-(\d+)$/.exec(id)?.[1] ?? Number.NaN);

/**
 * One page of {@link LOG} as the host reads it: the task's messages only when one is named,
 * those before `before_id` only when it is given, the latest `limit` of them oldest first, and
 * whether older ones are left.
 */
export function fixtureLogPage(call: { task_id?: string; before_id?: string; limit?: number }): { messages: MessageView[]; has_more: boolean } {
  const want = call.limit === undefined || call.limit === 0 ? LOG_PAGE_DEFAULT : Math.min(call.limit, LOG_PAGE_MOST);
  const before = call.before_id === undefined ? Number.POSITIVE_INFINITY : messageNumber(call.before_id);
  const candidates = LOG.filter((message) => (call.task_id === undefined || message.taskId === call.task_id) && messageNumber(message.id) < before);
  return { messages: candidates.slice(Math.max(0, candidates.length - want)), has_more: candidates.length > want };
}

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

/**
 * The made-up projects, as the list on the left groups them: the board's own, a fork of it and one
 * more at work, one only paused, one closed, one archived. Close, Resume, Archive and Restore in the
 * preview move them between the groups as the host does, and change nothing else.
 */
const PROJECTS: ProjectView[] = [
  BOARD.project,
  { slug: "pantry-reminders", name: "reminders", dir: "/Users/demo/projects/pantry", description: null, paused: false, workspace: { id: 1, name: "pantry" }, forkedFrom: "pantry" },
  { slug: "ledger", name: "ledger", dir: "/Users/demo/projects/ledger", description: null, paused: false, workspace: { id: 2, name: "ledger" } },
  { slug: "cellar", name: "cellar", dir: "/Users/demo/projects/cellar", description: "what is kept downstairs", paused: true, closed: true, workspace: { id: 3, name: "cellar" } },
  { slug: "orchard", name: "orchard", dir: "/Users/demo/projects/orchard", description: null, paused: true, workspace: { id: 4, name: "orchard" } },
  { slug: "attic", name: "attic", dir: "/Users/demo/projects/attic", description: null, paused: true, closed: true, archived: true, workspace: { id: 5, name: "attic" } },
];

/** The made-up global rules, as the host tells them: read in Settings, and never changed in the preview. */
const RULES_VIEW: GlobalRulesView = {
  rules: {
    all: "- Favor simplicity, clarity and maintainability.",
    roles: [
      { role: "worker", text: "Use meaningful names and straightforward control flow." },
      { role: "architect", text: "Compare at least two options, and say what each costs.\nDesign cohesive modules with clear boundaries." },
    ],
  },
  blockMaxBytes: 2500,
};

/**
 * The rounds a made-up Consensus Group has behind it once a Coordinator is on the team: one closed
 * with its synthesis, the active one with each state that waits for the person, and one noted.
 */
function fixtureConsensus(members: readonly MemberView[]): ConsensusView | null {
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

/** A newly hired or default-applied member on the made-up board. */
function fixtureMemberFromSpec(name: string, role: MemberRole, tier: Tier | null, spec: MemberSpec): MemberView {
  return {
    name,
    role,
    harness: spec.harness,
    model: spec.model,
    effort: spec.effort,
    modelName: spec.model,
    args: [...spec.args],
    paneId: null,
    running: false,
    status: null,
    unread: 0,
    held: null,
    off: "ready",
    stopped: false,
    startedOn: null,
    restartsAtRest: false,
    isConsensusCoordinator: spec.isConsensusCoordinator ?? false,
    inConsensus: spec.inConsensus ?? false,
    switchingTo: null,
    atRest: true,
    note: null,
    availability: { state: "available" },
    tier,
    terminals: [],
  };
}

/** A member of a project that is not at work: no terminal, for the reason the host gives. */
const atRest = (member: MemberView, project: ProjectView): MemberView => ({
  ...member,
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  terminals: [],
  off: project.paused ? "paused" : "ready",
  held: project.archived ? "project is archived; restore with: cf4 project restore" : project.paused ? "project is paused; resume with: cf4 project resume" : null,
});

const NO_PROJECT: HostResponse = { kind: "error", code: "refused", message: "no such project" };

/** What ConsensFlow's browser runtime is pinned to on the made-up host. */
const PLAYWRIGHT_VERSION = "1.66.0";
const CHROMIUM_REVISION = "1259";
/** How long the made-up install takes: long enough for its progress to be seen. */
export const FIXTURE_PROVISION_MS = 1800;
/** The browser signed-in sessions run in on the made-up host: a vendor's own, as where Chrome is installed, in the host's words for it. */
const PERSISTENT_BROWSER = {
  persistentBrowserKind: "vendorSigned",
  persistentBrowserLabel: "Google Chrome",
  persistentBrowserNotice: "Using Google Chrome with ConsensFlow's isolated host profile directory (never touches personal browser profiles).",
} as const;

/**
 * ConsensFlow's desktop control on the made-up host, as a Mac at its screen tells it: Accessibility
 * granted, Screen Recording not, which semantic control does not need.
 */
const COMPUTER_RUNTIME: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: true,
  engineName: "made-up engine",
  engineVersion: "0.0.0",
  semanticSupported: true,
  imageSupported: false,
  inputSupported: true,
  accessibilityGranted: true,
  screenRecordingGranted: false,
  responsibleApp: "ConsensFlow.app",
  evidenceLevel: "probe-only",
  relaunchRequired: false,
};
/** The same Mac with no desktop engine on it, in the host's words for that. */
const NO_DESKTOP_ENGINE: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: false,
  engineName: "none",
  semanticSupported: false,
  imageSupported: false,
  inputSupported: false,
  accessibilityGranted: true,
  screenRecordingGranted: false,
  responsibleApp: "ConsensFlow.app",
  evidenceLevel: "probe-only",
  relaunchRequired: false,
  reason: "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed or failed manifest verification.",
  remediation: "Install the CF4-reviewed agent-desktop runtime and matching manifest, then Run checks.",
};

/**
 * The six harnesses as the made-up host finds them: four installed, and which of the two
 * capabilities each has an integration of its own for. Codex's own two come as one plugin.
 */
const HARNESSES: ReadonlyArray<{
  id: string;
  name: string;
  installed: boolean;
  native: readonly CapabilityKind[];
  nativeSources?: Partial<Record<CapabilityKind, readonly HarnessNativeSource[]>>;
  coupled?: true;
}> = [
  {
    id: "claude",
    name: "Claude Code",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [{ name: "claude-in-chrome", kind: "builtInEnabledProject", configSource: "claudeProjectConfig", onSwitchToConsensflow: "autoDisabled" }],
      computerUse: [{ name: "computer-use", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
    },
  },
  {
    id: "codex",
    name: "Codex",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [
        { name: "chrome", kind: "plugin", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
        { name: "cua_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
      ],
      computerUse: [{ name: "cua_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" }],
    },
    coupled: true,
  },
  { id: "pi", name: "Pi", installed: true, native: [] },
  {
    id: "devin",
    name: "Devin",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [
        { name: "browser_preview", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" },
        { name: "playwright", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "devinConfigJson", onSwitchToConsensflow: "manualDisableRequired" },
      ],
      computerUse: [{ name: "computer", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
    },
  },
  { id: "muse", name: "Muse Code", installed: false, native: [] },
  { id: "agy", name: "Antigravity", installed: false, native: [] },
];
const CAPABILITY_KINDS: readonly CapabilityKind[] = ["browserUse", "computerUse"];
const MACHINE_LABEL = "demo (macos/aarch64)";
/** What the host notes of every harness's own integration. */
const NATIVE_NOTE = "Stop ends the terminal; it does not coordinate a harness's own tool.";

/** Two agents of two projects waiting for the same sign-in, merged into one request as the host merges them. */
const LOGIN_REQUEST: BrowserLoginRequestView = {
  id: "login-1",
  hostLabel: "demo",
  origin: "https://accounts.example.com",
  url: "https://accounts.example.com/signin?continue=billing",
  requesters: [
    { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal to read this week's price list." },
    { projectId: 2, projectSlug: "ledger", member: "w2", taskId: "T-9", reason: "Needs the billing dashboard to export invoices." },
  ],
  createdAtMs: Date.now(),
  expiresAtMs: Date.now() + 15 * 60_000,
};

/** The made-up host's identity: what it says in its Hello, and what every desktop control is pinned to. */
const HOST_ID = "made-up";
const BOOT_ID = "made-up";
type DesktopControl = Extract<HostRequest, { op: "desktopSuperviseArm" | "desktopSuperviseRenew" | "desktopLeaseForceStop" }>;
const leaseRefused = (message: string): HostResponse => ({ kind: "error", code: "lease-failed", message });

/** Canonical origin of an http(s) URL, or `undefined` when absent or invalid. */
function originOf(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  try {
    const parsed = new URL(raw);
    return parsed.origin === "null" ? undefined : parsed.origin;
  } catch {
    return undefined;
  }
}

/** How the made-up host starts where a test or a preview wants it otherwise than at rest. */
export interface FixtureSeed {
  /** What its Desktop Lease says from the start: another host on its desktop, say. */
  desktopLease?: Partial<DesktopLeaseSnapshot>;
  /** Its two choices, where they are not both Native. */
  capabilities?: Partial<Pick<HostCapabilitiesView["settings"], "browserUse" | "computerUse">>;
  /** ConsensFlow's browser runtime is on it from the start, and its checks have passed. */
  ready?: boolean;
  /** No desktop engine is on it. */
  noDesktopEngine?: boolean;
  /** Optional refusal returned for automatic `auto_restore: true` attempts so recovering/locked previews stay visible. */
  autoRestoreRefusal?: string;
  /** Agents waiting for the owner to sign in. */
  loginRequests?: BrowserLoginRequestView[];
}

/** An agent of the made-up project on the host's desktop, a task in hand. */
const DESKTOP_HOLDER: DesktopLeaseHolder = {
  hostId: HOST_ID,
  hostLabel: "demo",
  projectId: 1,
  projectSlug: "pantry",
  member: "w1",
  taskId: "T-4",
  actionMode: "semantic",
  acquiredAtMs: Date.now(),
  expiresAtMs: Date.now() + 60_000,
};
/** Computer Use set to ConsensFlow: its control is in the command bar. */
const COMPUTER_USE = { capabilities: { computerUse: "consensflow" } } as const;

/**
 * The made-up hosts a preview can be opened on, by `?preview=<name>`: the states worth looking
 * at that the plain one is some presses away from, or cannot come to.
 */
const PREVIEWS: Record<string, FixtureSeed> = {
  "capabilities-ready": { capabilities: { browserUse: "consensflow", computerUse: "consensflow" }, ready: true },
  "capabilities-codex-missing": { capabilities: { browserUse: "consensflow", computerUse: "consensflow" }, ready: true, noDesktopEngine: true },
  "capabilities-codex-mixed": { capabilities: { browserUse: "consensflow" }, ready: true },
  "login-request": { loginRequests: [LOGIN_REQUEST] },
  // The one Computer Use control in each thing it does, and the two states only a warning under the bar tells.
  "computer-use": COMPUTER_USE,
  "computer-use-on": { ...COMPUTER_USE, desktopLease: { enabled: true, armed: true } },
  "computer-use-recovering": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: false, detail: "supervision renewal deadline expired" },
    autoRestoreRefusal: "waiting for host connection",
  },
  "computer-use-locked": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: false, detail: "macOS desktop screen is locked; unlock the desktop before using Computer Use." },
    autoRestoreRefusal: "macOS desktop screen is locked; unlock the desktop before using Computer Use.",
  },
  "computer-use-active": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: true, state: "running", holder: DESKTOP_HOLDER, queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", taskId: "T-9", queuedAtMs: Date.now() }] },
  },
  "computer-use-external": {
    ...COMPUTER_USE,
    desktopLease: {
      state: "externalBusy",
      holder: { ...DESKTOP_HOLDER, hostId: "another", hostLabel: "Build Mac", projectSlug: "ledger", member: "w3", actionMode: "external", expiresAtMs: 0 },
      detail: "held by another host (Build Mac, pid 4411)",
    },
  },
  "computer-use-cleanup-failed": { ...COMPUTER_USE, desktopLease: { state: "cleanupFailed", cleanupPending: true, stopLatched: true, detail: "input was not released" } },
};

/** The preview the page was opened on. None where there is no page, as in a test. */
function previewSeed(): FixtureSeed {
  const name = typeof location === "undefined" ? null : new URLSearchParams(location.search).get("preview");
  return (name !== null && PREVIEWS[name]) || {};
}

class FixtureLink implements Link {
  private listeners = new Set<(event: HostEvent) => void>();
  private readonly connected: LinkState = {
    kind: "connected",
    hostVersion: "made up",
    since: 1,
    host: {
      hostId: HOST_ID,
      bootId: BOOT_ID,
      os: "macos",
      arch: "aarch64",
      hostname: "demo",
      homeDir: "/Users/demo",
      pathSep: "/",
      capabilities: [
        "project-archive",
        "global-rules",
        "host-capabilities",
        "browser-use",
        "computer-use",
        "native-specs",
        "continue-session-id",
        "routines",
        "routine-on-demand",
        "project-threads",
      ],
    },
  };
  private nextMessageSeq = LOG.length;
  /** Each made-up project's memory: the board's own to start with, and what the preview saves and withdraws since. */
  private memories = new Map([[BOARD.project.slug, MEMORY.map((one) => ({ ...one }))]]);
  private routines = new FixtureRoutines(BOARD.project.slug, () => this.changedOn(BOARD.project.slug));
  private projects = PROJECTS.map((one) => ({ ...one }));
  private boardMembers: MemberView[] = BOARD.members.map((one) => ({ ...one }));
  private defaultTeam: MemberSpec[] | null = null;
  private defaultTeamRevision = 0;
  private defaultCounsel: DefaultCounsel | null = null;
  private change = BOARD.change;
  /** The made-up host's two choices, kept as the host keeps them: a save changes the one it names. */
  private capabilities: HostCapabilitiesView["settings"];
  /** ConsensFlow's browser runtime is not on the made-up host until it is asked for. */
  private runtimeInstalled: boolean;
  private verifiedAtMs: number | undefined;
  private readonly computerRuntime: DesktopReadinessView;
  private readonly autoRestoreRefusal: string | undefined;
  private desktopLease: DesktopLeaseSnapshot;
  /** The host's one CF4 browser, and who waits for a sign-in in it. */
  private browserAuth: BrowserAuthSessionView;

  constructor(seed: FixtureSeed = {}) {
    this.capabilities = { browserUse: "native", computerUse: "native", revision: 0, ...seed.capabilities };
    this.runtimeInstalled = seed.ready === true;
    this.verifiedAtMs = seed.ready ? Date.now() : undefined;
    this.computerRuntime = seed.noDesktopEngine ? NO_DESKTOP_ENGINE : COMPUTER_RUNTIME;
    this.autoRestoreRefusal = seed.autoRestoreRefusal;
    const firstActiveLogin = seed.loginRequests?.find((one) => !one.openError);
    this.browserAuth = {
      state: firstActiveLogin ? "awaitingLogin" : "idle",
      ...PERSISTENT_BROWSER,
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: Date.now(),
      ...(seed.loginRequests?.length ? { pendingLoginRequests: seed.loginRequests } : {}),
      ...(firstActiveLogin ? { activeLoginOrigin: firstActiveLogin.origin } : {}),
    };
    const seeded = seed.desktopLease ?? {};
    this.desktopLease = {
      hostId: HOST_ID,
      bootId: BOOT_ID,
      controllerEpoch: 0,
      stateRevision: 0,
      state: "idle",
      enabled: seeded.enabled ?? Boolean(seeded.armed && !seeded.stopLatched && seeded.state !== "externalBusy" && !seeded.cleanupPending),
      armed: false,
      stopLatched: false,
      cleanupPending: false,
      holder: null,
      queue: [],
      ...seeded,
    };
  }

  /** The made-up host's capabilities as they now are: its choices, and whether its browser runtime is installed. */
  private capabilitiesView(): HostCapabilitiesView {
    const browserRuntime: BrowserRuntimeStatusView = {
      state: this.runtimeInstalled ? "ready" : "missingRuntime",
      canAutoProvision: !this.runtimeInstalled,
      pinnedPlaywrightVersion: PLAYWRIGHT_VERSION,
      expectedChromiumRevision: CHROMIUM_REVISION,
      ...(this.runtimeInstalled
        ? { installedPlaywrightVersion: PLAYWRIGHT_VERSION, installedChromiumRevision: CHROMIUM_REVISION }
        : { detail: "ConsensFlow's host-private browser runtime is not installed yet. Run setup from Host Settings to install it automatically." }),
      ...PERSISTENT_BROWSER,
      // The install ends with a disposable self-test.
      disposableVerified: this.runtimeInstalled,
    };
    return {
      settings: this.capabilities,
      rows: this.capabilityRows(),
      ...(this.verifiedAtMs === undefined ? {} : { verifiedAtMs: this.verifiedAtMs }),
      hostPlatform: "macos/aarch64",
      isHeadless: false,
      authBrowserSupported: true,
      browserRuntime,
      computerRuntime: this.computerRuntime,
    };
  }

  /**
   * What each harness gets for the host's two choices, as the host plans it: nothing where it is
   * not installed, its own integration where Native is chosen and it has one, ConsensFlow's where
   * that is chosen and ready. Codex switches its own two off only together: where only one of its
   * rows would follow ConsensFlow, that one is kept Native too, and says which stands in the way,
   * the other choice or the other replacement.
   */
  private capabilityRows(): HarnessCapabilityRow[] {
    const verified = this.verifiedAtMs !== undefined;
    const ready: Record<CapabilityKind, boolean> = { browserUse: this.runtimeInstalled, computerUse: this.computerRuntime.engineAvailable };
    const follows = (row: HarnessCapabilityRow) => row.effectiveIntegration === "consensflow";
    return HARNESSES.flatMap((harness) => {
      const rows = CAPABILITY_KINDS.map((capability): HarnessCapabilityRow => {
        const chosen = this.capabilities[capability];
        const fallback = harness.native.includes(capability) ? "native" : "none";
        const sources = harness.installed ? harness.nativeSources?.[capability] : undefined;
        const row = (over: Pick<HarnessCapabilityRow, "effectiveIntegration" | "state" | "reason"> & { remediation?: string }): HarnessCapabilityRow => ({
          harness: harness.id,
          capability,
          chosen,
          machineLabel: MACHINE_LABEL,
          needsRelaunch: false,
          detectedConflicts: [],
          ...(sources?.length ? { nativeSources: sources.map((one) => ({ ...one })) } : {}),
          ...over,
        });
        if (!harness.installed) {
          return row({ effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled", remediation: `Install ${harness.name} on this host to enable this harness.` });
        }
        if (chosen === "native") {
          return fallback === "native"
            ? row({ effectiveIntegration: "native", state: verified ? "unverified" : "enabled", reason: "nativeNotProbed", remediation: NATIVE_NOTE })
            : row({ effectiveIntegration: "none", state: "unsupported", reason: "noNativeIntegration" });
        }
        if (!ready[capability]) {
          return capability === "browserUse"
            ? row({ effectiveIntegration: fallback, state: "unavailable", reason: "browserMissing", remediation: "ConsensFlow's host-private browser runtime is not installed yet." })
            : row({ effectiveIntegration: fallback, state: "unavailable", reason: "engineMissing", remediation: "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host." });
        }
        return row({ effectiveIntegration: "consensflow", ...(verified ? { state: "working", reason: "verified" } : { state: "enabled", reason: "launchConfigured" }) });
      });
      const held = harness.coupled && rows.filter(follows).length === 1 ? rows.find(follows) : undefined;
      if (held) {
        const other = rows.find((row) => row !== held);
        Object.assign(
          held,
          { effectiveIntegration: "native", state: "unavailable" },
          other && ready[other.capability]
            ? { reason: "nativeCoupled", remediation: `Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for ${harness.name} to follow.` }
            : {
                reason: "nativeCoupledReplacementNotReady",
                remediation: `${harness.name} bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.`,
              },
        );
      }
      return rows;
    });
  }

  /** The CF4 browser as it becomes, said to every listener as the host says it. */
  private browserBecomes(change: Partial<Omit<BrowserAuthSessionView, "activeLoginOrigin">> & { activeLoginOrigin?: string | undefined }): HostResponse {
    const { pendingLoginRequests: prevWaiting, activeLoginOrigin: prevOrigin, ...prev } = this.browserAuth;
    const nextState = change.state ?? prev.state;
    const waiting = "pendingLoginRequests" in change ? change.pendingLoginRequests : prevWaiting;
    const nextOrigin = "activeLoginOrigin" in change ? change.activeLoginOrigin : prevOrigin;
    const { pendingLoginRequests: _, activeLoginOrigin: __, ...restChange } = change;
    // As the host tells it: no list at all where no one waits, and no activeLoginOrigin outside awaitingLogin.
    this.browserAuth = {
      ...prev,
      ...restChange,
      updatedAtMs: Math.max(Date.now(), this.browserAuth.updatedAtMs + 1),
      ...(waiting?.length ? { pendingLoginRequests: waiting } : {}),
      ...(nextState === "awaitingLogin" && nextOrigin ? { activeLoginOrigin: nextOrigin } : {}),
    };
    const event: HostEvent = { event: "browserAuthChanged", session: this.browserAuth };
    queueMicrotask(() => {
      for (const listener of this.listeners) listener(event);
    });
    return { kind: "browserAuth", session: this.browserAuth };
  }

  /**
   * Why a desktop control is refused before it is looked at: it names another host or boot, or
   * none. The host itself lets one that names none through; the made-up one does not, so a
   * window that forgets to pin is told at once.
   */
  private unpinned(request: DesktopControl): HostResponse | null {
    const { hostId, bootId } = this.desktopLease;
    const why =
      !request.expected_host_id || !request.expected_boot_id
        ? "the control names no host and boot"
        : request.expected_host_id !== hostId
          ? `expected host_id ${request.expected_host_id}, active host is ${hostId}`
          : request.expected_boot_id !== bootId
            ? `expected boot_id ${request.expected_boot_id}, active boot is ${bootId}`
            : null;
    return why === null ? null : { kind: "error", code: "scope-mismatch", message: `desktop host identity mismatch: ${why}` };
  }

  /** The lease as it becomes, one revision on and under a new controller epoch, said to every listener as the host says it. */
  private leaseBecomes(change: Partial<DesktopLeaseSnapshot>): DesktopLeaseSnapshot {
    // What the last change was for is not said of this one.
    const { detail: _, recoveryNeeded: __, ...was } = this.desktopLease;
    const snapshot: DesktopLeaseSnapshot = { ...was, ...change, controllerEpoch: was.controllerEpoch + 1, stateRevision: was.stateRevision + 1 };
    this.desktopLease = snapshot;
    queueMicrotask(() => {
      for (const listener of this.listeners) listener({ event: "desktopLeaseChanged", snapshot });
    });
    return snapshot;
  }

  private memoryOf(project: string | null): MemoryRecordView[] {
    const slug = project ?? "";
    const memory = this.memories.get(slug) ?? [];
    this.memories.set(slug, memory);
    return memory;
  }

  /** Saves or withdraws a made-up memory entry as the host does, the person's own each time. */
  private memoryChange(project: string | null, call: Extract<BoardCall, { call: "memorySave" | "memoryWithdraw" }>): HostResponse {
    const refused = (message: string): HostResponse => ({ kind: "error", code: "refused", message });
    if (this.projects.find((one) => one.slug === project)?.archived) {
      return refused("this project is archived: memory cannot be changed while a project is archived");
    }
    const memory = this.memoryOf(project);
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
    const saved: MemoryRecordView = {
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
    };
    if (superseded) Object.assign(superseded, { supersededBy: saved.handle, supersededByAuthor: you.name, supersededByRole: you.role });
    memory.push(saved);
    const { handle, origin, scope, kind, topic } = saved;
    return { kind: "board", reply: { reply: "memorySaved", saved: { handle, origin, scope, kind, topic, ...(supersedes ? { supersedes } : {}) } } };
  }

  private differingSlotsFor(members: readonly MemberView[]): TeamSlot[] {
    if (this.defaultTeam === null) return [];
    const out: TeamSlot[] = [];
    for (const { role } of SLOT_ROLES) {
      for (const tier of TIERS) {
        const expected = this.defaultTeam
          .filter((spec) => slotRoleOf(spec.role) === role && (spec.tier ?? "standard") === tier)
          .map(memberSignature)
          .sort();
        const actual = members
          .filter((member) => slotRoleOf(member.role) === role && (member.tier ?? "standard") === tier)
          .map((member) =>
            memberSignature({ harness: member.harness, model: member.modelName ?? member.model, effort: member.effort, args: member.args }),
          )
          .sort();
        if (expected.length !== actual.length || expected.some((v, idx) => v !== actual[idx])) {
          out.push({ role, tier });
        }
      }
    }
    return out;
  }

  /** The board of a made-up project: the recorded one while it is at work, and its team at rest otherwise. */
  private boardOf(project: ProjectView): BoardView {
    const atWork = project.slug === BOARD.project.slug && !project.paused;
    const members = atWork ? this.boardMembers : this.boardMembers.map((member) => atRest(member, project));
    const defaultTeamDiffering = this.differingSlotsFor(this.boardMembers);
    const consensus = fixtureConsensus(members);
    const routinesAttention = this.routines.attention(project.slug);
    return atWork
      ? { ...BOARD, project, change: this.change, members, defaultTeamDiffering, routinesAttention, ...(consensus ? { consensus } : {}) }
      : { ...BOARD, project, change: this.change, unreadForYou: 0, tasks: project.slug === BOARD.project.slug ? BOARD.tasks : [], members, defaultTeamDiffering, routinesAttention };
  }

  /** Changes a made-up project and says so, as the host does: the list and its board are asked for again. */
  private become(slug: string | null, group: "active" | "closed" | "archived"): ProjectView | null {
    const at = this.projects.findIndex((one) => one.slug === slug);
    const was = this.projects[at];
    if (!was) {
      return null;
    }
    const { archived: _, closed: __, ...rest } = was;
    const now: ProjectView = { ...rest, paused: group !== "active", ...(group === "active" ? {} : { closed: true }), ...(group === "archived" ? { archived: true } : {}) };
    this.projects[at] = now;
    this.changedOn(now.slug);
    return now;
  }

  /** Starts another thread of the project `source` is one of, as the host does: beside it, and at work. */
  private startThread(source: string | null, call: Extract<BoardCall, { call: "projectThreadStart" }>): HostResponse {
    const from = this.projects.find((one) => one.slug === source);
    if (!from) return NO_PROJECT;
    if (from.archived) {
      return { kind: "error", code: "refused", message: `${from.name} is archived; restore it first before starting a thread from it (cf4 project restore)` };
    }
    const wanted = `${from.workspace?.name ?? from.name} ${call.name}`.toLowerCase().replace(/[^a-z0-9]+/g, "-");
    let slug = wanted;
    for (let again = 2; this.projects.some((one) => one.slug === slug); again += 1) slug = `${wanted}-${again}`;
    const project: ProjectView = {
      slug,
      name: call.name,
      dir: from.dir,
      description: call.description || null,
      paused: false,
      ...(from.workspace ? { workspace: from.workspace } : {}),
      ...(call.fork ? { forkedFrom: from.slug } : {}),
    };
    this.projects.push(project);
    this.changedOn(slug);
    return { kind: "board", reply: { reply: "projectStarted", project, chief_failed: null, not_started: [] } };
  }

  /** Renames a made-up thread, or its project over all its threads: a sole thread renames its workspace too, matching the real host. */
  private rename(slug: string | null, call: Extract<BoardCall, { call: "projectRename" }>): HostResponse {
    const named = this.projects.find((one) => one.slug === slug);
    if (!named) return NO_PROJECT;
    const soleInWorkspace =
      !call.workspace &&
      named.workspace !== undefined &&
      this.projects.filter((one) => one.workspace?.id === named.workspace!.id).length === 1;
    const workspace = call.workspace || soleInWorkspace ? named.workspace : undefined;
    const was = call.workspace ? (named.workspace?.name ?? named.name) : named.name;
    const renamed = this.projects.filter((one) => (call.workspace && workspace ? one.workspace?.id === workspace.id : one === named));
    const now = renamed.map((one) => ({
      ...one,
      name: !call.workspace || one.name === was ? call.name : one.name,
      ...(workspace ? { workspace: { ...workspace, name: call.name } } : {}),
    }));
    this.projects = this.projects.map((one) => now[renamed.indexOf(one)] ?? one);
    for (const one of now) this.changedOn(one.slug);
    return { kind: "board", reply: { reply: "projectRenamed", project: now[renamed.indexOf(named)] ?? named, was } };
  }

  /** Says that a project's board changed. */
  private changedOn(project: string): void {
    this.change += 1;
    const event: HostEvent = { event: "boardChanged", project, change: this.change, listed: true };
    queueMicrotask(() => {
      for (const listener of this.listeners) listener(event);
    });
  }
  state(): LinkState {
    return this.connected;
  }
  onState(): () => void {
    return () => undefined;
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  async request(request: HostRequest): Promise<HostResponse> {
    switch (request.op) {
      case "paneAttach": {
        const url = RECORDINGS[request.pane_id];
        const bytes = url ? new Uint8Array(await (await fetch(url)).arrayBuffer()) : new Uint8Array();
        return {
          kind: "paneAttached",
          pane: { paneId: request.pane_id, alive: true, exitCode: null, cols: 120, rows: 40, seq: 1, rootStatus: null, subStatuses: [] },
          replay_base64: toBase64(bytes),
          replay_end_seq: 1,
          truncated: false,
          attach: 1,
          replay_chunked: false,
        };
      }
      case "board":
        switch (request.call.call) {
          case "projectList":
            // A list of its own each time, as the host's is: the window tells a new list by that.
            return { kind: "board", reply: { reply: "projects", projects: [...this.projects] } };
          case "show": {
            const project = this.projects.find((one) => one.slug === request.project);
            return project
              ? { kind: "board", reply: { reply: "board", board: this.boardOf(project) } }
              : { kind: "error", code: "refused", message: `no project ${request.project ?? ""}` };
          }
          // Close pauses a made-up project and Resume opens it again; Archive puts a closed one
          // away and Restore returns it to closed. Each is refused as the host refuses it.
          case "projectClose": {
            // An archived project is closed already, and stays archived.
            const archived = this.projects.some((one) => one.slug === request.project && one.archived);
            const project = this.become(request.project, archived ? "archived" : "closed");
            return project
              ? { kind: "board", reply: { reply: "projectClosed", project, ended: BOARD.members.map((member) => member.name), all_ended: true } }
              : NO_PROJECT;
          }
          case "projectResume": {
            const was = this.projects.find((one) => one.slug === request.project);
            if (was?.archived) {
              return { kind: "error", code: "refused", message: `${was.name} is archived; restore it first before resuming (cf4 project restore)` };
            }
            const project = this.become(request.project, "active");
            return project
              ? { kind: "board", reply: { reply: "projectResumed", project, started: BOARD.members.map((member) => member.name), not_started: [] } }
              : NO_PROJECT;
          }
          case "projectThreadStart":
            return this.startThread(request.project, request.call);
          case "projectRename":
            return this.rename(request.project, request.call);
          case "projectArchive": {
            const was = this.projects.find((one) => one.slug === request.project);
            if (was && !was.paused) {
              return { kind: "error", code: "refused", message: `${was.name} is active; close it first before archiving (cf4 project close)` };
            }
            const project = this.become(request.project, "archived");
            return project ? { kind: "board", reply: { reply: "projectArchived", project } } : NO_PROJECT;
          }
          case "projectRestore": {
            // Restore only takes a project out of Archived: one in use stays in use.
            const active = this.projects.some((one) => one.slug === request.project && !one.paused);
            const project = this.become(request.project, active ? "active" : "closed");
            return project ? { kind: "board", reply: { reply: "projectRestored", project } } : NO_PROJECT;
          }
          case "harnesses":
            return {
              kind: "board",
              reply: {
                reply: "harnesses",
                harnesses: HARNESSES.map((h) => ({
                  id: h.id,
                  displayName: h.name,
                  installed: h.installed,
                  supportsMcp: h.id !== "agy" && h.id !== "devin",
                  canGenerateImages: h.id === "codex" || h.id === "agy" || h.id === "muse",
                  canGenerateVideos: h.id === "muse",
                })),
              },
            };
          case "models":
            return {
              kind: "board",
              reply: {
                reply: "models",
                harness: request.call.harness,
                listing: {
                  models: [
                    {
                      id: request.call.harness === "pi" ? "gpt-5.6-luna" : "default",
                      ...(request.call.harness === "pi" ? { provider: "openai" } : {}),
                      label: "Default model",
                      efforts: ["low", "high"],
                      defaultEffort: "low",
                      markedDefault: true,
                    },
                  ],
                  readAt: Date.now(),
                  freshness: { state: "fresh" },
                  how: "preview",
                },
                read: `preview.${request.call.harness}`,
              },
            };
          case "globalRulesGet":
            return { kind: "board", reply: { reply: "globalRules", settings: RULES_VIEW } };
          case "defaultTeamGet":
            return {
              kind: "board",
              reply: {
                reply: "defaultTeam",
                members: this.defaultTeam ? this.defaultTeam.map((one) => ({ ...one, args: [...one.args] })) : null,
                revision: this.defaultTeam === null ? null : `r${this.defaultTeamRevision}`,
              },
            };
          case "defaultTeamSet": {
            const currentRev = this.defaultTeam === null ? null : `r${this.defaultTeamRevision}`;
            if (request.call.expected_revision !== currentRev) {
              return { kind: "error", code: "refused", message: "default team changed since you read it; reload and try again" };
            }
            const firstSave = this.defaultTeam === null;
            this.defaultTeam = request.call.members.map((one) => ({ ...one, name: "", args: [...one.args] }));
            this.defaultTeamRevision += 1;
            return {
              kind: "board",
              reply: {
                reply: "defaultTeamSaved",
                members: this.defaultTeam.map((one) => ({ ...one, args: [...one.args] })),
                revision: `r${this.defaultTeamRevision}`,
                updated_projects: firstSave ? [] : [BOARD.project.slug],
              },
            };
          }
          case "defaultCounselGet":
            return { kind: "board", reply: { reply: "defaultCounsel", config: this.defaultCounsel } };
          case "defaultCounselSet":
            this.defaultCounsel = request.call.config;
            return { kind: "board", reply: { reply: "defaultCounsel", config: this.defaultCounsel } };
          // A Counsel or the Coordinator added at rest, one taken off, and who takes part in Consensus.
          case "memberAdd": {
            const { name, role, harness, model, effort, read, args, tier, is_consensus_coordinator, in_consensus } = request.call;
            const member = fixtureMemberFromSpec(name, role, tier ?? null, {
              name, role, harness, model, effort, read, args, tier: tier ?? null,
              isConsensusCoordinator: is_consensus_coordinator ?? false,
              inConsensus: in_consensus ?? false,
            });
            this.boardMembers = [...this.boardMembers, member];
            this.change += 1;
            return { kind: "board", reply: { reply: "member", member } };
          }
          case "memberRemove": {
            const { name } = request.call;
            this.boardMembers = this.boardMembers.filter((one) => one.name !== name);
            this.change += 1;
            return { kind: "board", reply: { reply: "memberRemoved", name } };
          }
          case "memberConsensusSet": {
            const { name, in_consensus } = request.call;
            const was = this.boardMembers.find((one) => one.name === name);
            if (!was) {
              return { kind: "error", code: "refused", message: `no team member is named ${name}` };
            }
            const member = { ...was, inConsensus: in_consensus };
            this.boardMembers = this.boardMembers.map((one) => (one === was ? member : one));
            this.change += 1;
            return { kind: "board", reply: { reply: "member", member } };
          }
          case "teamApplyDefault": {
            if (this.defaultTeam === null) {
              return { kind: "error", code: "refused", message: "no default team is saved on this host" };
            }
            const targets = request.call.slots ?? this.differingSlotsFor(this.boardMembers);
            const targetKeys = new Set(targets.map((slot) => `${slotRoleOf(slot.role) ?? slot.role}:${slot.tier}`));
            const kept = this.boardMembers.filter((member) => {
              const sr = slotRoleOf(member.role);
              return sr === null || !targetKeys.has(`${sr}:${member.tier ?? "standard"}`);
            });
            const taken = kept.map((member) => member.name);
            const added: MemberView[] = [];
            for (const spec of this.defaultTeam) {
              const sr = slotRoleOf(spec.role);
              const tier = spec.tier ?? "standard";
              if (sr === null || !targetKeys.has(`${sr}:${tier}`)) continue;
              const name = nextName(NAME_PREFIX[sr], taken);
              taken.push(name);
              added.push(fixtureMemberFromSpec(name, sr, tier, spec));
            }
            this.boardMembers = [...kept, ...added];
            this.change += 1;
            return { kind: "board", reply: { reply: "members", members: [...this.boardMembers] } };
          }
          case "membersAdd": {
            const taken = this.boardMembers.map((member) => member.name);
            const added: MemberView[] = request.call.members.map((spec) => {
              const sr = slotRoleOf(spec.role);
              const trimmed = spec.name.trim();
              const name = trimmed !== "" ? trimmed : nextName(sr ? NAME_PREFIX[sr] : "m", taken);
              taken.push(name);
              return fixtureMemberFromSpec(name, spec.role, spec.tier ?? (sr ? "standard" : null), spec);
            });
            this.boardMembers = [...this.boardMembers, ...added];
            this.change += 1;
            return { kind: "board", reply: { reply: "members", members: added } };
          }
          case "inbox":
            return {
              kind: "board",
              reply: {
                reply: "inbox",
                brief: null,
                standing: null, more: 0, again: false,
                messages: [ASKED_YOU],
              },
            };
          // Every message, read or not, a page at a time, for a task's thread or the whole board; marks nothing read.
          case "logPage":
            return { kind: "board", reply: { reply: "logPage", ...fixtureLogPage(request.call) } };
          case "counselCopy": {
            const trimmed = request.call.body.trim();
            if (!trimmed) {
              return { kind: "error", code: "refused", message: "a copy to Counsel cannot be empty" };
            }
            const source = request.call.source?.trim().split(/\s+/).filter(Boolean).join(" ") ?? "";
            const body = source ? `[Copy shared by the user — ${source}]\n\n${trimmed}` : `[Copy shared by the user]\n\n${trimmed}`;
            const sent: MessageView = {
              id: `m-${++this.nextMessageSeq}`,
              from: "you",
              fromRole: null,
              to: request.call.to,
              taskId: null,
              kind: "note",
              body,
              replyTo: null,
              createdAtMs: Date.now(),
            };
            return { kind: "board", reply: { reply: "message", message: sent } };
          }
          // Each project's memory is its own, and an archived project's is only read.
          case "memorySearch":
            return { kind: "board", reply: { reply: "memorySearch", ...fixtureMemorySearch(this.memoryOf(request.project), request.call) } };
          case "memorySave":
          case "memoryWithdraw":
            return this.memoryChange(request.project, request.call);
          case "routineList":
          case "routinePreview":
          case "routineRuns":
          case "routineSave":
          case "routineSetEnabled":
          case "routineRemove":
          case "routineRunNow": {
            const project = this.projects.find((one) => one.slug === request.project);
            return project ? this.routines.answer(request.call, project, this.boardMembers) : NO_PROJECT;
          }
          case "consensusShow": {
            const round = this.routines.roundOf(request.project, request.call.round);
            return round ? { kind: "board", reply: { reply: "consensusRound", round } } : { kind: "error", code: "refused", message: "no such round" };
          }
          case "nativeSpecList":
            return { kind: "board", reply: { reply: "nativeSpecs", specs: [] } };
          case "nativeSpecExport":
            return {
              kind: "board",
              reply: {
                reply: "nativeSpecExport",
                bundle: { projectSlug: request.project ?? "pantry", exportedAtMs: Date.now(), specCount: 0, files: [] },
              },
            };
          default:
            return { kind: "error", code: "made-up", message: "this is a preview with made-up data: nothing is changed" };
        }
      case "hostCapabilitiesSet":
        this.capabilities = {
          browserUse: request.browser_use ?? this.capabilities.browserUse,
          computerUse: request.computer_use ?? this.capabilities.computerUse,
          revision: this.capabilities.revision + 1,
        };
        // What the checks found is of the choices they were run for.
        this.verifiedAtMs = undefined;
        return { kind: "hostCapabilities", view: this.capabilitiesView() };
      case "hostCapabilitiesVerify":
        this.verifiedAtMs = Date.now();
        return { kind: "hostCapabilities", view: this.capabilitiesView() };
      case "hostBrowserProvision":
        await new Promise((done) => setTimeout(done, FIXTURE_PROVISION_MS));
        this.runtimeInstalled = true;
        return { kind: "hostCapabilities", view: this.capabilitiesView() };
      case "hostCapabilitiesGet":
        return { kind: "hostCapabilities", view: this.capabilitiesView() };
      case "browserAuthStatus":
        return { kind: "browserAuth", session: this.browserAuth };
      case "browserAuthOpen": {
        const requestedOrigin = originOf(request.url);
        if (
          request.focus_if_open &&
          this.browserAuth.state === "awaitingLogin" &&
          this.browserAuth.activeLoginOrigin &&
          requestedOrigin &&
          this.browserAuth.activeLoginOrigin !== requestedOrigin
        ) {
          return {
            kind: "error",
            code: "browser-auth-busy",
            message: `Another manual sign-in is already open for ${this.browserAuth.activeLoginOrigin}. Finish or dismiss it first.`,
          };
        }
        const clearedPending = (this.browserAuth.pendingLoginRequests ?? []).map((one) => {
          if (!requestedOrigin || one.origin !== requestedOrigin || one.openError === undefined) {
            return one;
          }
          const { openError: _, ...rest } = one;
          return rest;
        });
        const nextOrigin =
          request.focus_if_open && this.browserAuth.state === "awaitingLogin"
            ? (this.browserAuth.activeLoginOrigin ?? requestedOrigin)
            : requestedOrigin;
        return this.browserBecomes({
          state: "awaitingLogin",
          activeLoginOrigin: nextOrigin,
          pendingLoginRequests: clearedPending,
        });
      }
      // Resume hands the browser back and tells whoever waited for the active sign-in: no one waits for it after.
      case "browserAuthResume": {
        const active = this.browserAuth.activeLoginOrigin;
        const remaining = active ? (this.browserAuth.pendingLoginRequests ?? []).filter((one) => one.origin !== active) : [];
        return this.browserBecomes({ state: "authenticated", activeLoginOrigin: undefined, pendingLoginRequests: remaining });
      }
      case "browserAuthStop":
        return this.browserBecomes({ state: "stopped", activeLoginOrigin: undefined });
      case "browserAuthClear":
        return this.browserBecomes({ state: "idle", activeLoginOrigin: undefined, pendingLoginRequests: [] });
      case "browserLoginDismiss": {
        const pending = this.browserAuth.pendingLoginRequests ?? [];
        const dismissed = pending.find((one) => one.id === request.request_id);
        const remaining = pending.filter((one) => one.id !== request.request_id);
        const openedForThis =
          dismissed !== undefined && this.browserAuth.state === "awaitingLogin" && this.browserAuth.activeLoginOrigin === dismissed.origin;
        return this.browserBecomes({
          pendingLoginRequests: remaining,
          ...(openedForThis ? { state: "stopped", activeLoginOrigin: undefined } : {}),
        });
      }
      case "browserViewerStart":
        return { kind: "error", code: "browser-unavailable", message: "preview mode has no live browser viewer" };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "desktopLeaseStatus":
        return { kind: "desktopLeaseStatus", snapshot: this.desktopLease };
      case "desktopSuperviseArm": {
        const refused = this.unpinned(request);
        if (refused) {
          return refused;
        }
        if (this.desktopLease.cleanupPending || this.desktopLease.state === "cleanupFailed") {
          return leaseRefused("desktop cleanup is still pending; control is blocked until reconciled");
        }
        if (this.desktopLease.state === "externalBusy") {
          return leaseRefused("desktop is held by another host on this physical session");
        }
        if (this.desktopLease.state === "stopping") {
          return leaseRefused("desktop teardown is currently in progress");
        }
        if (request.auto_restore) {
          if (this.desktopLease.stopLatched || this.desktopLease.state === "stoppedLatched") {
            return leaseRefused("desktop control is stop-latched until explicitly re-armed by the person");
          }
          if (!this.desktopLease.enabled) {
            return leaseRefused("desktop control is not enabled on this host");
          }
          if (this.autoRestoreRefusal !== undefined) {
            return leaseRefused(this.autoRestoreRefusal);
          }
          return {
            kind: "desktopLeaseStatus",
            snapshot: this.leaseBecomes({ state: this.desktopLease.holder ? this.desktopLease.state : "idle", enabled: true, armed: true }),
          };
        }
        // Explicit Enable persists `enabled: true` and clears a Stop's latch: only the person does either.
        return { kind: "desktopLeaseStatus", snapshot: this.leaseBecomes({ state: "idle", enabled: true, armed: true, stopLatched: false }) };
      }
      case "desktopSuperviseRenew":
        // Renewing never arms: what was stopped, or never armed, stays so.
        return (
          this.unpinned(request) ??
          (this.desktopLease.stopLatched
            ? leaseRefused("desktop control is stop-latched until explicitly re-armed by the person")
            : this.desktopLease.armed
              ? { kind: "desktopLeaseStatus", snapshot: this.desktopLease }
              : leaseRefused("desktop supervision is not armed on this host"))
        );
      case "desktopLeaseForceStop": {
        const refused = this.unpinned(request);
        if (refused) {
          return refused;
        }
        if (this.desktopLease.state === "externalBusy") {
          // Another host's desktop: this one disarms and clears local `enabled`, and neither latches nor says it stopped what is not its own.
          const { detail } = this.desktopLease;
          const snapshot = this.leaseBecomes({ enabled: false, armed: false, queue: [], ...(detail === undefined ? {} : { detail }) });
          return { kind: "desktopStopAck", received: true, completed: false, snapshot };
        }
        const snapshot = this.leaseBecomes({ state: "stoppedLatched", enabled: false, armed: false, stopLatched: true, holder: null, queue: [], detail: "stopped by person" });
        return { kind: "desktopStopAck", received: true, completed: true, snapshot };
      }
      case "browserViewerStop":
        return { kind: "browserViewerStopped" };
      default:
        return { kind: "ok" };
    }
  }
}

/** The made-up host: as `seed` says or, where none is given, as the preview the page was opened on. */
export function fixtureLink(seed: FixtureSeed = previewSeed()): Link {
  return new FixtureLink(seed);
}
