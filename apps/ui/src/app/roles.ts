// Single-source role capability table mirrored against Rust `cf_proto::MemberRole`.
// A unit test in `crates/cf-proto` parses each literal line below and verifies exact parity.

import type { MemberRole } from "../bindings/MemberRole";

export interface RoleCapabilities {
  coordinates: boolean;
  outlivesTasks: boolean;
  takesTasks: boolean;
  slotCap: number;
}

export type SelectableMemberRole = Exclude<MemberRole, "advisor">;

export const SELECTABLE_ROLES: readonly SelectableMemberRole[] = [
  "chief",
  "counsel",
  "worker",
  "frontend",
  "architect",
  "reviewer",
  "tester",
  "designer",
  "video",
];

export const ROLE_CAPABILITIES: Record<MemberRole, RoleCapabilities> = {
  chief: { coordinates: true, outlivesTasks: true, takesTasks: false, slotCap: 1 },
  counsel: { coordinates: false, outlivesTasks: true, takesTasks: false, slotCap: 12 },
  worker: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  frontend: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  architect: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  advisor: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  reviewer: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  tester: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  designer: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
  video: { coordinates: false, outlivesTasks: false, takesTasks: true, slotCap: 5 },
};

export const COUNSEL_CAP = ROLE_CAPABILITIES.counsel.slotCap;

export function isSelectableRole(role: MemberRole): role is SelectableMemberRole {
  return role !== "advisor";
}

export function effectiveRole(role: MemberRole): SelectableMemberRole {
  return role === "advisor" ? "architect" : role;
}

export function isCoordinator(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].coordinates;
}

export function outlivesTasks(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].outlivesTasks;
}

export function takesTasks(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].takesTasks;
}

export function slotCap(role: MemberRole): number {
  return ROLE_CAPABILITIES[role].slotCap;
}
