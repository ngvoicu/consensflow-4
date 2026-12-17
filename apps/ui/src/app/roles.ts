// Single-source role capability table mirrored against Rust `cf_proto::MemberRole`.
// A unit test in `crates/cf-proto` parses each literal line below and verifies exact parity.

import type { MemberRole } from "../bindings/MemberRole";

export interface RoleCapabilities {
  coordinates: boolean;
  outlivesTasks: boolean;
  takesTasks: boolean;
  hasTier: boolean;
  slotCap: number;
  allowsBackup: boolean;
  holdsWork: boolean;
}

export type SelectableMemberRole = Exclude<MemberRole, "advisor">;

export const SELECTABLE_ROLES: readonly SelectableMemberRole[] = [
  "chief",
  "lead",
  "counsel",
  "worker",
  "frontend",
  "architect",
  "reviewer",
  "tester",
  "designer",
];

export const ROLE_CAPABILITIES: Record<MemberRole, RoleCapabilities> = {
  chief: { coordinates: true, outlivesTasks: true, takesTasks: false, hasTier: false, slotCap: 1, allowsBackup: false, holdsWork: false },
  lead: { coordinates: true, outlivesTasks: true, takesTasks: false, hasTier: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  counsel: { coordinates: false, outlivesTasks: true, takesTasks: false, hasTier: false, slotCap: 3, allowsBackup: false, holdsWork: false },
  worker: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  frontend: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  architect: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  advisor: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  reviewer: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  tester: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, slotCap: 5, allowsBackup: true, holdsWork: true },
  designer: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: false, slotCap: 1, allowsBackup: false, holdsWork: true },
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

export function hasTier(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].hasTier;
}

export function slotCap(role: MemberRole): number {
  return ROLE_CAPABILITIES[role].slotCap;
}

export function allowsBackup(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].allowsBackup;
}

export function holdsWork(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].holdsWork;
}
