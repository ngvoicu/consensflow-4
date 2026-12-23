import { type Dispatch, type ReactNode, type RefObject, type SetStateAction, useRef, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { HarnessView } from "../../bindings/HarnessView";
import type { MemberView } from "../../bindings/MemberView";
import type { TaskView } from "../../bindings/TaskView";
import type { Tier } from "../../bindings/Tier";
import { type Own, pickWaits } from "../models";
import {
  capitalize,
  draftOf,
  expandInstanceNames,
  formatRunsOn,
  hiredAs,
  hireCountFor,
  type MemberDraft,
  NAME_PREFIX,
  nextName,
  roleName,
  slotCap,
  type SlotRole,
  slotRoleOf,
  takesTasks,
  TIERS,
  emptyDraft,
} from "../projectForms";
import { type SlotCard, SlotGrid, type SlotOpenForm, slotWords } from "../SlotGrid";
import { harnessName, recoveryStatus } from "../words";
import type { Models } from "./MemberFields";
import { SlotMemberForm } from "./SlotMemberForm";

/** One drafted team slot group (`1×–5×` instances) in New Project or Default Team. */
export interface DraftSlot {
  id: number;
  draft: MemberDraft;
  count: number;
}

/** A `DraftSlot` with clamped instance count, collision-free neutral handles, and form subject label. */
export interface ExpandedDraftSlot extends DraftSlot {
  names: string[];
  about: string;
}

/** Open inline editor state for a live project's team slot (hire into a slot or edit an existing taking member). */
export interface LiveSlotEditorState {
  /** `null` when hiring into `(role, tier)`; the edited member's handle when editing. */
  member: string | null;
  /** Auto-suggested neutral handle when Hire opened (lets multi-hire send `name: ""` unless customized). */
  initialName?: string | undefined;
  draft: MemberDraft;
  role: SlotRole;
  tier: Tier;
  count?: number;
}

/** Payload emitted when a live project team-slot form is submitted and ready. */
export interface LiveSlotSubmit {
  member: string | null;
  /** Whether the user modified the suggested handle before submitting a hire. */
  nameCustomized: boolean;
  draft: MemberDraft;
  role: SlotRole;
  tier: Tier;
  /** Expanded neutral handles when hiring multiple instances (or `[draft.name.trim()]` for single hire/edit). */
  names: string[];
}

/** Expands drafted team slots into collision-free handles while preserving `1×–5×` slot counts. */
export function expandDraftSlots(slots: readonly DraftSlot[], reservedNames: readonly string[] = []): ExpandedDraftSlot[] {
  const used = reservedNames.map((n) => n.trim()).filter(Boolean);
  const roleCounts = new Map<SlotRole, number>();
  return slots.map((entry) => {
    const { count } = hireCountFor(entry.draft.role, entry.count, 0);
    const names = expandInstanceNames(entry.draft.name, count, used);
    used.push(...names);
    const seq = (roleCounts.get(entry.draft.role) ?? 0) + 1;
    roleCounts.set(entry.draft.role, seq);
    return { ...entry, count, names, about: `${roleName(entry.draft.role)} ${seq}` };
  });
}

/** Status line for a live board member inside Project Settings cards. */
export function memberStatusText(member: MemberView, tasks: readonly TaskView[]): string {
  const status = member.availability;
  const recovery = recoveryStatus(status, Date.now());
  if (recovery) return recovery;
  if (status.state === "paused" || status.state === "stopped") return status.state;
  if (member.limit?.kind === "rate") {
    return ["Rate limited", member.limit.task].filter(Boolean).join(" · ");
  }
  const task = tasks.find(
    (t) =>
      t.assignee === member.name &&
      (t.state === "working" || t.state === "queued" || t.state === "waiting" || t.state === "done"),
  );
  if (task) return `busy on ${task.id}${member.held ? ` (${member.held})` : ""}`;
  if (member.running) return "running";
  if (member.off === "starting") return "starting";
  return takesTasks(member.role) ? "ready" : "not started";
}

/** The host also checks work outside the current view, including unanswered questions. */
function fireRefusal(board: BoardView, member: MemberView): string | null {
  const active = (task: TaskView) =>
    task.state !== "backlog" && task.state !== "finished" && task.state !== "cancelled";
  const held = board.tasks.find((task) => task.assignee === member.name && active(task));
  return held ? `${member.name} still holds ${held.id}: accept or cancel it before firing` : null;
}

/** Builds a `LiveSlotEditorState` for editing an existing taking member on a live board. */
export function liveSlotEditorFor(members: readonly MemberView[], name: string): LiveSlotEditorState | null {
  const member = members.find((one) => one.name === name);
  const role = member && slotRoleOf(member.role);
  if (!member || !role) return null;
  return {
    member: name,
    draft: draftOf(member),
    role,
    tier: member.tier ?? "standard",
  };
}

interface SharedGridExtras {
  hireLabel?: string | undefined;
  emptyAction?: ((role: SlotRole, tier: Tier) => ReactNode) | undefined;
  slotFooter?: ((role: SlotRole, tier: Tier) => ReactNode) | undefined;
}

export type TeamSlotsEditorProps =
  | ({
      mode: "draft";
      slots: DraftSlot[];
      onSlotsChange: Dispatch<SetStateAction<DraftSlot[]>>;
      /** Names already claimed outside the team slots (e.g. Chief and Counsel handles). */
      reservedNames?: readonly string[] | undefined;
      harnesses: HarnessView[] | null;
      models: Models;
      /** Whether to show neutral handle editing and `Creates: @...` preview (default `true`). */
      showNames?: boolean | undefined;
      /** Card state line shown under `runsOn` (default `"ready for tasks"`). */
      cardState?: string | undefined;
    } & SharedGridExtras)
  | ({
      mode: "live";
      board: BoardView;
      /** Pre-sorted board members (from `ProjectSettingsDialog`). */
      members: readonly MemberView[];
      harnesses: HarnessView[] | null;
      models: Models;
      openSlot: LiveSlotEditorState | null;
      /** Called when opening a new slot/member editor or closing it (`null`). */
      onOpenSlot: (next: LiveSlotEditorState | null) => void;
      /** Called when editing fields inside the already-open slot editor. */
      onUpdateSlot: (next: LiveSlotEditorState) => void;
      busy: boolean;
      refusal: string | null;
      editorFormRef?: RefObject<HTMLFormElement | null> | undefined;
      onSubmitSlot: (submit: LiveSlotSubmit) => void;
      onFire: (card: SlotCard) => void;
      retryFor?: ((member: MemberView) => ReactNode) | undefined;
    } & SharedGridExtras);

/**
 * Unified 6-role × 4-tier team slot editor composing `SlotGrid` and `SlotMemberForm`.
 * Supports both local-draft editing (New Project, Default Team) and live-board mutations
 * (Project Settings) using the same `1..=5` per `(role, tier)` slot model.
 */
export function TeamSlotsEditor(props: TeamSlotsEditorProps) {
  if (props.mode === "draft") {
    return <DraftTeamSlotsEditor {...props} />;
  }
  return <LiveTeamSlotsEditor {...props} />;
}

function DraftTeamSlotsEditor({
  slots,
  onSlotsChange,
  reservedNames = [],
  harnesses,
  models,
  showNames = true,
  cardState = "ready for tasks",
  hireLabel,
  emptyAction,
  slotFooter,
}: Extract<TeamSlotsEditorProps, { mode: "draft" }>) {
  const nextIdRef = useRef(slots.reduce((max, one) => Math.max(max, one.id), 0) + 1);
  const [openId, setOpenId] = useState<number | null>(null);

  const setSlotById = (id: number, change: (was: DraftSlot) => DraftSlot) =>
    onSlotsChange((was) => was.map((one) => (one.id === id ? change(one) : one)));

  const expandedSlots = expandDraftSlots(slots, reservedNames);

  const slotOrdinals = new Map<string, number>();
  const cards: SlotCard[] = expandedSlots.flatMap(({ id, draft, names }) => {
    if (draft.tier === "") return [];
    const tier = draft.tier as Tier;
    const slotLabel = slotWords(draft.role, tier);
    const key = `${draft.role}:${tier}`;
    return names.map((instanceName, idx) => {
      const ordinal = (slotOrdinals.get(key) ?? 0) + 1;
      slotOrdinals.set(key, ordinal);
      if (!showNames) {
        const harnessLabel = harnessName(draft.harness, harnesses ?? undefined) || "Choose harness";
        const detail = [draft.model || (draft.harness ? "default model" : ""), draft.effort].filter(Boolean).join(" · ");
        return {
          cardKey: `${id}:${idx}`,
          groupId: id,
          name: `${slotLabel} ${ordinal}`,
          label: harnessLabel,
          role: draft.role,
          tier,
          runsOn: detail,
          state: cardState,
        };
      }
      return {
        cardKey: `${id}:${idx}`,
        groupId: id,
        name: instanceName,
        role: draft.role,
        tier,
        runsOn: formatRunsOn(draft, { harnesses: harnesses ?? undefined }),
        state: cardState,
      };
    });
  });

  const fireDraft = (card: SlotCard) => {
    const group = expandedSlots.find((slot) => slot.id === card.groupId);
    if (!group) return;
    if (group.count > 1) {
      setSlotById(group.id, (slot) => ({ ...slot, count: slot.count - 1 }));
    } else {
      onSlotsChange((was) => was.filter((slot) => slot.id !== group.id));
      setOpenId((cur) => (cur === group.id ? null : cur));
    }
  };

  const countIn = (list: readonly DraftSlot[], role: SlotRole, tier: Tier) =>
    list
      .filter((one) => one.draft.role === role && one.draft.tier === tier)
      .reduce((sum, one) => sum + one.count, 0);

  const hireDraft = (role: SlotRole, tier: Tier) => {
    const limit = slotCap(role);
    if (countIn(slots, role, tier) >= limit) {
      return;
    }
    const maxId = slots.reduce((max, one) => Math.max(max, one.id), 0);
    const id = Math.max(nextIdRef.current, maxId + 1);
    nextIdRef.current = id + 1;
    onSlotsChange((was) => {
      if (countIn(was, role, tier) >= limit) {
        return was;
      }
      const taken = [
        ...reservedNames.map((n) => n.trim()).filter(Boolean),
        ...expandDraftSlots(was, reservedNames).flatMap((one) => one.names),
      ];
      return [
        ...was,
        {
          id,
          draft: {
            ...emptyDraft(nextName(NAME_PREFIX[role], taken)),
            role,
            tier,
          },
          count: 1,
        },
      ];
    });
    setOpenId(id);
  };

  const forms: Partial<Record<SlotRole, SlotOpenForm>> = {};
  if (openId !== null) {
    const entry = expandedSlots.find((one) => one.id === openId);
    if (entry) {
      const { id, draft, count, names, about } = entry;
      const slotTier = draft.tier !== "" ? (draft.tier as Tier) : null;
      const slot = slotWords(draft.role, slotTier);
      const otherInSlot = expandedSlots
        .filter((w) => w.id !== id && w.draft.role === draft.role && w.draft.tier === draft.tier)
        .reduce((sum, w) => sum + w.count, 0);
      const { most } = hireCountFor(draft.role, count, otherInSlot);
      forms[draft.role] = {
        tier: slotTier,
        content: (
          <SlotMemberForm
            key={id}
            as="fieldset"
            title={`${hireLabel ?? "Hire"} ${slot}`}
            badge={`Slot: ${slot}`}
            closeLabel={`Close ${slot} panel`}
            onClose={() => setOpenId(null)}
            draft={draft}
            onDraftChange={(now) => setSlotById(id, (one) => ({ ...one, draft: now }))}
            harnesses={harnesses}
            models={models}
            about={about}
            nameField={
              showNames
                ? {
                    label: `Name of ${about}`,
                    onChange: (name) => setSlotById(id, (one) => ({ ...one, draft: { ...one.draft, name } })),
                  }
                : null
            }
            instanceCount={{
              count,
              most,
              label: `Instances for ${about}`,
              onCount: (n) => setSlotById(id, (one) => ({ ...one, count: n })),
            }}
            previewNames={showNames ? names : undefined}
            actions={
              <button
                type="button"
                className="quiet-button"
                onClick={() => {
                  onSlotsChange((was) => was.filter((one) => one.id !== id));
                  setOpenId((cur) => (cur === id ? null : cur));
                }}
              >
                Remove
              </button>
            }
          />
        ),
      };
    }
  }

  return (
    <SlotGrid
      cards={cards}
      forms={forms}
      onHire={hireDraft}
      onEdit={(_memberName, card) => setOpenId(card.groupId ?? null)}
      onFire={fireDraft}
      drafts
      hireLabel={hireLabel}
      emptyAction={emptyAction}
      slotFooter={slotFooter}
    />
  );
}

function LiveTeamSlotsEditor({
  board,
  members,
  harnesses,
  models,
  openSlot,
  onOpenSlot,
  onUpdateSlot,
  busy,
  refusal,
  editorFormRef,
  onSubmitSlot,
  onFire,
  retryFor,
  hireLabel,
  emptyAction,
  slotFooter,
}: Extract<TeamSlotsEditorProps, { mode: "live" }>) {
  const membersIn = (role: SlotRole, tier: Tier) =>
    members.filter((member) => slotRoleOf(member.role) === role && (member.tier ?? "standard") === tier);

  const cards: SlotCard[] = members.flatMap((member) => {
    const role = slotRoleOf(member.role);
    if (role === null) return [];
    return {
      name: member.name,
      role,
      tier: member.tier ?? "standard",
      runsOn: formatRunsOn(member, { showDefaultModel: true }),
      state: memberStatusText(member, board.tasks),
      hiredAs: hiredAs(member),
      fireDisabledReason: fireRefusal(board, member),
      retry: retryFor?.(member),
    };
  });

  const forms: Partial<Record<SlotRole, SlotOpenForm>> = {};
  if (openSlot) {
    const edited = openSlot.member !== null ? board.members.find((m) => m.name === openSlot.member) : undefined;
    const own: Own = edited
      ? { harness: edited.harness, model: edited.modelName ?? edited.model ?? "", effort: edited.effort ?? "", read: null }
      : null;
    const hiring = openSlot.member === null;
    const existingInOpenSlot = hiring ? membersIn(openSlot.role, openSlot.tier).length : 0;
    const isHiringMultiSlot = hiring && slotCap(openSlot.role) > 1;
    const rawWaits =
      hiring && existingInOpenSlot >= slotCap(openSlot.role)
        ? "This slot is full. Close the form and choose another slot."
        : pickWaits(openSlot.draft, models.reads[openSlot.draft.harness], own);
    const waits = rawWaits ? capitalize(rawWaits) : null;

    // Keep the current tier available even if a converted slot exceeds its hiring limit.
    const editedRole = edited && slotRoleOf(edited.role);
    const fullTiers =
      edited && editedRole
        ? TIERS.filter((tier) => tier !== edited.tier && membersIn(editedRole, tier).length >= slotCap(editedRole))
        : [];

    const { count: hireCount, most: maxHireCount } = isHiringMultiSlot
      ? hireCountFor(openSlot.role, openSlot.count, existingInOpenSlot)
      : { count: 1, most: 1 };
    const hirePreviewNames =
      hiring && isHiringMultiSlot && hireCount > 1
        ? expandInstanceNames(
            openSlot.draft.name,
            hireCount,
            board.members.map((member) => member.name),
          )
        : [];

    const about = openSlot.member ?? "the new team member";
    const openSlotLabel = slotWords(openSlot.role, openSlot.draft.tier === "" ? null : (openSlot.draft.tier as Tier));

    forms[openSlot.role] = {
      tier: openSlot.tier,
      content: (
        <SlotMemberForm
          as="form"
          formRef={editorFormRef}
          onSubmit={() => {
            if (waits) return;
            onSubmitSlot({
              member: openSlot.member,
              nameCustomized: hiring && openSlot.initialName !== undefined && openSlot.draft.name.trim() !== openSlot.initialName,
              draft: openSlot.draft,
              role: openSlot.role,
              tier: openSlot.tier,
              names: hiring && hireCount > 1 ? hirePreviewNames : [openSlot.draft.name.trim()],
            });
          }}
          title={hiring ? `${hireLabel ?? "Hire"} ${openSlotLabel}` : `Edit @${openSlot.member}`}
          badge={hiring ? `Slot: ${openSlotLabel}` : `Role: ${roleName(openSlot.role)}`}
          closeLabel="Close panel"
          onClose={() => onOpenSlot(null)}
          draft={openSlot.draft}
          onDraftChange={(draft) => onUpdateSlot({ ...openSlot, draft })}
          harnesses={harnesses}
          models={models}
          about={about}
          fieldsKey={openSlot.member ?? `${openSlot.role}:${openSlot.tier}`}
          fresh={hiring}
          nameField={{
            label: hiring ? "Name of the team member" : `Name for ${about}`,
            autoFocus: hiring,
            onChange: (name) => onUpdateSlot({ ...openSlot, draft: { ...openSlot.draft, name } }),
          }}
          instanceCount={
            hiring
              ? {
                  count: hireCount,
                  most: maxHireCount,
                  label: "Instances to hire",
                  onCount: (count) => onUpdateSlot({ ...openSlot, count }),
                }
              : null
          }
          previewNames={hirePreviewNames}
          tierPicker={hiring ? null : { fullTiers }}
          notes={
            edited?.availability.state === "blocked" ? (
              <p className="dialog-note">
                Changing the harness or model keeps @{edited.name} blocked until recovery is confirmed.
              </p>
            ) : null
          }
          waits={waits}
          refusal={refusal}
          actions={
            <>
              <button type="submit" className="primary-button" disabled={busy || waits !== null}>
                {busy
                  ? hiring
                    ? "Hiring…"
                    : "Saving…"
                  : hiring
                    ? hireCount > 1
                      ? `Hire ${hireCount}×`
                      : "Hire"
                    : "Save"}
              </button>
              <button type="button" className="quiet-button" onClick={() => onOpenSlot(null)}>
                Cancel
              </button>
            </>
          }
        />
      ),
    };
  }

  return (
    <SlotGrid
      cards={cards}
      forms={forms}
      confirmFire
      onHire={(role, tier) => {
        const suggested = nextName(
          NAME_PREFIX[role],
          board.members.map((member) => member.name),
        );
        onOpenSlot({
          member: null,
          initialName: suggested,
          draft: {
            ...emptyDraft(suggested),
            role,
            tier,
          },
          role,
          tier,
          count: 1,
        });
      }}
      onFire={onFire}
      onEdit={(name) => onOpenSlot(liveSlotEditorFor(members, name))}
      hireLabel={hireLabel}
      emptyAction={emptyAction}
      slotFooter={slotFooter}
    />
  );
}
