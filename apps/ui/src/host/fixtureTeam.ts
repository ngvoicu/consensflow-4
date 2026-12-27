// The made-up board's team as the preview changes it, and the team and Counsel the made-up host keeps for new projects.

import type { BoardCall } from "../bindings/BoardCall";
import type { DefaultCounsel } from "../bindings/DefaultCounsel";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { TeamSlot } from "../bindings/TeamSlot";
import type { Tier } from "../bindings/Tier";
import { memberSignature } from "../app/defaultTeam";
import { NAME_PREFIX, nextName, SLOT_ROLES, slotRoleOf, TIERS } from "../app/projectForms";
import { FIXTURE_BOARD, refused } from "./fixtureBoard";

/** A newly hired or default-applied member on the made-up board. */
function memberFrom(name: string, role: MemberRole, tier: Tier | null, spec: MemberSpec): MemberView {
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

const copied = (specs: readonly MemberSpec[]) => specs.map((one) => ({ ...one, args: [...one.args] }));

type TeamCall = Extract<
  BoardCall,
  {
    call:
      | "memberAdd"
      | "memberRemove"
      | "memberConsensusSet"
      | "membersAdd"
      | "teamApplyDefault"
      | "defaultTeamGet"
      | "defaultTeamSet"
      | "defaultCounselGet"
      | "defaultCounselSet";
  }
>;

export class FixtureTeam {
  members: MemberView[] = FIXTURE_BOARD.members.map((one) => ({ ...one }));
  private defaultTeam: MemberSpec[] | null = null;
  private defaultTeamRevision = 0;
  private defaultCounsel: DefaultCounsel | null = null;

  constructor(private readonly changed: () => void) {}

  /** The slots where the team is not as the default team has them. */
  differing(): TeamSlot[] {
    if (this.defaultTeam === null) return [];
    const out: TeamSlot[] = [];
    for (const { role } of SLOT_ROLES) {
      for (const tier of TIERS) {
        const expected = this.defaultTeam
          .filter((spec) => slotRoleOf(spec.role) === role && (spec.tier ?? "standard") === tier)
          .map(memberSignature)
          .sort();
        const actual = this.members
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

  answer(call: TeamCall): HostResponse {
    switch (call.call) {
      case "defaultTeamGet":
        return {
          kind: "board",
          reply: { reply: "defaultTeam", members: this.defaultTeam ? copied(this.defaultTeam) : null, revision: this.revision() },
        };
      case "defaultTeamSet": {
        if (call.expected_revision !== this.revision()) {
          return refused("default team changed since you read it; reload and try again");
        }
        const firstSave = this.defaultTeam === null;
        this.defaultTeam = copied(call.members).map((one) => ({ ...one, name: "" }));
        this.defaultTeamRevision += 1;
        return {
          kind: "board",
          reply: {
            reply: "defaultTeamSaved",
            members: copied(this.defaultTeam),
            revision: `r${this.defaultTeamRevision}`,
            updated_projects: firstSave ? [] : [FIXTURE_BOARD.project.slug],
          },
        };
      }
      case "defaultCounselSet":
        this.defaultCounsel = call.config;
        return { kind: "board", reply: { reply: "defaultCounsel", config: this.defaultCounsel } };
      case "defaultCounselGet":
        return { kind: "board", reply: { reply: "defaultCounsel", config: this.defaultCounsel } };
      // A Counsel or the Coordinator added at rest, one taken off, and who takes part in Consensus.
      case "memberAdd": {
        const { name, role, harness, model, effort, read, args, tier, is_consensus_coordinator, in_consensus } = call;
        const member = memberFrom(name, role, tier ?? null, {
          name, role, harness, model, effort, read, args, tier: tier ?? null,
          isConsensusCoordinator: is_consensus_coordinator ?? false,
          inConsensus: in_consensus ?? false,
        });
        this.become([...this.members, member]);
        return { kind: "board", reply: { reply: "member", member } };
      }
      case "memberRemove":
        this.become(this.members.filter((one) => one.name !== call.name));
        return { kind: "board", reply: { reply: "memberRemoved", name: call.name } };
      case "memberConsensusSet": {
        const was = this.members.find((one) => one.name === call.name);
        if (!was) {
          return refused(`no team member is named ${call.name}`);
        }
        const member = { ...was, inConsensus: call.in_consensus };
        this.become(this.members.map((one) => (one === was ? member : one)));
        return { kind: "board", reply: { reply: "member", member } };
      }
      case "teamApplyDefault": {
        if (this.defaultTeam === null) {
          return refused("no default team is saved on this host");
        }
        const targets = call.slots ?? this.differing();
        const targetKeys = new Set(targets.map((slot) => `${slotRoleOf(slot.role) ?? slot.role}:${slot.tier}`));
        const kept = this.members.filter((member) => {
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
          added.push(memberFrom(name, sr, tier, spec));
        }
        this.become([...kept, ...added]);
        return { kind: "board", reply: { reply: "members", members: [...this.members] } };
      }
      case "membersAdd": {
        const taken = this.members.map((member) => member.name);
        const added = call.members.map((spec) => {
          const sr = slotRoleOf(spec.role);
          const name = spec.name.trim() || nextName(sr ? NAME_PREFIX[sr] : "m", taken);
          taken.push(name);
          return memberFrom(name, spec.role, spec.tier ?? (sr ? "standard" : null), spec);
        });
        this.become([...this.members, ...added]);
        return { kind: "board", reply: { reply: "members", members: added } };
      }
    }
  }

  private revision(): string | null {
    return this.defaultTeam === null ? null : `r${this.defaultTeamRevision}`;
  }

  private become(members: MemberView[]): void {
    this.members = members;
    this.changed();
  }
}
