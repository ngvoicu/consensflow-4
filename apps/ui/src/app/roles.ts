// Single-source role capability table mirrored against Rust `cf_proto::MemberRole`.
// A unit test in `crates/cf-proto` parses each literal line below and verifies exact parity.

import type { MemberRole } from "../bindings/MemberRole";

export interface RoleCapabilities {
  coordinates: boolean;
  outlivesTasks: boolean;
  takesTasks: boolean;
  hasTier: boolean;
  hasOwnHands: boolean;
  slotCap: number;
  allowsBackup: boolean;
  holdsWork: boolean;
}

export const ROLE_CAPABILITIES: Record<MemberRole, RoleCapabilities> = {
  chief: { coordinates: true, outlivesTasks: true, takesTasks: false, hasTier: false, hasOwnHands: true, slotCap: 1, allowsBackup: false, holdsWork: false },
  lead: { coordinates: true, outlivesTasks: true, takesTasks: false, hasTier: false, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  counsel: { coordinates: false, outlivesTasks: true, takesTasks: false, hasTier: false, hasOwnHands: false, slotCap: 2, allowsBackup: false, holdsWork: false },
  worker: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  frontend: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  architect: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  researcher: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  advisor: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  reviewer: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  tester: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  integrator: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: true, hasOwnHands: false, slotCap: 5, allowsBackup: true, holdsWork: true },
  designer: { coordinates: false, outlivesTasks: false, takesTasks: true, hasTier: false, hasOwnHands: false, slotCap: 1, allowsBackup: false, holdsWork: true },
};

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

export function hasOwnHands(role: MemberRole): boolean {
  return ROLE_CAPABILITIES[role].hasOwnHands;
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
