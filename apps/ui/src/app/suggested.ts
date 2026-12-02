// The suggested team, filled into a team's empty slots: at models and efforts a fresh read
// lists, on harnesses found here. A held slot is left as it is; nothing is replaced. What
// could not be filled is said.

import type { SuggestedTeam } from "../bindings/SuggestedTeam";
import type { Tier } from "../bindings/Tier";
import { type ModelRead, modelOf } from "./models";
import { NAME_PREFIX, roleName, type TakingRole, takesTasks } from "./projectForms";
import { harnessName } from "./words";

/** One member to add from the suggestion: the empty slots it is given, its first its role. */
export interface SuggestedFill {
  name: string;
  roles: TakingRole[];
  tier: Tier | null;
  harness: string;
  model: string | null;
  effort: string | null;
  read: string | null;
}

/** A slot as the team holds it: a role and tier, the image designer's with none. */
export interface HeldSlot {
  role: TakingRole;
  tier: Tier | null;
}

const sameSlot = (a: HeldSlot, b: HeldSlot) => a.role === b.role && (a.role === "designer" || a.tier === b.tier);
const slotName = (slot: HeldSlot) => (slot.role === "designer" || slot.tier === null ? roleName(slot.role) : `${slot.tier} ${roleName(slot.role)}`);
/** "architect, advisor and reviewer". */
const together = (words: string[]) => (words.length < 2 ? (words[0] ?? "") : `${words.slice(0, -1).join(", ")} and ${words.at(-1)}`);

/**
 * The suggested members that go into `held`'s empty slots, each with the slots of its that
 * are empty, named after its first role (`w2`, `rs1`), on a harness found here (`installed`)
 * at a model and effort its fresh read lists. A member whose model or effort is not listed,
 * or whose harness is not found or not read fresh, is skipped; each skip is said, and the
 * held slots once.
 */
export function fillSuggested(team: SuggestedTeam, held: HeldSlot[], names: string[], installed: string[], reads: Record<string, ModelRead>): { fills: SuggestedFill[]; said: string[] } {
  const taken = [...held];
  const named = [...names];
  const fills: SuggestedFill[] = [];
  const said: string[] = [];
  const left: string[] = [];
  for (const member of team.members) {
    const roles = member.roles.filter(takesTasks) as TakingRole[];
    const tier = member.designer ? null : member.tier;
    const empty = roles.filter((role) => {
      const slot = { role, tier };
      if (taken.some((one) => sameSlot(one, slot))) {
        left.push(slotName(slot));
        return false;
      }
      return true;
    });
    const first = empty[0];
    if (first === undefined) {
      continue;
    }
    const who = member.designer ? "The image designer" : `The ${tier ? `${tier} ` : ""}${together(empty.map(roleName))}`;
    if (!installed.includes(member.harness)) {
      said.push(`${who} is skipped: ${harnessName(member.harness)} is not found here.`);
      continue;
    }
    let pick: { model: string | null; effort: string | null; read: string | null } = { model: null, effort: null, read: null };
    if (!member.designer) {
      const read = reads[member.harness];
      if (read?.state !== "read" || read.listing.freshness.state !== "fresh") {
        said.push(`${who} is skipped: ${harnessName(member.harness)}'s models are not read fresh.`);
        continue;
      }
      const choice = read.listing.models.find((one) => !one.contributor && !one.disabled && (modelOf(one) === member.model || one.id === member.model));
      if (!choice) {
        said.push(`${who} is skipped: ${harnessName(member.harness)} does not list ${member.model ?? "its model"} now.`);
        continue;
      }
      if (member.effort !== null && !choice.efforts.includes(member.effort)) {
        said.push(`${who} is skipped: ${modelOf(choice)} does not list the effort ${member.effort} now.`);
        continue;
      }
      pick = { model: modelOf(choice), effort: member.effort, read: read.read };
    }
    let n = 1;
    while (named.includes(`${NAME_PREFIX[first]}${n}`)) {
      n += 1;
    }
    const name = `${NAME_PREFIX[first]}${n}`;
    named.push(name);
    taken.push(...empty.map((role) => ({ role, tier })));
    fills.push({ name, roles: empty, tier, harness: member.harness, ...pick });
  }
  if (left.length > 0) {
    said.push(`Held slots are left as they are: ${left.join(", ")}.`);
  }
  return { fills, said };
}
