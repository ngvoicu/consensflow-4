// The Counsel Consensus Group as the window reads it: who is in it, what a round waits for, and
// the words for both. The host decides every state; nothing here works one out.

import type { ConsensusEntryKind } from "../bindings/ConsensusEntryKind";
import type { ConsensusParticipantLiveState } from "../bindings/ConsensusParticipantLiveState";
import type { ConsensusParticipantView } from "../bindings/ConsensusParticipantView";
import type { ConsensusRoundSummary } from "../bindings/ConsensusRoundSummary";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { MemberView } from "../bindings/MemberView";

/** A host that finds a project's rounds by number or words, and brings only the last ones with the board. */
export const CONSENSUS_SEARCH_CAPABILITY = "consensus-search";

/** How many rounds the picker shows; the others are searched for. */
const RECENT_ROUNDS = 10;

/** What the person is told before a Counsel takes part: its private session is the one that answers the group. */
export const CONSENSUS_PRIVACY =
  "A Counsel answers the group from its own private session, so private context you discussed with it may surface in Consensus. Leave a Counsel unchecked to keep it strictly private.";

/** The Coordinator apart from the Counsels it asks: it is one of them on the wire, with a mark. */
export function splitCounsels(counsels: readonly MemberView[]): { coordinator: MemberView | null; regular: MemberView[] } {
  return {
    coordinator: counsels.find((one) => one.isConsensusCoordinator) ?? null,
    regular: counsels.filter((one) => !one.isConsensusCoordinator),
  };
}

export function activeRound(consensus: ConsensusView | null | undefined): ConsensusRoundView | null {
  return consensus?.rounds.find((round) => round.state === "active") ?? null;
}

/** Nothing on it changes any more: a noted round may still be asked, and an active one goes on. */
export const isOver = (round: ConsensusRoundView): boolean => round.state === "closed" || round.state === "superseded";

/** The rounds the picker shows: the active one first, whatever its number, then the newest first. */
export function recentRounds(rounds: readonly ConsensusRoundView[]): ConsensusRoundView[] {
  return [...rounds]
    .sort((a, b) => Number(b.state === "active") - Number(a.state === "active") || b.number - a.number)
    .slice(0, RECENT_ROUNDS);
}

/** One page of a search: `total` counts every match, on the other pages as well. */
export interface FoundRounds {
  rounds: ConsensusRoundSummary[];
  total: number;
  hasMore: boolean;
}

/** The host's `consensusSearch`, over rounds already here: for a host from before it. */
export function findRounds(rounds: readonly ConsensusRoundView[], query: string, before: number | undefined, limit: number): FoundRounds {
  const number = /^#?(\d+)$/.exec(query)?.[1];
  const named = (round: ConsensusRoundView) => number !== undefined && round.number === Number(number);
  const words = query.toLowerCase().split(/\s+/);
  const matches = rounds.filter((round) => {
    const text = [round.title, round.question, round.context, round.synthesis ?? "", ...round.entries.map((entry) => entry.body)].join("\n").toLowerCase();
    return named(round) || words.every((word) => text.includes(word));
  });
  const below = matches
    .filter((round) => before === undefined || round.number < before)
    .sort((a, b) => (before === undefined ? Number(named(b)) - Number(named(a)) : 0) || b.number - a.number);
  return { rounds: below.slice(0, limit).map(summaryOf), total: matches.length, hasMore: below.length > limit };
}

function summaryOf(round: ConsensusRoundView): ConsensusRoundSummary {
  const { number, title, state, version, createdAtMs, updatedAtMs } = round;
  return { number, title, state, version, createdAtMs, updatedAtMs, ...repliesOf(round), hasSynthesis: round.synthesis !== undefined };
}

/** How many were asked, and how many of them replied to what they were last asked. */
export function repliesOf(round: ConsensusRoundView): { targetedCount: number; answeredCount: number } {
  const targeted = round.participants.filter((one) => one.role === "targeted");
  return { targetedCount: targeted.length, answeredCount: targeted.filter((one) => one.status === "answered").length };
}

/**
 * The round shown: the one picked, as the board has it now or else as it was read; until one is
 * picked the active one, else the last that was asked, else the last noted.
 */
export function roundToShow(rounds: readonly ConsensusRoundView[], picked: ConsensusRoundView | null): ConsensusRoundView | null {
  return (
    rounds.find((round) => round.number === picked?.number) ??
    picked ??
    rounds.find((round) => round.state === "active") ??
    rounds.findLast((round) => round.state !== "noted") ??
    rounds.at(-1) ??
    null
  );
}

const LIVE_WORDS: Record<ConsensusParticipantLiveState, string> = {
  working: "Working",
  waiting_for_owner: "Waiting for your answer",
  answered: "Answered",
  skipped: "Skipped",
  blocked: "Blocked",
  unsent_draft: "Unsent draft in its terminal",
  idle: "Idle, no reply yet",
  observer: "Observer",
};

export const ENTRY_WORDS: Record<ConsensusEntryKind, string> = {
  position: "position",
  clarification: "question to you",
  followup: "follow-up",
  verification: "verification",
};

/** States that need the person's attention (a usage-limit block may also retry at its reset): a tab that hides one of them says so. */
const NEEDS_PERSON: ReadonlySet<ConsensusParticipantLiveState> = new Set(["blocked", "unsent_draft", "waiting_for_owner"]);

export const needsPerson = (one: ConsensusParticipantView): boolean => NEEDS_PERSON.has(one.liveState);

/** What a participant's state is said as, with why where it is blocked. */
export function liveWords(one: ConsensusParticipantView): string {
  const words = LIVE_WORDS[one.liveState];
  return one.liveState === "blocked" && one.blockReason ? `${words}: ${one.blockReason}` : words;
}

/** Its standing answer is to an earlier version of the question than the round is at. */
export function isStale(one: ConsensusParticipantView, round: ConsensusRoundView): boolean {
  return one.status === "answered" && one.answeredVersion !== undefined && one.answeredVersion < round.version;
}

/** A reply is still owed, so the round can go on without it. */
export function canSkip(one: ConsensusParticipantView): boolean {
  return one.role === "targeted" && (one.status === "pending" || one.status === "waiting_for_owner");
}

/** Why a member's hidden terminal needs the person: its place in the round, or its own terminal; `null` when it does not. */
export function hiddenTabNeeds(member: MemberView, round: ConsensusRoundView | null): string | null {
  const participant = round?.participants.find((one) => one.member === member.name);
  if (participant && needsPerson(participant)) {
    return liveWords(participant);
  }
  if (member.availability.state === "blocked") {
    return LIVE_WORDS.blocked;
  }
  return member.running && member.status?.state === "blocked"
    ? `${LIVE_WORDS.blocked}${member.status.msg ? `: ${member.status.msg}` : ""}`
    : null;
}

/** One for each Counsel a project may have, apart from the colours of a state: amber, violet, `--ok` and the group's own. */
const ACCENTS = ["#7dd3fc", "#f9a8d4", "#bef264", "#fb923c", "#60a5fa"] as const;
/** For one who wrote on an earlier round and has left the team. */
const FORMER = "#d4d4d8";

/** Each Counsel's own colour, on its tab, in the checklist and on what it wrote. */
export function accentOf(name: string, regular: readonly MemberView[]): string {
  return ACCENTS[regular.findIndex((one) => one.name === name)] ?? FORMER;
}
