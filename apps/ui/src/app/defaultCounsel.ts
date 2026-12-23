// The Default Counsel of a host, between what the host keeps and what a form holds. It fills in
// the New project form and nothing else: no project already there follows it.

import type { DefaultCoordinatorSpec } from "../bindings/DefaultCoordinatorSpec";
import type { DefaultCounsel } from "../bindings/DefaultCounsel";
import { emptyDraft, type MemberDraft, nextName } from "./projectForms";

/** One Counsel in a form: `id` keeps its card when another is removed. */
export interface CounselDraft {
  id: number;
  draft: MemberDraft;
  inConsensus: boolean;
}

/** The private advisors a form holds: up to three Counsels, and the Coordinator beside them. */
export interface CounselDrafts {
  coordinator: MemberDraft | null;
  counsels: CounselDraft[];
}

export const NO_COUNSELS: CounselDrafts = { coordinator: null, counsels: [] };

/** The name a new Coordinator is offered: `coordinator`, or `coordinator2`… when that is taken. */
export function nextCoordinatorName(taken: readonly string[]): string {
  return taken.includes("coordinator") ? nextName("coordinator", [...taken, "coordinator1"]) : "coordinator";
}

const runsOn = (draft: MemberDraft): DefaultCoordinatorSpec => {
  const model = draft.model === "" ? null : draft.model;
  return {
    harness: draft.harness,
    model,
    effort: model === null || draft.effort === "" ? null : draft.effort,
    modelName: model,
    args: [...draft.args],
  };
};

const drafted = (name: string, spec: DefaultCoordinatorSpec): MemberDraft => ({
  ...emptyDraft(name),
  harness: spec.harness,
  model: spec.modelName ?? spec.model ?? "",
  effort: spec.effort ?? "",
  args: [...spec.args],
});

export function draftsFromDefault(saved: DefaultCounsel | null): CounselDrafts {
  if (!saved) {
    return NO_COUNSELS;
  }
  return {
    coordinator: saved.coordinator && drafted(nextCoordinatorName(saved.counsels.map((one) => one.name)), saved.coordinator),
    counsels: saved.counsels.map((one, at) => ({ id: at + 1, draft: drafted(one.name, one), inConsensus: one.inConsensus })),
  };
}

/** A form's Counsels as they are saved. Without a Coordinator there is no group to take part in. */
export function defaultFromDrafts({ coordinator, counsels }: CounselDrafts): DefaultCounsel {
  return {
    coordinator: coordinator && runsOn(coordinator),
    counsels: counsels.map(({ draft, inConsensus }) => ({
      name: draft.name.trim(),
      ...runsOn(draft),
      inConsensus: coordinator !== null && inConsensus,
    })),
  };
}

/** How many of its places (the Coordinator's and each Counsel's) a form changes from what is saved. */
export function countDirtyCounsels(saved: DefaultCounsel | null, drafts: CounselDrafts): number {
  // Compared as a form would save them, so what a form cannot tell apart is no change.
  const before = defaultFromDrafts(draftsFromDefault(saved));
  const now = defaultFromDrafts(drafts);
  const places = Math.max(before.counsels.length, now.counsels.length);
  const differs = (a: unknown, b: unknown) => JSON.stringify(a) !== JSON.stringify(b);
  let dirty = differs(before.coordinator, now.coordinator) ? 1 : 0;
  for (let at = 0; at < places; at += 1) {
    if (differs(before.counsels[at], now.counsels[at])) {
      dirty += 1;
    }
  }
  return dirty;
}
