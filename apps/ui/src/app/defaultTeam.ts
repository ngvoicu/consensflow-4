import type { HarnessView } from "../bindings/HarnessView";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { TeamSlot } from "../bindings/TeamSlot";
import type { Tier } from "../bindings/Tier";
import { type ModelRead, revalidated } from "./models";
import {
  capitalize,
  expandInstanceNames,
  formatRunsOn,
  hireCountFor,
  NAME_PREFIX,
  nextName,
  SLOT_ROLES,
  slotCap,
  type SlotRole,
  slotRoleOf,
  specOf,
  TIERS,
} from "./projectForms";
import { slotWords } from "./SlotGrid";
import type { DraftSlot } from "./dialogs/TeamSlotsEditor";

/** Canonical key for one `(role, tier)` slot cell. */
export const slotKey = (role: SlotRole, tier: Tier): string => `${role}:${tier}`;

/** Builds a lookup set of `"role:tier"` keys from `BoardView.defaultTeamDiffering`. */
export function differingSlotSet(slots: readonly TeamSlot[] | undefined): Set<string> {
  const keys = new Set<string>();
  for (const slot of slots ?? []) {
    const role = slotRoleOf(slot.role);
    if (role !== null) {
      keys.add(slotKey(role, slot.tier));
    }
  }
  return keys;
}

/** Canonical runtime signature of one member spec/view for comparing configurations. */
export const memberSignature = (spec: {
  harness: string;
  model: string | null;
  effort: string | null;
  args: readonly string[];
}): string => `${spec.harness}\0${spec.model ?? ""}\0${spec.effort ?? ""}\0${spec.args.join("\x1f")}`;

/**
 * Converts saved default-team `MemberSpec[]` into `DraftSlot[]` for `TeamSlotsEditor(mode="draft")`,
 * grouping identical configs within each `(role, tier)` slot and assigning collision-free neutral handles.
 */
export function draftSlotsFromSpecs(specs: readonly MemberSpec[], reservedNames: readonly string[] = []): DraftSlot[] {
  const used = reservedNames.map((n) => n.trim()).filter(Boolean);
  const perSlotCount = new Map<string, number>();
  const groups: Array<{
    role: SlotRole;
    tier: Tier;
    harness: string;
    model: string;
    effort: string;
    read: string | null;
    args: string[];
    sig: string;
    count: number;
  }> = [];

  for (const spec of specs) {
    const role = slotRoleOf(spec.role);
    if (role === null) continue;
    const tier: Tier = spec.tier ?? "standard";
    const key = slotKey(role, tier);
    const cap = slotCap(role);
    const inSlot = perSlotCount.get(key) ?? 0;
    if (inSlot >= cap) continue;
    perSlotCount.set(key, inSlot + 1);

    const model = spec.model ?? "";
    const effort = model === "" ? "" : (spec.effort ?? "");
    const args = [...spec.args];
    const sig = `${key}\0${memberSignature({ harness: spec.harness, model: model || null, effort: effort || null, args })}`;
    const existing = groups.find((one) => one.sig === sig);
    if (existing) {
      existing.count += 1;
    } else {
      groups.push({
        role,
        tier,
        harness: spec.harness,
        model,
        effort,
        read: spec.read ?? null,
        args,
        sig,
        count: 1,
      });
    }
  }

  return groups.map((group, idx) => {
    const baseName = nextName(NAME_PREFIX[group.role], used);
    const expanded = expandInstanceNames(baseName, group.count, used);
    used.push(...expanded);
    return {
      id: idx + 1,
      count: group.count,
      draft: {
        name: baseName,
        harness: group.harness,
        model: group.model,
        effort: group.effort,
        read: group.read,
        args: group.args,
        role: group.role,
        tier: group.tier,
      },
    };
  });
}

/** Expands drafted slots into wire `MemberSpec[]` for `defaultTeamSet` (names left blank for the host). */
export function specsFromDraftSlots(slots: readonly DraftSlot[]): MemberSpec[] {
  const out: MemberSpec[] = [];
  for (const entry of slots) {
    const { count } = hireCountFor(entry.draft.role, entry.count, 0);
    const base = specOf(entry.draft, "taking");
    const spec: MemberSpec = {
      ...base,
      name: "",
      tier: base.tier ?? "standard",
    };
    for (let i = 0; i < count; i += 1) {
      out.push({ ...spec, args: [...spec.args] });
    }
  }
  return out;
}

/**
 * Revalidates drafted slots against freshly loaded harness model listings so prefilled or saved
 * entries receive valid `read` tokens without requiring the user to open every inline editor.
 * Returns `null` when no slot changed; otherwise includes any human-readable effort adjustment notes.
 */
export function revalidateDraftSlots(
  slots: readonly DraftSlot[],
  reads: Readonly<Record<string, ModelRead>>,
): { slots: DraftSlot[]; notes: string[] } | null {
  let changed = false;
  const notes: string[] = [];
  const next = slots.map((entry) => {
    const check = revalidated(entry.draft, reads[entry.draft.harness]);
    if (!check) return entry;
    changed = true;
    if (check.said) {
      const slot = slotWords(entry.draft.role, entry.draft.tier === "" ? null : entry.draft.tier);
      notes.push(`${capitalize(slot)}: ${check.said}`);
    }
    return { ...entry, draft: { ...entry.draft, ...check.pick } };
  });
  return changed ? { slots: next, notes } : null;
}

function normalizedSlotMap(specs: readonly MemberSpec[]): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const spec of specs) {
    const role = slotRoleOf(spec.role);
    if (role === null) continue;
    const key = slotKey(role, spec.tier ?? "standard");
    const list = map.get(key) ?? [];
    list.push(memberSignature(spec));
    map.set(key, list);
  }
  for (const list of map.values()) {
    list.sort();
  }
  return map;
}

/** Counts how many `(role, tier)` slots differ between the last saved default team and current local drafts. */
export function countDirtyDefaultSlots(saved: readonly MemberSpec[] | null, current: readonly DraftSlot[]): number {
  const before = normalizedSlotMap(saved ?? []);
  const after = normalizedSlotMap(specsFromDraftSlots(current));
  let dirty = 0;
  for (const { role } of SLOT_ROLES) {
    for (const tier of TIERS) {
      const key = slotKey(role, tier);
      const a = before.get(key) ?? [];
      const b = after.get(key) ?? [];
      if (a.length !== b.length || a.some((val, idx) => val !== b[idx])) {
        dirty += 1;
      }
    }
  }
  return dirty;
}

/** Concise hover summary of what the host's saved Default Team defines for one `(role, tier)` slot. */
export function defaultSlotPreview(
  saved: readonly MemberSpec[] | null | undefined,
  role: SlotRole,
  tier: Tier,
  harnesses?: readonly HarnessView[],
): string | null {
  if (!saved) return null;
  const matching = saved.filter((spec) => slotRoleOf(spec.role) === role && (spec.tier ?? "standard") === tier);
  if (matching.length === 0) {
    return "clear slot";
  }
  const counts = new Map<string, number>();
  for (const spec of matching) {
    const label = formatRunsOn(spec, { harnesses, showDefaultModel: true });
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  return [...counts.entries()].map(([label, n]) => (n > 1 ? `${n}× ${label}` : label)).join(", ");
}
