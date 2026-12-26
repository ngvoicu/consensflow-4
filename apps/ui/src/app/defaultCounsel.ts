// The Default Counsel of a host, between what the host keeps and what a form holds. It fills in
// the New project form, and a project already there is given the seats it lacks only when the
// person asks: no project follows it by itself.

import type { DefaultCoordinatorSpec } from "../bindings/DefaultCoordinatorSpec";
import type { DefaultCounsel } from "../bindings/DefaultCounsel";
import type { MemberView } from "../bindings/MemberView";
import { splitCounsels } from "./consensus";
import { COUNSEL_CAP, emptyDraft, type MemberDraft, nextName } from "./projectForms";

/** One Counsel in a form: `id` keeps its card when another is removed. */
export interface CounselDraft {
  id: number;
  draft: MemberDraft;
  inConsensus: boolean;
}

/** The private advisors a form holds: up to `COUNSEL_CAP` Counsels, and the Coordinator beside them. */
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

/** What a project lacks of its host's Default Counsel, in the order it is added. */
export interface MissingCounsel {
  coordinator: MemberDraft | null;
  /**
   * Counsels already there that take part once a Coordinator is added now. One that did before the
   * last Coordinator was removed still has its mark, and takes part again unasked.
   */
  joining: string[];
  /** Those of `joining` without the mark: each is to be given it. */
  optIn: string[];
  counsels: Array<{ draft: MemberDraft; inConsensus: boolean }>;
  /** Saved Counsels left out because every Counsel place is taken. */
  noRoom: string[];
  /** How many seats are added. */
  total: number;
}

const nameKey = (name: string): string => name.trim().toLowerCase();

/**
 * The seats of `saved` that `members` has no one in, up to the Counsels a project may have.
 * Whoever is there stays as they are, but for joining the group a first Coordinator starts.
 */
export function missingFromDefaultCounsel(saved: DefaultCounsel | null, members: readonly MemberView[]): MissingCounsel {
  const { coordinator, regular } = splitCounsels(members.filter((one) => one.role === "counsel"));
  const wanted = saved?.counsels ?? [];
  const present = new Set(regular.map((one) => nameKey(one.name)));
  // Names a Counsel cannot have here: everyone's but the Counsels' own, and each one planned below.
  const others = members.map((one) => nameKey(one.name)).filter((name) => !present.has(name));

  let addCoordinator: MemberDraft | null = null;
  if (saved?.coordinator && !coordinator) {
    // As in New project, the Counsels keep their saved names and the Coordinator's gives way.
    const name = nextCoordinatorName([...others, ...present, ...wanted.map((one) => nameKey(one.name))]);
    addCoordinator = drafted(name, saved.coordinator);
    others.push(name);
  }
  const hasGroup = coordinator !== null || addCoordinator !== null;

  const counsels: MissingCounsel["counsels"] = [];
  const noRoom: string[] = [];
  const keptPrivate = new Set<string>();
  for (const one of wanted) {
    const own = one.name.trim();
    // Where another member has its name, it is hired, or was by an earlier apply, under the next one free.
    const name = others.includes(nameKey(own)) ? nextName(nameKey(own), others) : own;
    if (!one.inConsensus) keptPrivate.add(nameKey(name));
    if (present.has(nameKey(name))) continue;
    if (regular.length + counsels.length >= COUNSEL_CAP) {
      noRoom.push(own);
      continue;
    }
    counsels.push({ draft: drafted(name, one), inConsensus: hasGroup && one.inConsensus });
    others.push(nameKey(name));
  }

  const joining = addCoordinator ? regular.filter((one) => one.inConsensus || !keptPrivate.has(nameKey(one.name))) : [];
  const names = (some: readonly MemberView[]) => some.map((one) => one.name);
  return {
    coordinator: addCoordinator,
    joining: names(joining),
    optIn: names(joining.filter((one) => !one.inConsensus)),
    counsels,
    noRoom,
    total: counsels.length + (addCoordinator ? 1 : 0),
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
